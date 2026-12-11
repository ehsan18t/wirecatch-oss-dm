//! The quality chooser turns the stream's own track pairing into the download job.

use std::time::Duration;

use wirecatch_engine::{CancellationToken, DownloadOptions};
use wirecatch_media::choice::{Ffmpeg, from_stream};
use wirecatch_media::{MediaJob, Pick};
use wirecatch_streams::{PrivateNetwork, inspect};
use wirecatch_test_support::TestResult;
use wirecatch_test_support::files::FileServer;

#[tokio::test]
async fn hls_qualities_and_audio_only_use_their_preferred_tracks() -> TestResult {
    let server = FileServer::start().await;
    server.put("master.m3u8", r#"#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="mixed",NAME="English",DEFAULT=YES,AUTOSELECT=YES
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="mixed",NAME="French",LANGUAGE="fr",URI="french.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="stereo",NAME="English",LANGUAGE="en",AUTOSELECT=YES,URI="english.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="surround",NAME="Japanese",LANGUAGE="ja",URI="japanese.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="stereo",NAME="Director commentary",LANGUAGE="en",AUTOSELECT=NO,URI="commentary.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=400000,RESOLUTION=640x360,AUDIO="mixed"
low.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=1280x720,AUDIO="stereo"
mid.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=1920x1080,AUDIO="surround"
high.m3u8
"#);
    for name in [
        "low",
        "mid",
        "high",
        "english",
        "french",
        "japanese",
        "commentary",
    ] {
        server.put(
            &format!("{name}.m3u8"),
            "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\nsegment.ts\n#EXT-X-ENDLIST\n",
        );
    }
    let info = inspect(
        &server.url("master.m3u8"),
        &DownloadOptions::default(),
        PrivateNetwork::Auto,
        CancellationToken::new(),
    )
    .await?;
    let offers = from_stream(&info, Ffmpeg::Missing).map_err(|e| e.message)?;
    for (height, name, extension, needs_ffmpeg) in [
        (Some(360), None, "ts", false),
        (Some(720), Some("English"), "mp4", true),
        (Some(1080), Some("Japanese"), "mp4", true),
        (None, Some("English"), "ts", false),
    ] {
        let video = info
            .video
            .iter()
            .find(|v| v.height == height)
            .map_or(Pick::Skip, |v| Pick::Track(v.id.clone()));
        let (option, plan) = offers.iter().find(|(o, _)| o.height == height).unwrap();
        let audio = name.map_or(Pick::Skip, |name| {
            Pick::Track(
                info.audio
                    .iter()
                    .find(|a| a.name.as_deref() == Some(name))
                    .unwrap()
                    .id
                    .clone(),
            )
        });
        assert_eq!(plan.job, MediaJob::Stream { video, audio });
        assert_eq!(option.needs_ffmpeg, needs_ffmpeg);
        assert_eq!(plan.ext, extension);
    }
    assert!(
        info.audio
            .iter()
            .any(|a| a.name.as_deref() == Some("Director commentary"))
    );
    Ok(())
}

#[tokio::test]
async fn a_dash_period_can_supply_the_duration_and_estimated_size() -> TestResult {
    let server = FileServer::start().await;
    let root_duration = r#"mediaPresentationDuration="PT10S""#;
    for (root, period, expected) in [
        (root_duration, "", true),
        ("", r#"duration="PT10S""#, true),
        ("", r#"start="PT0S" duration="PT10S""#, true),
        ("", "", false),
        ("", r#"start="PT3S" duration="PT10S""#, false),
        (root_duration, r#"duration="PT4S""#, true),
    ] {
        server.put("clip.mpd", format!(r#"<MPD type="static" {root}><Period {period}>
          <AdaptationSet mimeType="video/mp4"><Representation id="clip" bandwidth="800000" height="360">
            <BaseURL>clip.mp4</BaseURL>
          </Representation></AdaptationSet></Period></MPD>"#));
        let info = inspect(
            &server.url("clip.mpd"),
            &DownloadOptions::default(),
            PrivateNetwork::Auto,
            CancellationToken::new(),
        )
        .await?;
        assert_eq!(
            info.duration,
            expected.then_some(Duration::from_secs(10)),
            "{root} {period}"
        );
        let offers = from_stream(&info, Ffmpeg::Missing).map_err(|e| e.message)?;
        let [(option, plan)] = offers.as_slice() else {
            return Err("expected just the clip's video track".into());
        };
        assert_eq!(
            option.size,
            expected.then_some(1_000_000),
            "{root} {period}"
        );
        assert_eq!((plan.ext.as_str(), option.needs_ffmpeg), ("mp4", false));
        assert_eq!(
            plan.job,
            MediaJob::Stream {
                video: Pick::Track(info.video[0].id.clone()),
                audio: Pick::Skip,
            }
        );
    }
    Ok(())
}
