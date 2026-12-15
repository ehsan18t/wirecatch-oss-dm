//! Media captures: streams and pages become a quality choice, the choice becomes
//! a download, separate video and audio are joined, and page media is read again
//! after a restart.

use std::path::Path;
use std::time::Duration;

use jiff::ToSpan as _;
use wirecatch_core::{CoreError, LinkFrom};
use wirecatch_protocol::app::{
    AddRequest, AddonId, AddonState, CaptureConfirmation, Category, DownloadStatus,
    DownloadSummary, FileExistsAnswer, FileExistsChoice, FixAction, MediaChoice, MediaSelection,
    QualityFallback, Repeated, Schedule, TimeOfDay, UiEvent, VideoQuality, WaitReason,
    WhenFileExists,
};
use wirecatch_protocol::extension::{AddAction, BrowserRoute, MediaKind, NewDownload};
use wirecatch_settings::DEFAULT_QUEUE_ID;

use crate::common::{
    Config, Harness, PATIENCE, QUIET, TestResult, TestServer, extension, monday, test_data, tune,
    wait_until,
};
use crate::media_support::{
    FileServer, Releases, args, choice_requested, harness, harness_refreshing, install,
    media_capture, mp4_data, next_event, publish, real_ffmpeg, select, tell_tool, use_real_ffmpeg,
    ytdlp_calls,
};
use wirecatch_engine::units::{KIB, KIB_USIZE};

const SEGMENT: usize = 50 * KIB_USIZE;

/// An HLS stream: a master playlist with 720p and 360p, each two segments, and
/// optionally separate audio. Returns the 720p segments' bytes.
fn hls(server: &FileServer, live: bool, separate_audio: bool) -> Vec<u8> {
    let audio = if separate_audio {
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",DEFAULT=YES,URI=\"audio/index.m3u8\"\n"
    } else {
        ""
    };
    let group = if separate_audio { ",AUDIO=\"aud\"" } else { "" };
    server.put(
        "hls/master.m3u8",
        format!(
            "#EXTM3U\n{audio}#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=1280x720{group}\n720/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360{group}\n360/index.m3u8\n"
        ),
    );
    let end = if live { "" } else { "#EXT-X-ENDLIST\n" };
    let mut best = Vec::new();
    for (n, quality) in (0u8..).zip(["720", "360", "audio"]) {
        server.put(
            &format!("hls/{quality}/index.m3u8"),
            format!(
                "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:4.0,\nseg0.ts\n#EXTINF:4.0,\nseg1.ts\n{end}"
            ),
        );
        for seg in 0u8..2 {
            let data: Vec<u8> = test_data(SEGMENT)
                .into_iter()
                .map(|b| b.wrapping_add(n * 2 + seg))
                .collect();
            if n == 0 {
                best.extend_from_slice(&data);
            }
            server.put(&format!("hls/{quality}/seg{seg}.ts"), data);
        }
    }
    best
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_hls_capture_becomes_a_choice_and_then_a_file() -> TestResult {
    let server = FileServer::start().await;
    let best = hls(&server, false, false);
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let capture = media_capture(
        server.url("hls/master.m3u8"),
        MediaKind::Hls,
        Some("Holiday clip"),
    );
    let reply = h.manager.add_capture(capture.clone()).await.unwrap();
    assert_eq!(reply.action, AddAction::AwaitingConfirmation);
    assert!(reply.id.is_none());

    // The UI hears that the stream is being read, then gets the choice under the same id.
    let (reading, url) = next_event(&mut ui, "MediaAnalysing", |e| match e {
        UiEvent::MediaAnalysing { id, url } => Some((*id, url.clone())),
        _ => None,
    })
    .await;
    assert!(url.ends_with("hls/master.m3u8"), "{url}");
    let choice = choice_requested(&mut ui).await;
    assert_eq!(choice.id, reading);
    assert_eq!(choice.title, "Holiday clip");
    let labels: Vec<&str> = choice.options.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(labels, ["720p, TS", "360p, TS"]);
    assert!(choice.options.iter().all(|o| !o.needs_ffmpeg));
    assert_eq!(choice.options[0].height, Some(720));
    assert_eq!(h.manager.pending_media_choices(), vec![choice.clone()]);
    // The same capture again joins the choice already waiting.
    let again = h.manager.add_capture(capture).await.unwrap();
    assert_eq!(again.action, AddAction::AwaitingConfirmation);
    assert_eq!(h.manager.pending_media_choices().len(), 1);

    h.manager
        .choose_media(choice.id, select(&choice.options[0].id))
        .await
        .unwrap();
    let closed = next_event(&mut ui, "the choice closes", |e| match e {
        UiEvent::ConfirmationClosed { id } => Some(*id),
        _ => None,
    })
    .await;
    assert_eq!(closed, choice.id);
    assert_eq!(
        h.manager.pending_media_choices(),
        [] as [wirecatch_protocol::app::MediaChoice; 0]
    );
    let row = h.manager.list_downloads().remove(0);
    assert_eq!(row.category, Category::Video);
    let media = row.media.clone().unwrap();
    assert_eq!(
        (media.quality.as_str(), media.source),
        ("720p", MediaKind::Hls)
    );
    let done = h.wait_status(row.id, DownloadStatus::Completed).await;
    assert!(
        done.file_name.starts_with("Holiday clip"),
        "{}",
        done.file_name
    );
    assert_eq!(std::fs::read(&done.path).unwrap(), best);
    assert_eq!(done.done, best.len() as u64);
    // The browser's cookies went to the playlist's own server.
    let seen = server.seen_at("hls/master.m3u8");
    assert!(seen.iter().any(|s| s.headers.get("cookie").is_some()));
    Ok(())
}

/// A stream whose name is taken in the folder asks, as a file does, and the answer puts it in place
/// without downloading it again (D96).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_whose_name_is_taken_asks_and_then_replaces() -> TestResult {
    let server = FileServer::start().await;
    let best = hls(&server, false, false);
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let capture = media_capture(
        server.url("hls/master.m3u8"),
        MediaKind::Hls,
        Some("Holiday clip"),
    );
    let download =
        async |h: &Harness, ui: &mut tokio::sync::broadcast::Receiver<UiEvent>, tab: &str| {
            let capture = NewDownload {
                handover_id: tab.into(),
                ..capture.clone()
            };
            h.manager.add_capture(capture).await.unwrap();
            let choice = choice_requested(ui).await;
            h.manager
                .choose_media(choice.id, select(&choice.options[0].id))
                .await
                .unwrap();
        };
    download(&h, &mut ui, "first").await;
    let first = h.manager.list_downloads().remove(0);
    let first = h.wait_status(first.id, DownloadStatus::Completed).await;
    std::fs::write(&first.path, b"edited since")?;

    download(&h, &mut ui, "second").await;
    let question = next_event(&mut ui, "the name is asked about", |e| match e {
        UiEvent::FileExistsRequested(question) => Some(question.clone()),
        _ => None,
    })
    .await;
    assert!(!question.same_file);
    assert_eq!(std::fs::read(&first.path)?, b"edited since");
    let fetched = server.seen_at("hls/720/seg0.ts").len();

    h.manager.answer_file_exists(
        question.id,
        FileExistsAnswer {
            choice: FileExistsChoice::Replace,
            remember: false,
        },
    )?;
    let done = h
        .wait_status(question.download, DownloadStatus::Completed)
        .await;
    assert_eq!(done.path, first.path);
    assert_eq!(std::fs::read(&done.path)?, best);
    assert_eq!(server.seen_at("hls/720/seg0.ts").len(), fetched);
    Ok(())
}

/// Replace on a name whose extension differs from the planned one places the finished file that waits, without fetching anything again or leaving its work folder behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replace_with_another_extension_places_the_waiting_file() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let capture = media_capture(
        server.url("hls/master.m3u8"),
        MediaKind::Hls,
        Some("Holiday clip"),
    );
    h.manager
        .add_capture(NewDownload {
            handover_id: "first".into(),
            ..capture.clone()
        })
        .await?;
    let choice = choice_requested(&mut ui).await;
    h.manager
        .choose_media(choice.id, select(&choice.options[0].id))
        .await?;
    let first = h.manager.list_downloads().remove(0);
    let first = h.wait_status(first.id, DownloadStatus::Completed).await;
    let finished = Path::new(&first.path);
    let folder = finished.parent().ok_or("no folder")?.to_path_buf();
    let finished_ext = finished
        .extension()
        .ok_or("no extension")?
        .to_string_lossy()
        .into_owned();
    let taken = folder.join(format!("clip.{finished_ext}"));
    std::fs::write(&taken, b"older")?;

    h.manager
        .add_capture(NewDownload {
            handover_id: "second".into(),
            ..capture.clone()
        })
        .await?;
    let choice = choice_requested(&mut ui).await;
    let mut typed = select(&choice.options[0].id);
    typed.file_name = Some("clip".into());
    h.manager.choose_media(choice.id, typed).await?;
    let question = next_event(&mut ui, "the name is asked about", |e| match e {
        UiEvent::FileExistsRequested(question) => Some(question.clone()),
        _ => None,
    })
    .await;
    let fetched = server.seen_at("hls/720/seg0.ts").len();
    h.manager.answer_file_exists(
        question.id,
        FileExistsAnswer {
            choice: FileExistsChoice::Replace,
            remember: false,
        },
    )?;
    let done = h
        .wait_status(question.download, DownloadStatus::Completed)
        .await;
    assert_eq!(server.seen_at("hls/720/seg0.ts").len(), fetched);
    assert_eq!(Path::new(&done.path), taken);
    assert_ne!(std::fs::read(&taken)?, b"older");
    assert!(
        !wirecatch_engine::naming::partial_path(&folder.join("clip"), wirecatch_media::WORK_SUFFIX)
            .exists()
    );
    Ok(())
}

/// Clicked again while it is read or waits for its quality, a video joins that question and its
/// window comes to the front (D89); a second click never reads it a second time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_video_clicked_again_shows_its_question() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let url = server.url("hls/master.m3u8");
    h.manager
        .add_capture(media_capture(&url, MediaKind::Hls, None))
        .await?;
    let choice = choice_requested(&mut ui).await;

    let mut again = media_capture(&url, MediaKind::Hls, None);
    again.handover_id = "a second click".into();
    h.manager.add_capture(again).await?;
    let repeated = next_event(&mut ui, "CaptureRepeated", |e| match e {
        UiEvent::CaptureRepeated(repeated) => Some(*repeated),
        _ => None,
    })
    .await;
    assert_eq!(repeated, Repeated::Question(choice.id));
    assert_eq!(h.manager.pending_media_choices().len(), 1);

    // Its download keeps the link, so a click once it runs finds the download (see `again.rs`).
    h.manager
        .choose_media(choice.id, select(&choice.options[0].id))
        .await?;
    assert_eq!(h.manager.list_downloads()[0].url, url.to_string());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_choice_whose_queue_is_deleted_goes_to_the_default_queue() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let later = h
        .manager
        .create_queue(wirecatch_protocol::app::QueueSettings::new("Later"))?;
    let mut capture = media_capture(server.url("hls/master.m3u8"), MediaKind::Hls, None);
    capture.queue = Some(later.id);
    h.manager.add_capture(capture).await.unwrap();
    let choice = choice_requested(&mut ui).await;

    h.manager.delete_queue(later.id)?;
    h.manager
        .choose_media(choice.id, select(&choice.options[0].id))
        .await
        .unwrap();
    let row = h.manager.list_downloads().remove(0);
    assert_eq!(row.queue, DEFAULT_QUEUE_ID);
    h.wait_status(row.id, DownloadStatus::Completed).await;
    Ok(())
}

/// Turns off "Ask before each video" (D50), with `quality` and `fallback` saved.
fn without_asking(h: &Harness, quality: VideoQuality, fallback: QualityFallback) -> TestResult {
    let mut settings = h.manager.get_settings();
    settings.media.ask_each_time = false;
    settings.media.quality = quality;
    settings.media.fallback = fallback;
    h.manager
        .change_settings(wirecatch_test_support::settings::whole_patch(&settings))?;
    Ok(())
}

/// The download a video caught without asking becomes; no window was asked for on the way.
async fn caught_without_asking(
    ui: &mut tokio::sync::broadcast::Receiver<UiEvent>,
) -> DownloadSummary {
    next_event(ui, "the capture of a video", |e| match e {
        UiEvent::Captured(row) => Some(row.clone()),
        UiEvent::MediaAnalysing { .. } | UiEvent::MediaChoiceRequested(_) => {
            panic!("a window was asked for: {e:?}")
        }
        _ => None,
    })
    .await
}

/// D50: with "Ask before each video" off, a video is read and downloads at the saved
/// resolution without a window, and nothing it did changes the saved choices.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_video_downloads_with_the_saved_choices_without_asking() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    without_asking(&h, VideoQuality::Height(360), QualityFallback::Ask)?;
    let before = h.manager.get_settings();
    let mut ui = h.manager.subscribe();
    let capture = media_capture(server.url("hls/master.m3u8"), MediaKind::Hls, Some("Clip"));
    let reply = h.manager.add_capture(capture).await.unwrap();
    assert_eq!(reply.action, AddAction::AwaitingConfirmation);
    assert_eq!(h.manager.media_being_read(), []);
    // D67: told as added at once, by its title, before it is read.
    let told = next_event(&mut ui, "the video told as added", |e| match e {
        UiEvent::MediaCaptured { title, .. } => Some(title.clone()),
        _ => None,
    })
    .await;
    assert_eq!(told, "Clip");

    let row = caught_without_asking(&mut ui).await;
    let media = row.media.clone().unwrap();
    assert_eq!((media.quality.as_str(), media.instead_of), ("360p", None));
    assert_eq!(h.manager.pending_media_choices(), [] as [MediaChoice; 0]);
    h.wait_status(row.id, DownloadStatus::Completed).await;
    assert_eq!(h.manager.get_settings(), before);
    Ok(())
}

/// D50: a video without the saved resolution takes the next lower one (the lowest
/// when none is lower) or the next higher one (the best when none is higher), and
/// its row says which resolution it stands in for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_resolution_falls_back_as_saved() -> TestResult {
    for (saved, fallback, taken) in [
        (1080, QualityFallback::Lower, "720p"),
        (480, QualityFallback::Lower, "360p"),
        (240, QualityFallback::Lower, "360p"),
        (480, QualityFallback::Higher, "720p"),
        (1080, QualityFallback::Higher, "720p"),
    ] {
        let server = FileServer::start().await;
        hls(&server, false, false);
        let h = Harness::new().await?;
        without_asking(&h, VideoQuality::Height(saved), fallback)?;
        let mut ui = h.manager.subscribe();
        let capture = media_capture(server.url("hls/master.m3u8"), MediaKind::Hls, None);
        h.manager.add_capture(capture).await.unwrap();
        let media = caught_without_asking(&mut ui).await.media.unwrap();
        assert_eq!(
            (media.quality.as_str(), media.instead_of),
            (taken, Some(format!("{saved}p"))),
            "{saved}p, {fallback:?}"
        );
    }
    Ok(())
}

/// D50: with "Ask me", a video without the saved resolution opens the window on
/// the closest lower one and says what is missing; what is picked there leaves
/// the saved resolution as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ask_opens_the_window_when_the_resolution_is_missing() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    without_asking(&h, VideoQuality::Height(1080), QualityFallback::Ask)?;
    let mut ui = h.manager.subscribe();
    let capture = media_capture(server.url("hls/master.m3u8"), MediaKind::Hls, None);
    h.manager.add_capture(capture).await.unwrap();
    let choice = next_event(&mut ui, "the quality window", |e| match e {
        UiEvent::MediaAnalysing { .. } => panic!("the reading asked for a window"),
        UiEvent::MediaChoiceRequested(c) => Some(c.clone()),
        _ => None,
    })
    .await;
    assert_eq!(choice.missing_quality.as_deref(), Some("1080p"));
    assert_eq!(choice.start.option_id, choice.options[0].id);
    assert_eq!(choice.options[0].height, Some(720));

    let pick = select(&choice.options[1].id);
    let id = h.manager.choose_media(choice.id, pick).await.unwrap();
    assert_eq!(h.manager.get_download(id)?.media.unwrap().instead_of, None);
    assert_eq!(
        h.manager.get_settings().media.quality,
        VideoQuality::Height(1080)
    );
    Ok(())
}

/// D50: the window starts on the saved resolution and keeps the one picked there, and an answer leaves whether the next video asks as it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_window_remembers_the_resolution_and_leaves_whether_to_ask() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let capture = media_capture(server.url("hls/master.m3u8"), MediaKind::Hls, None);
    h.manager.add_capture(capture).await.unwrap();
    let choice = choice_requested(&mut ui).await;
    assert_eq!(choice.start.option_id, choice.options[0].id);
    assert_eq!(choice.missing_quality, None);

    let pick = select(&choice.options[1].id);
    h.manager.choose_media(choice.id, pick).await.unwrap();
    let media = h.manager.get_settings().media;
    assert_eq!(
        (media.quality, media.ask_each_time),
        (VideoQuality::Height(360), true)
    );
    Ok(())
}

/// The resolution saved after a pick, with Remember set to `remember` once the window is open.
async fn saved_quality_after_a_pick(remember: bool, later: bool) -> TestResult<VideoQuality> {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let capture = media_capture(server.url("hls/master.m3u8"), MediaKind::Hls, None);
    h.manager.add_capture(capture).await?;
    let choice = choice_requested(&mut ui).await;
    let mut settings = h.manager.get_settings();
    settings.media.remember_choices = remember;
    h.manager
        .change_settings(wirecatch_test_support::settings::whole_patch(&settings))?;
    let pick = MediaSelection {
        later,
        ..select(&choice.options[1].id)
    };
    h.manager.choose_media(choice.id, pick).await?;
    assert_eq!(h.manager.get_settings().media.remember_choices, remember);
    Ok(h.manager.get_settings().media.quality)
}

/// D200: Remember on saves the pick, whichever button answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remember_on_saves_the_pick() -> TestResult {
    for later in [false, true] {
        assert_eq!(
            saved_quality_after_a_pick(true, later).await?,
            VideoQuality::Height(360),
            "later: {later}"
        );
    }
    Ok(())
}

/// D200: Remember off applies the pick to that video only, whichever button answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remember_off_leaves_the_saved_choices() -> TestResult {
    for later in [false, true] {
        assert_eq!(
            saved_quality_after_a_pick(false, later).await?,
            VideoQuality::Best,
            "later: {later}"
        );
    }
    Ok(())
}

/// D200: Remember changed and the window cancelled keeps the change and saves no pick.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_after_changing_remember_saves_no_pick() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let capture = media_capture(server.url("hls/master.m3u8"), MediaKind::Hls, None);
    h.manager.add_capture(capture).await.unwrap();
    let choice = choice_requested(&mut ui).await;
    let mut expected = h.manager.get_settings();
    expected.media.remember_choices = false;
    h.manager
        .change_settings(wirecatch_test_support::settings::whole_patch(&expected))?;

    h.manager.dismiss_media_choice(choice.id)?;
    assert_eq!(h.manager.get_settings(), expected);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn joining_separate_audio_needs_the_add_on() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, true);
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let capture = media_capture(server.url("hls/master.m3u8"), MediaKind::Hls, None);
    h.manager.add_capture(capture).await.unwrap();
    let choice = choice_requested(&mut ui).await;
    let video = &choice.options[0];
    assert!(video.needs_ffmpeg, "{video:?}");
    assert_eq!(video.label, "720p, MP4");
    let audio = choice.options.iter().find(|o| o.audio_only).unwrap();
    assert!(!audio.needs_ffmpeg);

    let error = h
        .manager
        .choose_media(choice.id, select(&video.id))
        .await
        .unwrap_err();
    assert!(matches!(error, CoreError::AddonRequired), "{error}");
    let (addon, url, id) = next_event(&mut ui, "AddonRequired", |e| match e {
        UiEvent::AddonRequired { addon, url, id } => Some((addon.clone(), url.clone(), *id)),
        _ => None,
    })
    .await;
    assert_eq!(id, choice.id, "the choice that waits for the add-on");

    assert_eq!(addon.state, AddonState::NotInstalled);
    assert!(url.ends_with("master.m3u8"));
    // The choice is still there to make again.
    assert_eq!(h.manager.pending_media_choices().len(), 1);
    // An unknown option is refused, and a dismissed choice is gone.
    assert!(
        h.manager
            .choose_media(choice.id, select("nope"))
            .await
            .is_err()
    );
    h.manager.dismiss_media_choice(choice.id).unwrap();
    assert_eq!(
        h.manager.pending_media_choices(),
        [] as [wirecatch_protocol::app::MediaChoice; 0]
    );
    assert!(matches!(
        h.manager.dismiss_media_choice(choice.id),
        Err(CoreError::ConfirmationNotFound(_))
    ));
    Ok(())
}

/// A stream with separate H.264 video and Opus audio, which the join puts in MKV.
fn hls_for_mkv(server: &FileServer) {
    server.put(
        "mkv/master.m3u8",
        "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",DEFAULT=YES,URI=\"audio/index.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=1280x720,CODECS=\"avc1.4d401f,opus\",AUDIO=\"aud\"\n720/index.m3u8\n",
    );
    for track in ["720", "audio"] {
        server.put(
            &format!("mkv/{track}/index.m3u8"),
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:4.0,\nseg0.ts\n#EXT-X-ENDLIST\n",
        );
        // Starts like an MPEG-TS packet, so the join hands it to (the fake) ffmpeg.
        let mut segment = test_data(SEGMENT);
        segment[0] = 0x47;
        server.put(&format!("mkv/{track}/seg0.ts"), segment);
    }
}

/// A video goes straight to its typed name, with no server's answer to settle it: a slash in it is still part of the name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slash_in_a_typed_video_name_keeps_the_words_before_it() -> TestResult {
    let server = FileServer::start().await;
    hls_for_mkv(&server);
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(
            server.url("mkv/master.m3u8"),
            MediaKind::Hls,
            None,
        ))
        .await?;
    let choice = choice_requested(&mut ui).await;
    let video = choice.options.iter().find(|o| !o.audio_only).unwrap();
    let mut selection = select(&video.id);
    selection.file_name = Some("AC/DC Live".into());
    let id = h.manager.choose_media(choice.id, selection).await?;
    let done = h.wait_status(id, DownloadStatus::Completed).await;
    assert_eq!(
        Path::new(&done.path).file_stem().and_then(|n| n.to_str()),
        Some("AC-DC Live")
    );
    Ok(())
}

/// A typed name that core cut to length, and that is numbered when the file is put in place because a file has the name and the setting keeps both (D96), still finishes when the join changes its extension: it is longer than the names the engine makes itself. Chinese takes three bytes a character but one UTF-16 unit, so the work folders under its name stay within what Windows starts a program in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_numbered_name_finishes_in_the_container_the_join_picks() -> TestResult {
    let server = FileServer::start().await;
    hls_for_mkv(&server);
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tune(&h.manager, |s| {
        s.when_file_exists = WhenFileExists::KeepBoth;
    })?;
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(
            server.url("mkv/master.m3u8"),
            MediaKind::Hls,
            None,
        ))
        .await
        .unwrap();
    let choice = choice_requested(&mut ui).await;
    let video = choice.options.iter().find(|o| !o.audio_only).unwrap();
    let typed = format!("{}.mp4", "中".repeat(150));
    let folder = Path::new(&choice.folder);
    std::fs::create_dir_all(folder)?;
    let planned = folder.join(wirecatch_engine::naming::sanitize(&typed));
    let taken = wirecatch_streams::extension::with_extension(&planned, "mkv");
    std::fs::write(&taken, b"theirs")?;
    let mut selection = select(&video.id);
    selection.file_name = Some(typed);
    h.manager.choose_media(choice.id, selection).await.unwrap();
    let row = h.manager.list_downloads().remove(0);
    assert_eq!(Path::new(&row.path), planned);
    let done = wait_until("the download to end", || {
        h.manager
            .list_downloads()
            .into_iter()
            .find(|r| r.id == row.id)
            .filter(|r| matches!(r.status, DownloadStatus::Completed | DownloadStatus::Failed))
    })
    .await;
    assert_eq!(done.status, DownloadStatus::Completed, "{:?}", done.error);
    let finished = Path::new(&done.path);
    let stem = taken.file_stem().unwrap().to_string_lossy().into_owned();
    assert_eq!(finished, folder.join(format!("{stem} (1).mkv")));
    assert!(finished.is_file());
    assert_eq!(std::fs::read(&taken)?, b"theirs");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_live_stream_says_so_in_the_list() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, true, false);
    let h = Harness::new().await?;
    let capture = media_capture(server.url("hls/master.m3u8"), MediaKind::Hls, Some("Live"));
    h.manager.add_capture(capture).await.unwrap();
    let row = wait_until("the failed row", || h.manager.list_downloads().pop()).await;
    let row = h.wait_status(row.id, DownloadStatus::Failed).await;
    let error = row.error.unwrap();
    assert!(
        error.message.contains("live broadcast"),
        "{}",
        error.message
    );
    assert_eq!(error.fix, None);
    assert_eq!(
        h.manager.pending_media_choices(),
        [] as [wirecatch_protocol::app::MediaChoice; 0]
    );
    // An unfinished video stays where its parts are.
    let elsewhere = h.folders.home.join("Elsewhere");
    let moved = h
        .manager
        .set_download_folder(row.id, &elsewhere.to_string_lossy())
        .await;
    assert!(matches!(moved, Err(CoreError::WrongState(_))), "{moved:?}");
    Ok(())
}

/// The fake yt-dlp's description of a page: 1080p video and audio as separate
/// files, and a 360p file with both.
fn page_info(server: &FileServer, video: &[u8], audio: &[u8]) -> String {
    server.put("fmt/video.mp4", video.to_vec());
    server.put("fmt/audio.m4a", audio.to_vec());
    server.put("fmt/small.mp4", b"small".to_vec());
    let headers = serde_json::json!({"User-Agent": "yt-dlp-agent", "X-Format": "yes"});
    serde_json::json!({
        "title": "Cats: the movie",
        "formats": [
            {"format_id": "140", "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 128,
             "protocol": "https", "url": server.url("fmt/audio.m4a").as_str(), "filesize": audio.len(), "http_headers": headers},
            {"format_id": "137", "ext": "mp4", "vcodec": "avc1.640028", "acodec": "none", "height": 1080, "tbr": 4000,
             "protocol": "https", "url": server.url("fmt/video.mp4").as_str(), "filesize": video.len(), "http_headers": headers},
            {"format_id": "18", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a", "height": 360, "tbr": 500,
             "protocol": "https", "url": server.url("fmt/small.mp4").as_str()},
        ]
    })
    .to_string()
}

/// A link added in the app, started at once, to the default queue and folder.
fn added(url: &impl ToString) -> AddRequest {
    AddRequest {
        url: url.to_string().into(),
        queue: None,
        folder: None,
        file_name: None,
        start: true,
    }
}

/// D51: a video page added in the app (a known video site's link) is read for
/// its qualities like a page from the browser, and the same page added again
/// while it waits is the same question.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_video_page_added_in_the_app_asks_for_a_quality() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tell_tool(
        &h,
        "info.json",
        &page_info(&server, &mp4_data(1024), &mp4_data(1024)),
    )?;
    let mut ui = h.manager.subscribe();
    let id = h.manager.add_video_page(added(&server.url("watch/7")))?;
    let reading = next_event(&mut ui, "MediaAnalysing", |e| match e {
        UiEvent::MediaAnalysing { id, .. } => Some(*id),
        _ => None,
    })
    .await;
    assert_eq!(reading, id);
    let choice = choice_requested(&mut ui).await;
    assert_eq!((choice.id, choice.title.as_str()), (id, "Cats: the movie"));
    assert_eq!(h.manager.add_video_page(added(&server.url("watch/7")))?, id);
    assert_eq!(h.manager.list_downloads(), []);
    Ok(())
}

/// D51: a link added in the app whose server answers with a web page, while the
/// media add-on is installed, gives way to reading that page for its video.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_added_link_that_answers_with_a_web_page_is_read_for_its_video() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tell_tool(
        &h,
        "info.json",
        &page_info(&server, &mp4_data(1024), &mp4_data(1024)),
    )?;
    server.put_typed(
        "clip/page.html",
        "<html><video></video></html>",
        "text/html; charset=utf-8",
    );
    let folder = h.root.path().join("files");
    std::fs::create_dir_all(&folder)?;
    let (previous_part, _) = wirecatch_engine::naming::part_paths(&folder.join("page.html"));
    std::fs::write(&previous_part, b"an earlier transfer")?;
    let mut request = added(&server.url("clip/page.html"));
    request.folder = Some(folder.to_string_lossy().into_owned());
    let mut ui = h.manager.subscribe();
    h.manager.add_download(request).await?;
    let choice = choice_requested(&mut ui).await;
    assert_eq!(choice.title, "Cats: the movie");
    // The plain download gave way to the question.
    wait_until("the page's download gone", || {
        h.manager.list_downloads().is_empty().then_some(())
    })
    .await;
    assert_eq!(std::fs::read(previous_part)?, b"an earlier transfer");
    Ok(())
}

/// A queue in the run its start time began, whose only download is the page at `page`.
async fn page_in_a_run(h: &Harness, server: &FileServer, page: &str) -> TestResult {
    h.clock.set(monday(1, 0)?);
    let mut main = h
        .manager
        .list_queues()
        .into_iter()
        .find(|q| q.id == DEFAULT_QUEUE_ID)
        .ok_or("the default queue is missing")?;
    main.settings.schedule = Some(Schedule {
        start: TimeOfDay { hour: 2, minute: 0 },
        stop: None,
        days: vec![],
    });
    h.manager.update_queue(main.id, main.settings)?;
    h.manager.add_download(added(&server.url(page))).await?;
    h.clock.set(monday(2, 0)?);
    Ok(())
}

/// A run goes on while its last download's page is read and its question waits, and the video it finds downloads at once. A run that ended here would not come back, so the wait for the question stands for the read too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queue_run_outlasts_the_page_read_of_its_last_download() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let (video, audio) = (mp4_data(KIB_USIZE), mp4_data(KIB_USIZE));
    tell_tool(&h, "info.json", &page_info(&server, &video, &audio))?;
    server.put_typed("clip/9", "<html></html>", "text/html; charset=utf-8");
    let mut ui = h.manager.subscribe();
    page_in_a_run(&h, &server, "clip/9").await?;

    let choice = choice_requested(&mut ui).await;
    let in_run = h
        .manager
        .list_queues()
        .iter()
        .any(|q| q.id == DEFAULT_QUEUE_ID && q.status.running_until_empty);
    assert!(in_run, "the run ended while the page was read");
    let id = h.manager.choose_media(choice.id, select("137+140")).await?;
    h.wait_status(id, DownloadStatus::Completed).await;
    Ok(())
}

/// A page without a video downloads as the file it is, in the same run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queue_run_outlasts_a_page_read_that_finds_no_video() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tell_tool(&h, "fail.txt", "[generic] Unsupported URL")?;
    server.put_typed("about", "<html></html>", "text/html");
    page_in_a_run(&h, &server, "about").await?;
    wait_until("the page's own download", || {
        h.manager
            .list_downloads()
            .into_iter()
            .find(|r| r.status == DownloadStatus::Completed)
    })
    .await;
    Ok(())
}

/// A name typed for a link that turns out to be a page without a video reaches the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_typed_name_survives_a_page_without_a_video() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tell_tool(&h, "fail.txt", "[generic] Unsupported URL")?;
    server.put_typed("about", "<html></html>", "text/html");
    let mut request = added(&server.url("about"));
    request.file_name = Some("report.html".into());
    h.manager.add_download(request).await?;
    let row = wait_until("the page's own download", || {
        h.manager
            .list_downloads()
            .into_iter()
            .find(|r| r.status == DownloadStatus::Completed)
    })
    .await;
    assert_eq!(row.file_name, "report.html");
    Ok(())
}

/// A name typed for a link that turns out to be a video names the video, whichever way the link was read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_typed_name_names_the_video() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tell_tool(
        &h,
        "info.json",
        &page_info(&server, &mp4_data(1024), &mp4_data(1024)),
    )?;
    server.put_typed("clip/9", "<html><video></video></html>", "text/html");
    let mut ui = h.manager.subscribe();
    let mut request = added(&server.url("clip/9"));
    request.file_name = Some("holiday.mp4".into());
    h.manager.add_download(request).await?;
    assert_eq!(choice_requested(&mut ui).await.title, "holiday");

    let mut request = added(&server.url("watch/40"));
    request.file_name = Some("Dr. Who".into());
    h.manager.add_video_page(request)?;
    assert_eq!(choice_requested(&mut ui).await.title, "Dr. Who");
    Ok(())
}

/// A download that gave way to reading its page keeps its link until the video is decided: a quit before the question is answered loses nothing, and answering it leaves one row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_that_gave_way_to_its_page_survives_a_restart() -> TestResult {
    let server = FileServer::start().await;
    let mut h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tell_tool(
        &h,
        "info.json",
        &page_info(&server, &mp4_data(1024), &mp4_data(1024)),
    )?;
    server.put_typed("clip/9", "<html><video></video></html>", "text/html");
    let mut ui = h.manager.subscribe();
    let mut request = added(&server.url("clip/9"));
    request.file_name = Some("holiday.mp4".into());
    h.manager.add_download(request).await?;
    choice_requested(&mut ui).await;

    h.restart().await?;

    let choice = wait_until("the question asked again", || {
        h.manager.pending_media_choices().pop()
    })
    .await;
    assert_eq!(choice.title, "holiday");
    let id = h.manager.choose_media(choice.id, select("137+140")).await?;
    h.wait_status(id, DownloadStatus::Completed).await;

    h.restart().await?;

    assert_eq!(h.manager.pending_media_choices().len(), 0);
    let rows = h.manager.list_downloads();
    assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [id]);
    Ok(())
}

/// D51: a page with no video on it downloads as the page it is, without a
/// failed row; without the media add-on it is not read at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_added_page_without_a_video_downloads_as_it_is() -> TestResult {
    let page = "<html><p>No video here.</p></html>";
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tell_tool(&h, "fail.txt", "[generic] Unsupported URL")?;
    server.put_typed("about", page, "text/html");
    h.manager.add_download(added(&server.url("about"))).await?;
    let row = wait_until("the page's own download", || {
        h.manager
            .list_downloads()
            .into_iter()
            .find(|r| r.status == DownloadStatus::Completed)
    })
    .await;
    assert_eq!(std::fs::read_to_string(&row.path)?, page);
    assert_eq!(h.manager.list_downloads().len(), 1);
    assert_eq!(ytdlp_calls(&h)?.len(), 1);

    let plain = Harness::new().await?;
    let id = plain
        .manager
        .add_download(added(&server.url("about")))
        .await?;
    let done = plain.wait_status(id, DownloadStatus::Completed).await;
    assert_eq!(std::fs::read_to_string(&done.path)?, page);
    Ok(())
}

/// Whether each yt-dlp call so far had the browser's cookies.
fn cookie_use(h: &Harness) -> TestResult<Vec<bool>> {
    ytdlp_calls(h)?
        .iter()
        .map(|call| Ok(args(call)?.contains(&"--cookies".to_string())))
        .collect()
}

/// YouTube is read without the browser's sign-in first: with a signed-in
/// browser's cookies yt-dlp gets video addresses YouTube often refuses.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn youtube_is_read_without_the_browser_sign_in_first() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let (video, audio) = (mp4_data(1024), mp4_data(1024));
    tell_tool(&h, "info.json", &page_info(&server, &video, &audio))?;
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(
            "https://www.youtube.com/watch?v=Y_nLA7iE2Uk",
            MediaKind::Page,
            None,
        ))
        .await
        .unwrap();
    choice_requested(&mut ui).await;
    assert_eq!(cookie_use(&h)?, [false]);
    Ok(())
}

/// A video that needs the sign-in (age-restricted, members-only, private) is
/// read again with the browser's cookies when reading it without them fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn youtube_uses_the_browser_sign_in_when_the_video_needs_it() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let (video, audio) = (mp4_data(1024), mp4_data(1024));
    tell_tool(&h, "info.json", &page_info(&server, &video, &audio))?;
    tell_tool(
        &h,
        "fail-without-cookies.txt",
        "[youtube] Y_nLA7iE2Uk: Sign in to confirm your age",
    )?;
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(
            "https://youtu.be/Y_nLA7iE2Uk",
            MediaKind::Page,
            None,
        ))
        .await
        .unwrap();
    choice_requested(&mut ui).await;
    assert_eq!(cookie_use(&h)?, [false, true]);
    Ok(())
}

/// A failure that is not about signing in (a removed video) is not tried again with the browser's cookies: they would not help, and are kept from the add-on when they need not be shared.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn youtube_is_not_read_again_with_the_sign_in_for_other_failures() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tell_tool(
        &h,
        "fail-without-cookies.txt",
        "[youtube] Y_nLA7iE2Uk: Video unavailable",
    )?;
    h.manager
        .add_capture(media_capture(
            "https://youtu.be/Y_nLA7iE2Uk",
            MediaKind::Page,
            None,
        ))
        .await
        .unwrap();
    let row = wait_until("the failed row", || h.manager.list_downloads().pop()).await;
    let row = h.wait_status(row.id, DownloadStatus::Failed).await;
    assert!(
        row.error
            .as_ref()
            .is_some_and(|e| e.message.contains("no longer available")),
        "{:?}",
        row.error
    );
    assert_eq!(cookie_use(&h)?, [false]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_is_read_with_yt_dlp_and_video_and_audio_are_joined() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let (video, audio) = (mp4_data(300 * KIB_USIZE), mp4_data(100 * KIB_USIZE));
    tell_tool(&h, "info.json", &page_info(&server, &video, &audio))?;
    // Long enough for the "Processing" status to be seen.
    tell_tool(&h, "ffmpeg-delay-ms", "800")?;
    let mut ui = h.manager.subscribe();
    let page = server.url("watch/1").to_string();
    h.manager
        .add_capture(media_capture(&page, MediaKind::Page, Some("ignored title")))
        .await
        .unwrap();
    let choice = choice_requested(&mut ui).await;
    assert_eq!(choice.title, "Cats: the movie");
    let labels: Vec<&str> = choice.options.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(labels, ["1080p, MP4", "360p, MP4", "Audio only, M4A"]);
    let best = &choice.options[0];
    assert_eq!(best.id, "137+140");
    assert!(best.needs_ffmpeg);
    assert_eq!(best.size, Some((video.len() + audio.len()) as u64));

    let calls = ytdlp_calls(&h)?;
    assert_eq!(calls.len(), 1);
    check_page_reading(&calls[0], &page)?;

    h.manager
        .choose_media(choice.id, select("137+140"))
        .await
        .unwrap();
    let row = h.manager.list_downloads().remove(0);
    assert_eq!(row.media.as_ref().unwrap().quality, "1080p");
    h.wait_status(row.id, DownloadStatus::Processing).await;
    let done = h.wait_status(row.id, DownloadStatus::Completed).await;
    assert_eq!(
        extension(&done.file_name),
        Some("mp4"),
        "{}",
        done.file_name
    );
    check_joined_by_copying(&done.path)?;
    assert!(!wirecatch_media::work_dir(Path::new(&done.path)).exists());
    // The format's own headers were sent with the format, never the page's cookies.
    for seen in server.seen_at("fmt/video.mp4") {
        assert_eq!(seen.headers.get("x-format").unwrap(), "yes");
        assert_eq!(seen.headers.get("user-agent").unwrap(), "yt-dlp-agent");
        assert!(seen.headers.get("cookie").is_none());
    }
    // Read for the choice only: the start takes that reading.
    assert_eq!(ytdlp_calls(&h)?.len(), 1);
    Ok(())
}

/// Checks that yt-dlp read the page with an argument vector Wirecatch
/// controls, and with the browser's cookies in a file bound to the page's
/// host, readable only by the user, and deleted right after.
fn check_page_reading(call: &serde_json::Value, page: &str) -> TestResult {
    let argv = args(call)?;
    for expected in [
        "--ignore-config",
        "--no-playlist",
        "--no-js-runtimes",
        "-J",
        "--cookies",
    ] {
        assert!(
            argv.contains(&expected.to_string()),
            "{expected} missing from {argv:?}"
        );
    }
    let deno = argv
        .windows(2)
        .find(|w| w[0] == "--js-runtimes")
        .map(|w| w[1].clone())
        .ok_or("no --js-runtimes")?;
    assert!(
        deno.strip_prefix("deno:")
            .is_some_and(|path| Path::new(path).is_file()),
        "{deno}"
    );
    assert_eq!(argv[argv.len() - 2..], ["--".to_string(), page.to_string()]);
    assert!(argv.contains(&"User-Agent:TestBrowser/2".to_string()));
    let cookies = call["cookies"].as_str().ok_or("no cookies were passed")?;
    assert!(cookies.starts_with("# Netscape HTTP Cookie File\n"));
    assert!(cookies.contains("127.0.0.1\tFALSE\t/\tFALSE\t"));
    assert!(cookies.contains("\tsession\tabc123\n") && cookies.contains("\ttheme\tdark\n"));
    if cfg!(unix) {
        assert_eq!(call["cookies_mode"].as_u64(), Some(0o600));
    }
    let cookies_path = call["cookies_path"].as_str().ok_or("no cookies file")?;
    assert!(
        !Path::new(cookies_path).exists(),
        "the cookies file was left behind"
    );
    Ok(())
}

/// Checks that the fake ffmpeg, which writes its arguments into the file at
/// `path`, copied both parts without re-encoding, each read as the format it
/// was recognized as, from a file only.
fn check_joined_by_copying(path: &str) -> TestResult {
    let joined = std::fs::read_to_string(path)?;
    let lines: Vec<&str> = joined.lines().collect();
    assert!(lines.windows(2).any(|w| w == ["-c", "copy"]), "{joined}");
    assert_eq!(lines.iter().filter(|l| **l == "-i").count(), 2);
    assert_eq!(
        lines
            .windows(2)
            .filter(|w| w == &["-protocol_whitelist", "file"])
            .count(),
        2,
        "{joined}"
    );
    assert_eq!(
        lines.windows(2).filter(|w| w == &["-f", "mov"]).count(),
        2,
        "{joined}"
    );
    Ok(())
}

/// Statuses a row went through, from the events received so far.
fn statuses_seen(
    ui: &mut tokio::sync::broadcast::Receiver<UiEvent>,
    id: wirecatch_protocol::DownloadId,
) -> Vec<(DownloadStatus, Option<String>)> {
    let mut seen = Vec::new();
    loop {
        match ui.try_recv() {
            Ok(UiEvent::DownloadsChanged(rows)) => seen.extend(
                rows.into_iter()
                    .filter(|r| r.id == id)
                    .map(|r| (r.status, r.error.map(|e| e.message))),
            ),
            Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(_) => return seen,
        }
    }
}

/// Starts the 1080p video and audio of `page_info` from page `watch/<n>`.
async fn start_page_video(
    h: &Harness,
    server: &FileServer,
    n: u32,
) -> TestResult<wirecatch_protocol::DownloadId> {
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(
            server.url(&format!("watch/{n}")),
            MediaKind::Page,
            None,
        ))
        .await?;
    let choice = choice_requested(&mut ui).await;
    h.manager.choose_media(choice.id, select("137+140")).await?;
    Ok(h.manager.list_downloads()[0].id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recaptured_video_page_refreshes_the_original_download() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    install(&h).await?;
    let (video, audio) = (mp4_data(300 * KIB_USIZE), mp4_data(20 * KIB_USIZE));
    tell_tool(&h, "info.json", &page_info(&server, &video, &audio))?;
    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, true)?;

    let id = start_page_video(&h, &server, 20).await?;
    // The site adds its own parameters to the page it opens, as YouTube does in a playlist.
    let mut url = server.url("watch/20");
    url.set_query(Some("index=8"));
    let (saved, result) = tokio::sync::oneshot::channel();
    // This older capture did not record whether its page was private.
    assert_eq!(
        h.manager
            .watch_link(id, saved, wirecatch_engine::CancellationToken::new())?,
        wirecatch_core::LinkWatch::Started(None)
    );
    let mut fresh = media_capture(&url, MediaKind::Page, None);
    fresh.handover_id = "refresh-video-page".into();
    fresh.browser_route = Some(Box::new(BrowserRoute {
        private_window: false,
        private_session: None,
        profile: None,
        observed_page: Some(url.as_str().into()),
        page_redirect_urls: None,
        redirect_urls: Vec::new(),
    }));
    assert_eq!(h.manager.add_capture(fresh).await?.id, Some(id));
    tokio::time::timeout(PATIENCE, result).await??;
    assert_eq!(h.manager.list_downloads().len(), 1);
    assert_eq!(h.manager.pending_media_choices(), [] as [MediaChoice; 0]);

    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, false)?;
    h.wait_status(id, DownloadStatus::Completed).await;
    assert_eq!(ytdlp_calls(&h)?.len(), 2, "the page was not read again");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recaptured_stream_refreshes_the_watched_row_whatever_its_address() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, true)?;
    let mut ui = h.manager.subscribe();
    let page = "https://videos.test/watch?v=1";
    let manifest = |page: &str, query: &str| {
        let mut url = server.url("hls/master.m3u8");
        url.set_query(Some(query));
        let mut capture = media_capture(url, MediaKind::Hls, None);
        capture.browser_route = Some(Box::new(BrowserRoute {
            private_window: false,
            private_session: None,
            profile: None,
            observed_page: Some(page.into()),
            page_redirect_urls: None,
            redirect_urls: Vec::new(),
        }));
        capture
    };
    // Sites sign streams under names no list knows, and serve them from any of their hosts.
    h.manager
        .add_capture(manifest(page, "video=1&h=old&e=1"))
        .await?;
    let choice = choice_requested(&mut ui).await;
    let option = &choice.options[0];
    h.manager
        .choose_media(choice.id, select(&option.id))
        .await?;
    let row = h.manager.list_downloads().remove(0);
    let (saved, result) = tokio::sync::oneshot::channel();
    assert_eq!(
        h.manager
            .watch_link(row.id, saved, wirecatch_engine::CancellationToken::new())?
            .page()
            .unwrap()
            .as_str(),
        page
    );

    let fresh = manifest(
        "https://videos.test/watch?v=1&index=8",
        "video=1&validfrom=2&hash=fresh",
    );
    assert_eq!(h.manager.add_capture(fresh.clone()).await?.id, Some(row.id));
    tokio::time::timeout(PATIENCE, result).await??;
    let refreshed = h.row(row.id);
    assert_eq!(refreshed.url, fresh.url);
    assert_eq!(refreshed.media, row.media);
    assert_eq!(h.manager.list_downloads().len(), 1);
    Ok(())
}

/// The rows around a watched file, and a stream captured for it on the same page.
struct KindChange {
    before: wirecatch_protocol::DownloadId,
    watched: wirecatch_protocol::DownloadId,
    after: wirecatch_protocol::DownloadId,
    watched_url: String,
}

async fn capture_a_stream_for_a_watched_file(
    h: &Harness,
    server: &FileServer,
) -> TestResult<KindChange> {
    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, true)?;
    let route = || {
        Some(Box::new(BrowserRoute {
            private_window: false,
            private_session: None,
            profile: None,
            observed_page: Some("https://videos.test/watch".into()),
            page_redirect_urls: None,
            redirect_urls: Vec::new(),
        }))
    };
    let file = |name: &str| {
        let mut capture =
            wirecatch_test_support::downloads::capture(format!("https://files.example/{name}"));
        capture.browser_route = route();
        capture
    };
    let before = h
        .manager
        .add_capture(file("before.bin"))
        .await?
        .id
        .ok_or("not added")?;
    let watched = h
        .manager
        .add_capture(file("video.mp4"))
        .await?
        .id
        .ok_or("not added")?;
    let after = h
        .manager
        .add_capture(file("after.bin"))
        .await?
        .id
        .ok_or("not added")?;
    let watched_url = h.row(watched).url;

    let (saved, result) = tokio::sync::oneshot::channel();
    h.manager
        .watch_link(watched, saved, wirecatch_engine::CancellationToken::new())?;
    let mut stream = media_capture(server.url("hls/master.m3u8"), MediaKind::Hls, None);
    stream.browser_route = route();
    assert_eq!(h.manager.add_capture(stream).await?.id, None);
    // The question about the stream takes over from the watch.
    tokio::time::timeout(PATIENCE, result).await??;
    assert_eq!(h.row(watched).url, watched_url);
    Ok(KindChange {
        before,
        watched,
        after,
        watched_url,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_captured_for_a_watched_file_takes_its_place_once_chosen() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let rows = capture_a_stream_for_a_watched_file(&h, &server).await?;

    let choice = choice_requested(&mut ui).await;
    let option = choice.options[0].id.clone();
    let taken = h.manager.choose_media(choice.id, select(&option)).await?;

    let order: Vec<_> = h
        .manager
        .list_downloads()
        .iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(order, [rows.before, taken, rows.after]);
    assert_eq!(h.row(taken).media.unwrap().source, MediaKind::Hls);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dismissed_stream_leaves_the_watched_file_as_it_was() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let rows = capture_a_stream_for_a_watched_file(&h, &server).await?;

    let choice = choice_requested(&mut ui).await;
    h.manager.dismiss_media_choice(choice.id)?;

    let order: Vec<_> = h
        .manager
        .list_downloads()
        .iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(order, [rows.before, rows.watched, rows.after]);
    assert_eq!(h.row(rows.watched).url, rows.watched_url);
    Ok(())
}

/// A stream download, watched for a fresh link.
async fn watch_a_stream(
    h: &Harness,
    server: &FileServer,
) -> TestResult<(
    wirecatch_protocol::DownloadId,
    tokio::sync::oneshot::Receiver<()>,
)> {
    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, true)?;
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(
            server.url("hls/master.m3u8"),
            MediaKind::Hls,
            None,
        ))
        .await?;
    let choice = choice_requested(&mut ui).await;
    let option = choice.options[0].id.clone();
    let stream = h.manager.choose_media(choice.id, select(&option)).await?;
    let (saved, result) = tokio::sync::oneshot::channel();
    h.manager
        .watch_link(stream, saved, wirecatch_engine::CancellationToken::new())?;
    Ok((stream, result))
}

/// A file captured from the stream's page, as the browser hands it over.
fn file_from_the_page(url: &str) -> NewDownload {
    let mut file = wirecatch_test_support::downloads::capture(url);
    file.page_url = Some("https://intranet.test/watch".into());
    file.browser_route = Some(Box::new(BrowserRoute {
        private_window: false,
        private_session: None,
        profile: None,
        observed_page: Some("https://intranet.test/watch".into()),
        page_redirect_urls: None,
        redirect_urls: Vec::new(),
    }));
    file
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queued_file_takes_the_place_of_a_watched_stream_after_reopening() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    server.put("video.mp4", test_data(KIB_USIZE));
    let mut h = Harness::new().await?;
    let (stream, result) = watch_a_stream(&h, &server).await?;
    h.manager.pause(stream)?;
    let mut later = wirecatch_test_support::downloads::capture("https://files.example/later.bin");
    later.browser_route = None;
    let later = h.manager.add_capture(later).await?.id.ok_or("not added")?;

    h.manager.pause(later)?;
    let file = file_from_the_page(server.url("video.mp4").as_str());
    let added = h.manager.add_capture(file).await?.id.ok_or("not added")?;
    tokio::time::timeout(PATIENCE, result).await??;
    assert_eq!(h.row(stream).status, DownloadStatus::Paused);

    h.shutdown().await;
    h.reopen().await?;
    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, false)?;
    h.wait_status(added, DownloadStatus::Completed).await;

    let order: Vec<_> = h
        .manager
        .list_downloads()
        .iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(order, [added, later]);
    assert_ne!(added, stream);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_confirmed_file_takes_the_place_of_a_watched_stream() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    server.put("video.mp4", test_data(KIB_USIZE));
    let h = Harness::new().await?;
    let (stream, result) = watch_a_stream(&h, &server).await?;
    tune(&h.manager, |s| s.extension.ask_before_download = true)?;

    h.manager.pause(stream)?;
    let file = file_from_the_page(server.url("video.mp4").as_str());
    assert_eq!(h.manager.add_capture(file).await?.id, None);
    // The question about the file takes over from the watch.
    tokio::time::timeout(PATIENCE, result).await??;
    assert_eq!(h.manager.list_downloads()[0].id, stream);
    let [asked] = h
        .manager
        .pending_confirmations()
        .try_into()
        .map_err(|_| "not one question")?;
    let added = h
        .manager
        .confirm_capture(asked.id, CaptureConfirmation::default())
        .await?;
    assert_eq!(h.row(stream).status, DownloadStatus::Paused);
    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, false)?;
    h.wait_status(added, DownloadStatus::Completed).await;

    let order: Vec<_> = h
        .manager
        .list_downloads()
        .iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(order, [added]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_file_leaves_the_watched_stream_and_its_watch() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let refusing = TestServer::start(
        test_data(KIB_USIZE),
        Config {
            refuse_paths: vec![("/video.mp4".into(), 410)],
            ..Config::default()
        },
    )
    .await;
    let h = Harness::new().await?;
    let (stream, mut result) = watch_a_stream(&h, &server).await?;
    h.manager.pause(stream)?;
    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, false)?;

    let file = file_from_the_page(refusing.url("video.mp4").as_str());
    assert!(h.manager.add_capture(file).await.is_err());

    let order: Vec<_> = h
        .manager
        .list_downloads()
        .iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(order, [stream]);
    assert!(matches!(
        result.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queued_or_confirmed_file_refused_at_start_leaves_the_watched_stream() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let refusing = TestServer::start(
        test_data(KIB_USIZE),
        Config {
            refuse_paths: vec![("/video.mp4".into(), 410)],
            ..Config::default()
        },
    )
    .await;
    for ask in [false, true] {
        let h = Harness::new().await?;
        let (stream, result) = watch_a_stream(&h, &server).await?;
        h.manager.pause(stream)?;
        tune(&h.manager, |s| s.extension.ask_before_download = ask)?;

        let file = file_from_the_page(refusing.url("video.mp4").as_str());
        let reply = h.manager.add_capture(file).await?;
        tokio::time::timeout(PATIENCE, result).await??;
        let added = if let Some(id) = reply.id {
            id
        } else {
            let [asked] = h
                .manager
                .pending_confirmations()
                .try_into()
                .map_err(|_| "not one question")?;
            h.manager
                .confirm_capture(asked.id, CaptureConfirmation::default())
                .await?
        };

        h.manager.set_queue_paused(DEFAULT_QUEUE_ID, false)?;
        h.wait_status(added, DownloadStatus::Failed).await;
        assert_eq!(h.row(stream).status, DownloadStatus::Paused);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_the_replacement_files_name_question_keeps_the_watched_stream() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    server.put("video.mp4", test_data(KIB_USIZE));
    let h = Harness::new().await?;
    tune(&h.manager, |settings| {
        settings.when_file_exists = WhenFileExists::Ask;
    })?;

    let url = server.url("video.mp4");
    let existing = h.add(url.as_str()).await?;
    h.wait_status(existing.id, DownloadStatus::Completed).await;
    let (stream, result) = watch_a_stream(&h, &server).await?;
    h.manager.pause(stream)?;
    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, false)?;

    let mut ui = h.manager.subscribe();
    let reply = h
        .manager
        .add_capture(file_from_the_page(url.as_str()))
        .await?;
    tokio::time::timeout(PATIENCE, result).await??;
    let question = next_event(
        &mut ui,
        "the replacement's name is taken",
        |event| match event {
            UiEvent::FileExistsRequested(question) => Some(question.clone()),
            _ => None,
        },
    )
    .await;
    assert_eq!(reply.id, Some(question.download));
    h.manager.answer_file_exists(
        question.id,
        FileExistsAnswer {
            choice: FileExistsChoice::Cancel,
            remember: false,
        },
    )?;
    assert_eq!(h.row(stream).status, DownloadStatus::Paused);
    assert_eq!(h.row(question.download).status, DownloadStatus::Cancelled);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_in_flight_file_capture_cannot_answer_a_new_watch_on_the_same_stream() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let waiting = TestServer::start(test_data(KIB_USIZE), Config::default()).await;
    waiting.hold();
    let h = Harness::new().await?;
    let (stream, first) = watch_a_stream(&h, &server).await?;
    h.manager.pause(stream)?;
    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, false)?;

    let file = file_from_the_page(waiting.url("video.mp4").as_str());
    let manager = h.manager.clone();
    let capturing = tokio::spawn(async move { manager.add_capture(file).await });
    waiting.wait_for_request("/video.mp4", PATIENCE).await;

    let (saved, mut second) = tokio::sync::oneshot::channel();
    h.manager
        .watch_link(stream, saved, wirecatch_engine::CancellationToken::new())?;
    assert!(first.await.is_err());
    waiting.release();
    let added = tokio::time::timeout(PATIENCE, capturing).await???.id;
    assert!(added.is_some());
    assert_eq!(h.row(stream).status, DownloadStatus::Paused);
    assert!(matches!(
        second.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_watched_file_given_a_link_meanwhile_stays_when_the_stream_is_chosen() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let rows = capture_a_stream_for_a_watched_file(&h, &server).await?;
    h.manager.refresh_link(
        rows.watched,
        "https://files.example/video-copy.mp4",
        LinkFrom::Person,
    )?;

    let choice = choice_requested(&mut ui).await;
    let option = choice.options[0].id.clone();
    let taken = h.manager.choose_media(choice.id, select(&option)).await?;

    let order: Vec<_> = h
        .manager
        .list_downloads()
        .iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(order, [rows.before, rows.watched, rows.after, taken]);
    Ok(())
}

const QUICK: [Duration; 3] = [
    Duration::from_millis(50),
    Duration::from_millis(50),
    Duration::from_millis(50),
];

/// A video server sometimes refuses a good address for a while: the page is
/// read again for fresh addresses and the download goes on by itself, without
/// the row ever saying it failed and without downloading the finished audio
/// again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_format_address_is_read_again_and_the_download_goes_on() -> TestResult {
    let server = FileServer::start().await;
    let h = harness_refreshing(publish(&server, &Releases::fake()?, "r")?, QUICK.to_vec()).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let (video, audio) = (mp4_data(300 * KIB_USIZE), mp4_data(20 * KIB_USIZE));
    tell_tool(&h, "info.json", &page_info(&server, &video, &audio))?;
    server.fail("fmt/video.mp4", 1, 403);
    let mut ui = h.manager.subscribe();

    let id = start_page_video(&h, &server, 20).await?;
    let done = h.wait_status(id, DownloadStatus::Completed).await;

    assert!(Path::new(&done.path).is_file());
    // Read for the choice, which the start takes, and once more after the refusal.
    assert_eq!(ytdlp_calls(&h)?.len(), 2);
    let statuses: Vec<u16> = server
        .seen_at("fmt/video.mp4")
        .iter()
        .map(|s| s.status)
        .collect();
    assert_eq!(statuses.first(), Some(&403));
    assert!(statuses[1..].iter().all(|s| *s == 206), "{statuses:?}");
    // The audio finished in the first attempt and was kept.
    assert_eq!(server.requests("fmt/audio.m4a"), 1);
    for (status, error) in statuses_seen(&mut ui, id) {
        assert_ne!(status, DownloadStatus::Failed, "{error:?}");
        assert_eq!(error, None);
    }
    Ok(())
}

/// When every try with fresh addresses is refused too, the row fails with a
/// message that says what happened, without blaming an expired address.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_format_address_refused_every_time_ends_with_a_plain_error() -> TestResult {
    let server = FileServer::start().await;
    let h = harness_refreshing(publish(&server, &Releases::fake()?, "r")?, QUICK.to_vec()).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let (video, audio) = (mp4_data(300 * KIB_USIZE), mp4_data(20 * KIB_USIZE));
    tell_tool(&h, "info.json", &page_info(&server, &video, &audio))?;
    server.fail("fmt/video.mp4", 1000, 403);

    let id = start_page_video(&h, &server, 21).await?;
    let failed = h.wait_status(id, DownloadStatus::Failed).await;

    // The choice, which the first attempt takes, and three more, each with a fresh read.
    assert_eq!(ytdlp_calls(&h)?.len(), 1 + QUICK.len());
    assert_eq!(server.requests("fmt/video.mp4"), 1 + QUICK.len());
    assert_eq!(server.requests("fmt/audio.m4a"), 1);
    let error = failed.error.unwrap();
    assert_eq!(error.fix, Some(FixAction::Retry));
    assert!(error.message.contains("answered 403"), "{}", error.message);
    assert!(
        error.message.contains("fresh addresses from the page"),
        "{}",
        error.message
    );
    assert!(!error.message.contains("expire"), "{}", error.message);
    assert!(!error.message.contains('\u{2014}'), "{}", error.message);
    assert!(error.message.ends_with('.'), "{}", error.message);
    Ok(())
}

/// A format address that answers with a sign-in page has stopped working as surely as one that answers 403: the page is read again, and the page is never saved as the video.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_web_page_in_place_of_a_single_format_is_not_a_finished_video() -> TestResult {
    let server = FileServer::start().await;
    let h = harness_refreshing(publish(&server, &Releases::fake()?, "r")?, QUICK.to_vec()).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let (video, audio) = (mp4_data(KIB_USIZE), mp4_data(KIB_USIZE));
    tell_tool(&h, "info.json", &page_info(&server, &video, &audio))?;
    server.put(
        "fmt/small.mp4",
        b"<!doctype html><html><body>Sign in.</body></html>".to_vec(),
    );
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(server.url("watch/30"), MediaKind::Page, None))
        .await?;
    let choice = choice_requested(&mut ui).await;
    h.manager.choose_media(choice.id, select("18")).await?;
    let id = h.manager.list_downloads()[0].id;

    let failed = h.wait_status(id, DownloadStatus::Failed).await;

    // The choice, which the first attempt takes, and three more, each with a fresh read.
    assert_eq!(ytdlp_calls(&h)?.len(), 1 + QUICK.len());
    assert!(!Path::new(&failed.path).exists(), "{}", failed.path);
    assert_eq!(failed.error.unwrap().fix, Some(FixAction::Retry));
    Ok(())
}

/// Pausing while the download waits to read the page again stops the wait at
/// once; resuming later goes on with the finished parts kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pausing_while_waiting_to_read_the_page_again_stops_it() -> TestResult {
    let server = FileServer::start().await;
    let long = vec![Duration::from_secs(120)];
    let h = harness_refreshing(publish(&server, &Releases::fake()?, "r")?, long).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let (video, audio) = (mp4_data(300 * KIB_USIZE), mp4_data(20 * KIB_USIZE));
    tell_tool(&h, "info.json", &page_info(&server, &video, &audio))?;
    server.fail("fmt/video.mp4", 1000, 403);

    let id = start_page_video(&h, &server, 22).await?;
    wait_until("the refusal", || {
        (server.requests("fmt/video.mp4") > 0).then_some(())
    })
    .await;
    // Waiting: the row says it is connecting, not that it failed.
    let waiting = wait_until("the wait for the refused address", || {
        let row = h.manager.list_downloads().remove(0);
        row.waiting.is_some().then_some(row)
    })
    .await;
    assert_eq!(waiting.status, DownloadStatus::Connecting);
    assert_eq!(waiting.error, None);
    assert_eq!(ytdlp_calls(&h)?.len(), 1);
    // It also says when the next try is: two minutes after the refusal, by the
    // manager's clock (a manual one here, so exactly two minutes from now).
    let now = wirecatch_core::Clock::unix_millis(h.clock.as_ref());
    match waiting.waiting {
        Some(WaitReason::ServerRefused { retry_at }) => {
            assert_eq!(retry_at, now.saturating_add(Duration::from_mins(2)));
        }
        other => panic!("expected the refusal as the wait reason, got {other:?}"),
    }

    h.manager.pause(id).unwrap();
    // Far sooner than the two minutes it was waiting for.
    h.wait_status(id, DownloadStatus::Paused).await;
    assert_eq!(h.manager.list_downloads().remove(0).waiting, None);
    tokio::time::sleep(QUIET).await;
    assert_eq!(
        ytdlp_calls(&h)?.len(),
        1,
        "the page was read again after the pause"
    );

    // Once the server takes the address again, resuming finishes the video
    // without fetching the finished audio again.
    server.fail("fmt/video.mp4", 0, 403);
    h.manager.resume(id).unwrap();
    h.wait_status(id, DownloadStatus::Completed).await;
    assert_eq!(server.requests("fmt/audio.m4a"), 1);
    Ok(())
}

/// Each reading of a page is a request to the site, and many in a short time get the app refused as a bot: the reading made for the choice serves the start, and a pause and resume soon after read nothing again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_video_paused_and_resumed_reads_the_page_once() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let (video, audio) = (mp4_data(300 * KIB_USIZE), mp4_data(20 * KIB_USIZE));
    tell_tool(&h, "info.json", &page_info(&server, &video, &audio))?;
    server.hold_after("fmt/video.mp4", 100 * KIB);

    let id = start_page_video(&h, &server, 24).await?;
    h.wait_for(id, "part of the video", |r| r.done >= 100 * KIB)
        .await;
    h.manager.pause(id)?;
    h.wait_status(id, DownloadStatus::Paused).await;
    server.release("fmt/video.mp4");
    h.manager.resume(id)?;
    h.wait_status(id, DownloadStatus::Completed).await;

    assert_eq!(ytdlp_calls(&h)?.len(), 1, "the page was read again");
    Ok(())
}

/// yt-dlp's `http_chunk_size` for a format: no request for that format asks
/// for more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_formats_chunk_size_limits_every_request_for_it() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let (video, audio) = (mp4_data(300 * KIB_USIZE), mp4_data(20 * KIB_USIZE));
    let mut info: serde_json::Value =
        serde_json::from_str(&page_info(&server, &video, &audio)).unwrap();
    let chunk = 64 * KIB;
    for format in info["formats"].as_array_mut().unwrap() {
        format["downloader_options"] = serde_json::json!({"http_chunk_size": chunk});
    }
    tell_tool(&h, "info.json", &info.to_string())?;

    let id = start_page_video(&h, &server, 23).await?;
    h.wait_status(id, DownloadStatus::Completed).await;

    let requests = server.seen_at("fmt/video.mp4");
    assert!(requests.len() >= 5, "{} requests", requests.len());
    for seen in requests {
        let (start, end) = seen.range().expect("a request without a range");
        let end = end.expect("a request for a range with no end");
        assert!(end - start <= chunk, "asked for {} bytes", end - start);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn page_media_is_read_again_after_a_restart_and_continues() -> TestResult {
    let server = FileServer::start().await;
    let mut h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let (video, audio) = (mp4_data(600 * KIB_USIZE), mp4_data(20 * KIB_USIZE));
    tell_tool(&h, "info.json", &page_info(&server, &video, &audio))?;
    server.hold_after("fmt/video.mp4", 150 * KIB);
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(server.url("watch/2"), MediaKind::Page, None))
        .await
        .unwrap();
    let choice = choice_requested(&mut ui).await;
    h.manager
        .choose_media(choice.id, select("137+140"))
        .await
        .unwrap();
    let id = h.manager.list_downloads()[0].id;
    let running = h
        .wait_for(id, "part of the video", |r| r.done >= 150 * KIB)
        .await;
    h.shutdown().await;
    let part = wirecatch_media::work_dir(Path::new(&running.path)).join("video.mp4");
    let (_, state) = wirecatch_engine::naming::part_paths(&part);
    let size = u64::try_from(video.len())?;
    let kept = wirecatch_test_support::resume::kept_ranges(&state, size)?;
    assert!(!kept.is_empty(), "the video checkpoint saved no bytes");
    let requests_before = server.requests("fmt/video.mp4");
    let reads_before = ytdlp_calls(&h)?.len();

    // The new probe gets headers but no bytes before the first refill is requested.
    server.hold_after("fmt/video.mp4", 0);
    h.reopen().await?;
    wait_until("the probe and a refill after reopening", || {
        (server.requests("fmt/video.mp4") >= requests_before + 2).then_some(())
    })
    .await;
    server.release("fmt/video.mp4");
    let done = h.wait_status(id, DownloadStatus::Completed).await;
    assert!(Path::new(&done.path).is_file());
    let reads = ytdlp_calls(&h)?;
    assert!(reads_before >= 1);
    assert!(
        reads[reads_before..]
            .iter()
            .any(|call| { args(call).is_ok_and(|args| args.iter().any(|arg| arg == "-J")) }),
        "the page was not read again after reopening"
    );
    let requests = server.seen_at("fmt/video.mp4");
    let (probe, fills) = requests[requests_before..].split_first().unwrap();
    assert_eq!(probe.range(), Some((0, None)));
    let again = wirecatch_test_support::resume::asked_again(fills, &kept, size);
    assert!(again.is_empty(), "asked again for {again:?} of {kept:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_waits_for_the_add_on_and_continues_once_it_is_installed() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    tell_tool(&h, "info.json", &page_info(&server, b"v", b"a"))?;
    let mut ui = h.manager.subscribe();
    let page = server.url("watch/3").to_string();
    let reply = h
        .manager
        .add_capture(media_capture(&page, MediaKind::Page, None))
        .await
        .unwrap();
    assert_eq!(reply.action, AddAction::AwaitingConfirmation);
    let (addon, url, id) = next_event(&mut ui, "AddonRequired", |e| match e {
        UiEvent::AddonRequired { addon, url, id } => Some((addon.clone(), url.clone(), *id)),
        _ => None,
    })
    .await;
    // The id is the waiting page's, so the prompt can drop exactly that page.
    assert_eq!(h.manager.pending_addon_requests()[0].id, id);

    assert_eq!((addon.id, url.as_str()), (AddonId::Media, page.as_str()));
    assert!(addon.size.is_some_and(|s| s > 0));
    assert_eq!(
        h.manager.pending_media_choices(),
        [] as [wirecatch_protocol::app::MediaChoice; 0]
    );

    h.manager.install_addon(AddonId::Media).await.unwrap();
    let choice = choice_requested(&mut ui).await;
    assert_eq!(
        choice.page_url.as_deref(),
        Some("https://videos.test/watch")
    );
    assert_eq!(h.manager.pending_media_choices(), vec![choice]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_same_page_in_two_profiles_uses_each_formats_own_cookies() -> TestResult {
    use wirecatch_protocol::extension::BrowserRoute;

    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let mut ui = h.manager.subscribe();
    let payload = mp4_data(300 * KIB_USIZE);
    let mut selections = Vec::new();
    for profile in ["first", "second"] {
        let path = format!("fmt/{profile}.mp4");
        server.put(&path, payload.clone());
        let info = serde_json::json!({
            "id": "same-video", "extractor_key": "Fixture", "title": "Signed in only",
            "formats": [{"format_id": "0", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a", "height": 360,
                "protocol": "http", "url": server.url(&path).as_str(),
                "downloader_options": {"http_chunk_size": 64 * KIB},
                "cookies": format!("sid={profile}; Domain=127.0.0.1; Path=/fmt")}],
        });
        tell_tool(&h, "info.json", &info.to_string())?;
        let mut capture = media_capture(server.url("watch/91"), MediaKind::Page, None);
        capture.handover_id = profile.into();
        capture.browser_route = Some(Box::new(BrowserRoute {
            private_window: false,
            private_session: None,
            profile: Some(profile.into()),
            observed_page: None,
            page_redirect_urls: None,
            redirect_urls: Vec::new(),
        }));
        h.manager.add_capture(capture).await?;
        selections.push((profile, path, choice_requested(&mut ui).await.id));
    }

    for (profile, path, question) in selections {
        let mut selection = select("0");
        selection.file_name = Some(format!("{profile}.mp4"));
        let id = h.manager.choose_media(question, selection).await?;
        let done = h
            .wait_for(id, "media transfer result", |row| {
                matches!(
                    row.status,
                    DownloadStatus::Completed | DownloadStatus::Failed
                )
            })
            .await;
        assert_eq!(done.status, DownloadStatus::Completed, "{:?}", done.error);
        assert_eq!(std::fs::read(&done.path)?, payload);
        let seen = server.seen_at(&path);
        assert!(seen.len() > 1, "expected parallel ranges for {profile}");
        let expected = format!("sid={profile}");
        assert!(
            seen.iter()
                .all(|request| request.header("cookie") == Some(expected.as_str()))
        );
    }
    let calls = ytdlp_calls(&h)?;
    assert_eq!(calls.len(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_direct_format_that_rotates_a_cookie_hands_the_selection_to_yt_dlp() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    server.put("rotating.mp4", mp4_data(KIB_USIZE));
    server.set_cookie("rotating.mp4", "sid=next; Path=/");
    server.fail("rotating.mp4", 1, 503);
    let info = serde_json::json!({
        "title": "Rotating cookie",
        "formats": [{"format_id": "0", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a", "height": 360,
            "protocol": "http", "url": server.url("rotating.mp4").as_str(),
            "cookies": "sid=initial; Domain=127.0.0.1; Path=/"}],
    });
    tell_tool(&h, "info.json", &info.to_string())?;
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(
            server.url("watch/rotate"),
            MediaKind::Page,
            None,
        ))
        .await?;
    let id = h
        .manager
        .choose_media(choice_requested(&mut ui).await.id, select("0"))
        .await?;
    let done = h
        .wait_for(id, "media transfer result", |row| {
            matches!(
                row.status,
                DownloadStatus::Completed | DownloadStatus::Failed
            )
        })
        .await;
    assert_eq!(done.status, DownloadStatus::Completed, "{:?}", done.error);
    let requests = server.seen_at("rotating.mp4");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].status, 503);
    assert_eq!(
        std::fs::read_to_string(done.path)?,
        r#"downloaded by fake yt-dlp: b*[format_id="0"]"#
    );
    assert_eq!(ytdlp_calls(&h)?.len(), 2);
    Ok(())
}

/// Runs a selection whose audio needs yt-dlp and whose direct video has scoped cookies.
async fn left_to_yt_dlp(vcodec: &str, page: &str) -> TestResult<Vec<String>> {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let info = serde_json::json!({
        "title": "Dash only",
        "formats": [
            {"format_id": "dash-v", "ext": "mp4", "vcodec": vcodec, "acodec": "none", "height": 720,
             "protocol": "http", "url": server.url("video.mp4").as_str(),
             "cookies": "sid=video; Domain=127.0.0.1; Path=/"},
            {"format_id": "dash-a", "ext": "m4a", "vcodec": "none", "acodec": "mp4a",
             "protocol": "http_dash_segments", "url": server.url("x.mpd").as_str()},
        ]
    });
    tell_tool(&h, "info.json", &info.to_string())?;
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(server.url(page), MediaKind::Page, None))
        .await?;
    let choice = choice_requested(&mut ui).await;
    assert_eq!(choice.options[0].id, "dash-v+dash-a");
    h.manager
        .choose_media(choice.id, select("dash-v+dash-a"))
        .await?;
    let id = h.manager.list_downloads()[0].id;
    let done = h.wait_status(id, DownloadStatus::Completed).await;
    assert_eq!(
        std::fs::read_to_string(&done.path)?,
        r#"downloaded by fake yt-dlp: b*[format_id="dash-v"]+b*[format_id="dash-a"]"#
    );
    assert_eq!(server.requests("video.mp4"), 0);
    let download_call = ytdlp_calls(&h)?
        .pop()
        .ok_or("yt-dlp was not run to download")?;
    let cwd = Path::new(
        download_call["cwd"]
            .as_str()
            .ok_or("yt-dlp has no working directory")?,
    );
    assert!(
        cwd.starts_with(h.root.path().join("data")),
        "{}",
        cwd.display()
    );
    args(&download_call)
}

/// A speed limit reaches yt-dlp's own download: the tighter of the app's and the queue's when it starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn yt_dlps_own_download_takes_the_tightest_speed_limit() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tune(&h.manager, |s| s.global_speed_limit = Some(9 * KIB))?;
    let info = serde_json::json!({
        "title": "Dash only",
        "formats": [{"format_id": "dash", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a", "height": 720,
            "protocol": "http_dash_segments", "url": server.url("x.mpd").as_str()}],
    });
    tell_tool(&h, "info.json", &info.to_string())?;
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(server.url("watch/96"), MediaKind::Page, None))
        .await?;
    let choice = choice_requested(&mut ui).await;
    let id = h.manager.choose_media(choice.id, select("dash")).await?;
    h.wait_status(id, DownloadStatus::Completed).await;
    let call = ytdlp_calls(&h)?.pop().ok_or("yt-dlp was not run")?;
    let argv = args(&call)?;
    let limit = (9 * KIB).to_string();
    assert!(
        argv.windows(2)
            .any(|w| w[0] == "--limit-rate" && w[1] == limit),
        "{argv:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn formats_wirecatch_cannot_fetch_are_left_to_yt_dlp() -> TestResult {
    let argv = left_to_yt_dlp("avc1", "watch/4").await?;
    let selection = r#"b*[format_id="dash-v"]+b*[format_id="dash-a"]"#;
    assert!(argv.windows(2).any(|w| w == ["-f", selection]), "{argv:?}");
    assert!(argv.contains(&"--progress-template".to_string()));
    assert!(
        argv.windows(2)
            .any(|w| w == ["--merge-output-format", "mp4/mkv"]),
        "{argv:?}"
    );
    Ok(())
}

/// yt-dlp would put AV1 with AAC into MP4; the offer said MKV, as the shared container policy picks (D24, D31).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn yt_dlp_joins_formats_into_the_container_the_offer_named() -> TestResult {
    let argv = left_to_yt_dlp("av01.0.08M.08", "watch/14").await?;
    assert!(
        argv.windows(2)
            .any(|w| w == ["--merge-output-format", "mkv"]),
        "{argv:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_yt_dlp_cannot_read_explains_why_in_the_list() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tell_tool(&h, "fail.txt", "[site] 42: Video unavailable.")?;
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(
            server.url("watch/5"),
            MediaKind::Page,
            Some("Gone"),
        ))
        .await
        .unwrap();
    // The reading the UI was told about ends, so its note can go.
    let reading = next_event(&mut ui, "MediaAnalysing", |e| match e {
        UiEvent::MediaAnalysing { id, .. } => Some(*id),
        _ => None,
    })
    .await;
    next_event(&mut ui, "the reading closed", |e| match e {
        UiEvent::ConfirmationClosed { id } if *id == reading => Some(()),
        _ => None,
    })
    .await;
    // Already there: a window watching the question shows why as soon as the question closes.
    let row = h.manager.list_downloads().pop().unwrap();
    assert_eq!(row.status, DownloadStatus::Failed);
    let error = row.error.unwrap();
    assert!(
        error.message.contains("no longer available") && !error.message.contains("[site]"),
        "{}",
        error.message
    );
    assert!(!error.message.contains("ERROR"));
    assert_eq!(error.fix, Some(FixAction::Retry));
    Ok(())
}

/// A page description longer than Wirecatch reads is refused as such, without the advice to try again, which would only repeat it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_described_at_a_length_past_the_limit_is_refused_as_such() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let limit = usize::try_from(wirecatch_streams::process::MAX_STDOUT)?;
    let description = format!(r#"{{"title": "{}"}}"#, "a".repeat(limit));
    tell_tool(&h, "info.json", &description)?;
    h.manager
        .add_capture(media_capture(server.url("watch/15"), MediaKind::Page, None))
        .await?;
    let row = wait_until("the failed row", || h.manager.list_downloads().pop()).await;
    let row = h.wait_status(row.id, DownloadStatus::Failed).await;
    let error = row.error.ok_or("the failed row has no error")?;
    assert!(error.message.contains("at a length"), "{}", error.message);
    assert_eq!(error.fix, None);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_withdrawn_media_capture_closes_its_question() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let capture = media_capture(server.url("hls/master.m3u8"), MediaKind::Hls, None);
    h.manager.add_capture(capture.clone()).await.unwrap();
    let choice = choice_requested(&mut ui).await;
    h.manager.withdraw_capture(&capture.handover_id).unwrap();
    let closed = next_event(&mut ui, "closed", |e| match e {
        UiEvent::ConfirmationClosed { id } => Some(*id),
        _ => None,
    })
    .await;
    assert_eq!(closed, choice.id);
    assert_eq!(
        h.manager.pending_media_choices(),
        [] as [wirecatch_protocol::app::MediaChoice; 0]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_media_file_downloads_like_any_file() -> TestResult {
    let server = FileServer::start().await;
    server.put("clips/talk.mp4", test_data(10 * KIB_USIZE));
    let h = Harness::new().await?;
    let mut capture = media_capture(server.url("clips/talk.mp4"), MediaKind::Direct, None);
    capture.mime = Some("video/mp4".into());
    let added = h.manager.add_capture(capture).await.unwrap();
    let id = added.id.unwrap();
    let done = h.wait_status(id, DownloadStatus::Completed).await;
    assert_eq!(done.category, Category::Video);
    assert_eq!(done.media.unwrap().source, MediaKind::Direct);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_file_the_browser_calls_audio_stays_audio() -> TestResult {
    let server = FileServer::start().await;
    server.put("clips/talk.webm", test_data(10 * KIB_USIZE));
    let h = Harness::new().await?;
    let mut capture = media_capture(server.url("clips/talk.webm"), MediaKind::Direct, None);
    capture.mime = Some("audio/webm".into());
    let added = h.manager.add_capture(capture).await?;
    let done = h
        .wait_status(added.id.ok_or("no id")?, DownloadStatus::Completed)
        .await;
    assert_eq!(done.category, Category::Audio);
    Ok(())
}

/// A real ffmpeg joins real video and audio.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_ffmpeg_joins_real_video_and_audio() -> TestResult {
    let Some(ffmpeg) = real_ffmpeg() else {
        return Ok(());
    };
    let scratch = tempfile::tempdir().unwrap();
    let make = |args: &[&str], out: &str| {
        let path = scratch.path().join(out);
        let status = std::process::Command::new(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(args)
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success(), "could not make {out}");
        std::fs::read(path).unwrap()
    };
    let video = make(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=1:size=64x64:rate=10",
            "-c:v",
            "mpeg4",
            "-an",
        ],
        "v.mp4",
    );
    let audio = make(
        &["-f", "lavfi", "-i", "sine=duration=1", "-c:a", "aac", "-vn"],
        "a.m4a",
    );
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    use_real_ffmpeg(&h, &ffmpeg)?;
    tell_tool(&h, "info.json", &page_info(&server, &video, &audio))?;
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(server.url("watch/6"), MediaKind::Page, None))
        .await
        .unwrap();
    let choice = choice_requested(&mut ui).await;
    h.manager
        .choose_media(choice.id, select("137+140"))
        .await
        .unwrap();
    let id = h.manager.list_downloads()[0].id;
    let done = h.wait_status(id, DownloadStatus::Completed).await;
    let probe = std::process::Command::new(&ffmpeg)
        .args(["-hide_banner", "-i"])
        .arg(&done.path)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&probe.stderr);
    assert!(text.contains("Video: mpeg4"), "{text}");
    assert!(text.contains("Audio: aac"), "{text}");
    Ok(())
}

/// A site names the extension of what it serves; a program extension must
/// never reach the disk (yt-dlp's CVE-2024-38519).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_cannot_save_a_program() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    // Both pages are called Invoice; the second keeps both rather than asking (D96).
    tune(&h.manager, |s| {
        s.when_file_exists = WhenFileExists::KeepBoth;
    })?;
    server.put("fmt/payload.exe", b"MZ\x90\0 not a video".to_vec());
    let info = serde_json::json!({
        "title": "Invoice",
        "formats": [
            {"format_id": "1", "ext": "exe", "vcodec": "avc1", "acodec": "mp4a", "height": 720,
             "protocol": "https", "url": server.url("fmt/payload.exe").as_str()},
            {"format_id": "2", "ext": "bat", "vcodec": "avc1", "acodec": "mp4a", "height": 360,
             "protocol": "http_dash_segments", "url": server.url("x.mpd").as_str()},
        ]
    });
    tell_tool(&h, "info.json", &info.to_string())?;
    // When yt-dlp downloads by itself, it names the file after the site too.
    tell_tool(&h, "download-ext", "exe")?;
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(server.url("watch/7"), MediaKind::Page, None))
        .await
        .unwrap();
    let choice = choice_requested(&mut ui).await;
    for option in &choice.options {
        assert!(
            !option.label.to_lowercase().contains("exe"),
            "{}",
            option.label
        );
        assert!(
            !option.label.to_lowercase().contains("bat"),
            "{}",
            option.label
        );
    }
    for (n, option) in ["1", "2"].into_iter().enumerate() {
        if n == 1 {
            h.manager
                .add_capture(media_capture(server.url("watch/8"), MediaKind::Page, None))
                .await
                .unwrap();
        }
        let choice = if n == 0 {
            choice.clone()
        } else {
            choice_requested(&mut ui).await
        };
        h.manager
            .choose_media(choice.id, select(option))
            .await
            .unwrap();
        let id = wait_until("the new row", || {
            h.manager
                .list_downloads()
                .into_iter()
                .find(|r| r.url.ends_with(&format!("watch/{}", 7 + n)))
        })
        .await
        .id;
        let done = h.wait_status(id, DownloadStatus::Completed).await;
        let saved = Path::new(&done.path);
        assert_eq!(
            saved.extension().and_then(|e| e.to_str()),
            Some("mp4"),
            "{}",
            done.path
        );
        let folder = saved.parent().unwrap();
        let programs: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| matches!(extension(n), Some("exe" | "bat")))
            .collect();
        assert!(programs.is_empty(), "{programs:?}");
    }
    Ok(())
}

/// A page on the internet whose format points into the local network is
/// refused, and the local server is never contacted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_on_the_internet_cannot_send_wirecatch_into_the_local_network() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tell_tool(&h, "info.json", &page_info(&server, b"video", b"audio"))?;
    let mut ui = h.manager.subscribe();
    // The fake yt-dlp never fetches the page; its address only says where the
    // page is: on the internet.
    h.manager
        .add_capture(from_website(media_capture(
            "http://93.184.215.14/watch?v=1",
            MediaKind::Page,
            None,
        )))
        .await
        .unwrap();
    let choice = choice_requested(&mut ui).await;
    h.manager
        .choose_media(choice.id, select("137+140"))
        .await
        .unwrap();
    let id = h.manager.list_downloads()[0].id;
    let failed = h.wait_status(id, DownloadStatus::Failed).await;
    let error = failed.error.unwrap();
    assert!(
        error.message.contains("your own network"),
        "{}",
        error.message
    );
    assert_eq!(server.requests("fmt/video.mp4"), 0);
    assert_eq!(server.requests("fmt/audio.m4a"), 0);
    Ok(())
}

/// Cookies on a format send it to yt-dlp, whose requests the engine's block cannot reach, but never let a website's page name a local address.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_format_with_cookies_on_a_websites_page_cannot_name_the_local_network() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let info = serde_json::json!({
        "title": "Signed in only",
        "formats": [{"format_id": "0", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a", "height": 360,
            "protocol": "https", "url": server.url("fmt/gated.mp4").as_str(),
            "cookies": "sid=abc123; Domain=127.0.0.1; Path=/"}],
    });
    tell_tool(&h, "info.json", &info.to_string())?;
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(from_website(media_capture(
            "http://93.184.215.14/watch?v=1",
            MediaKind::Page,
            None,
        )))
        .await?;
    let choice = choice_requested(&mut ui).await;
    h.manager.choose_media(choice.id, select("0")).await?;
    let id = h.manager.list_downloads()[0].id;

    let failed = h.wait_status(id, DownloadStatus::Failed).await;

    let message = failed.error.ok_or("no error")?.message;
    assert!(message.contains("your own network"), "{message}");
    // Read for the choice only, which the start takes; never run to download.
    assert_eq!(ytdlp_calls(&h)?.len(), 1);
    Ok(())
}

/// `url` with its host written as a name that resolves to this computer, as a
/// website's name can when its owner makes it answer with a local address.
fn by_name(mut url: wirecatch_engine::Url) -> TestResult<wirecatch_engine::Url> {
    url.set_host(Some("localhost"))?;
    Ok(url)
}

/// `capture` as a page on the internet sends it.
fn from_website(capture: NewDownload) -> NewDownload {
    let page = "https://videos.example.com/watch";
    NewDownload {
        referrer: Some(page.into()),
        page_url: Some(page.into()),
        frame_url: None,
        ..capture
    }
}

/// A website's stream or page whose name resolves to the local network is
/// declined before anything is read or offered (CORE-3).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_websites_media_whose_name_answers_local_is_refused() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    for (link, kind) in [
        (by_name(server.url("hls/master.m3u8"))?, MediaKind::Hls),
        (server.url("hls/master.m3u8"), MediaKind::Hls),
        (by_name(server.url("watch?v=1"))?, MediaKind::Page),
    ] {
        let error = h
            .manager
            .add_capture(from_website(media_capture(link, kind, None)))
            .await
            .unwrap_err();
        assert!(matches!(error, CoreError::NotStarted(_)), "{error:?}");
    }
    assert_eq!(h.manager.pending_media_choices().len(), 0);
    assert_eq!(h.manager.list_downloads().len(), 0);
    assert_eq!(server.requests("hls/master.m3u8"), 0);
    Ok(())
}

/// Stopping yt-dlp stops everything it started too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_yt_dlp_stops_what_it_started() -> TestResult {
    use std::fs::{File, TryLockError};
    use wirecatch_protocol::extension::WithdrawOutcome;

    let server = FileServer::start().await;
    let sources = publish(&server, &Releases::fake()?, "r")?;
    let h = Harness::configured(std::sync::Arc::new(move |config| {
        config
            .with_addon_sources(sources.clone())
            // A media timeout must not stop the child before this test's checks can.
            .with_media_timeout(3 * PATIENCE)
    }))
    .await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tell_tool(&h, "info.json", &page_info(&server, b"v", b"a"))?;
    tell_tool(&h, "spawn-child", "1")?;
    let _page = crate::media_support::hold_tool(&h, "hold-page")?;
    let _child = crate::media_support::hold_tool(&h, "hold-child")?;
    let capture = media_capture(server.url("watch/10"), MediaKind::Page, None);
    h.manager.add_capture(capture.clone()).await.unwrap();

    let dir = crate::media_support::tool_dir(&h)?;
    wait_until("the child took its lock", || {
        dir.join("child-ready").is_file().then_some(())
    })
    .await;
    let alive = File::open(dir.join("child-alive"))?;
    assert!(matches!(
        alive.try_lock_shared(),
        Err(TryLockError::WouldBlock)
    ));

    // Neither stand-in can leave normally while the test holds its file.
    assert_eq!(
        h.manager.withdraw_capture(&capture.handover_id).unwrap(),
        WithdrawOutcome::Withdrawn
    );
    wait_until("the child's OS lock to be released", || {
        match alive.try_lock_shared() {
            Ok(()) => Some(Ok(())),
            Err(TryLockError::WouldBlock) => None,
            Err(TryLockError::Error(e)) => Some(Err(e)),
        }
    })
    .await?;

    // yt-dlp ran in Wirecatch's own folder, without plugins.
    let call = ytdlp_calls(&h)?.remove(0);
    assert!(args(&call)?.contains(&"--no-plugin-dirs".to_string()));
    let cwd = call["cwd"].as_str().unwrap().to_string();
    assert!(
        Path::new(&cwd).starts_with(h.root.path().join("data")),
        "{cwd}"
    );
    Ok(())
}

/// Pages waiting for the add-on can be listed again (a reloaded window offers
/// the install again) and dismissed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pages_waiting_for_the_add_on_are_listed_and_can_be_dismissed() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    let page = server.url("watch/11").to_string();
    h.manager
        .add_capture(media_capture(&page, MediaKind::Page, None))
        .await
        .unwrap();
    let waiting = h.manager.pending_addon_requests();
    assert_eq!(waiting.len(), 1);
    assert_eq!(
        (waiting[0].url.as_str(), waiting[0].addon.id),
        (page.as_str(), AddonId::Media)
    );
    h.manager.dismiss_media_choice(waiting[0].id).unwrap();
    assert_eq!(
        h.manager.pending_addon_requests(),
        [] as [wirecatch_protocol::app::AddonRequestItem; 0]
    );
    Ok(())
}

/// When the install the person started fails, the waiting pages say so in the
/// list instead of waiting for good.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_install_turns_waiting_pages_into_failed_downloads() -> TestResult {
    let server = FileServer::start().await;
    let mut sources = publish(&server, &Releases::fake()?, "bad")?;
    sources.deno = sources.deno.for_release(
        sources.deno.version(),
        wirecatch_addons::manifest::ReleaseFile::new(
            sources.deno.release().url().clone(),
            crate::media_support::digest(b"not it"),
            sources.deno.release().size(),
        )?,
    );
    let h = harness(sources).await?;
    h.manager
        .add_capture(media_capture(
            server.url("watch/12"),
            MediaKind::Page,
            Some("Waiting"),
        ))
        .await
        .unwrap();
    assert!(matches!(
        install(&h).await?.state,
        AddonState::Failed { .. }
    ));
    let row = wait_until("the failed row", || h.manager.list_downloads().pop()).await;
    let row = h.wait_status(row.id, DownloadStatus::Failed).await;
    let error = row.error.unwrap();
    assert!(
        error.message.contains("could not be installed"),
        "{}",
        error.message
    );
    assert_eq!(error.fix, Some(FixAction::Retry));
    assert_eq!(
        h.manager.pending_addon_requests(),
        [] as [wirecatch_protocol::app::AddonRequestItem; 0]
    );
    Ok(())
}

/// A page that waited half an hour is not turned into a question once the
/// add-on arrives: it becomes a failed download instead.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_wait_never_pops_a_question_later() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    tell_tool(&h, "info.json", &page_info(&server, b"v", b"a"))?;
    h.manager
        .add_capture(media_capture(server.url("watch/13"), MediaKind::Page, None))
        .await
        .unwrap();
    h.clock.advance(31.minutes());
    let mut ui = h.manager.subscribe();
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let row = wait_until("the failed row", || h.manager.list_downloads().pop()).await;
    let row = h.wait_status(row.id, DownloadStatus::Failed).await;
    assert!(row.error.unwrap().message.contains("waited"));
    assert_eq!(
        h.manager.pending_media_choices(),
        [] as [wirecatch_protocol::app::MediaChoice; 0]
    );
    tokio::time::sleep(QUIET).await;
    while let Ok(event) = ui.try_recv() {
        assert!(
            !matches!(event, UiEvent::MediaChoiceRequested(_)),
            "a stale question was asked"
        );
    }
    assert!(ytdlp_calls(&h)?.is_empty(), "the stale page was read");
    Ok(())
}

/// A password in a video's link is never shown while the video is read or
/// offered; the stream is still read from the real link.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_password_in_a_video_link_is_never_shown() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let url = server
        .url("hls/master.m3u8")
        .as_str()
        .replacen("http://", "http://ada:s3cret@", 1);
    let mut capture = media_capture(&url, MediaKind::Hls, Some("Clip"));
    capture.page_url = Some("https://ada:pagepass@videos.test/watch".into());
    h.manager.add_capture(capture).await.unwrap();
    let (_, analysing) = next_event(&mut ui, "MediaAnalysing", |e| match e {
        UiEvent::MediaAnalysing { id, url } => Some((*id, url.clone())),
        _ => None,
    })
    .await;
    assert!(analysing.starts_with("http://ada:***@"), "{analysing}");
    let choice = choice_requested(&mut ui).await;
    assert_eq!(
        choice.page_url.as_deref(),
        Some("https://ada:***@videos.test/watch")
    );
    for listed in h.manager.pending_media_choices() {
        let text = serde_json::to_string(&listed).unwrap();
        assert!(
            !text.contains("s3cret") && !text.contains("pagepass"),
            "{text}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_for_later_whose_name_is_taken_is_not_completed_by_a_restart() -> TestResult {
    let server = FileServer::start().await;
    hls(&server, false, false);
    let mut h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    let capture = media_capture(
        server.url("hls/master.m3u8"),
        MediaKind::Hls,
        Some("Holiday clip"),
    );
    h.manager
        .add_capture(NewDownload {
            handover_id: "first".into(),
            ..capture.clone()
        })
        .await?;
    let choice = choice_requested(&mut ui).await;
    h.manager
        .choose_media(choice.id, select(&choice.options[0].id))
        .await?;
    let first = h.manager.list_downloads().remove(0);
    let first = h.wait_status(first.id, DownloadStatus::Completed).await;
    h.manager
        .remove(&[first.id], wirecatch_core::RemoveFiles::Keep)
        .await?;
    std::fs::write(&first.path, b"an older video")?;

    h.manager
        .add_capture(NewDownload {
            handover_id: "second".into(),
            ..capture
        })
        .await?;
    let choice = choice_requested(&mut ui).await;
    let later = MediaSelection {
        later: true,
        ..select(&choice.options[0].id)
    };
    h.manager.choose_media(choice.id, later).await?;
    let second = h.manager.list_downloads().remove(0);
    assert_eq!(second.status, DownloadStatus::Paused);
    assert_eq!(second.path, first.path);

    h.restart().await?;

    let after = h.row(second.id);
    assert_ne!(
        after.status,
        DownloadStatus::Completed,
        "completed on a file it never downloaded"
    );
    Ok(())
}

/// A typed extension can name a container the tracks do not fit: real ffmpeg refuses MPEG-4 video in WebM, and the video is saved in the one container that holds anything rather than failing on every retry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_typed_extension_ffmpeg_refuses_falls_back_to_a_container_that_fits() -> TestResult {
    let Some(ffmpeg) = real_ffmpeg() else {
        return Ok(());
    };
    let scratch = tempfile::tempdir()?;
    let make = |args: &[&str], out: &str| -> TestResult<Vec<u8>> {
        let path = scratch.path().join(out);
        let status = std::process::Command::new(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(args)
            .arg(&path)
            .status()?;
        assert!(status.success(), "could not make {out}");
        Ok(std::fs::read(path)?)
    };
    let video = make(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=1:size=64x64:rate=10",
            "-c:v",
            "mpeg4",
            "-an",
        ],
        "v.mp4",
    )?;
    let audio = make(
        &["-f", "lavfi", "-i", "sine=duration=1", "-c:a", "aac", "-vn"],
        "a.m4a",
    )?;
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    use_real_ffmpeg(&h, &ffmpeg)?;
    tell_tool(&h, "info.json", &page_info(&server, &video, &audio))?;
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(server.url("watch/60"), MediaKind::Page, None))
        .await?;
    let choice = choice_requested(&mut ui).await;
    let mut selection = select("137+140");
    selection.file_name = Some("clip.webm".into());
    let id = h.manager.choose_media(choice.id, selection).await?;
    let done = h.wait_status(id, DownloadStatus::Completed).await;
    assert_eq!(
        Path::new(&done.path).file_name().and_then(|n| n.to_str()),
        Some("clip.mkv")
    );
    Ok(())
}

/// Starts the first option a page offers.
async fn start_first_option(
    h: &Harness,
    server: &FileServer,
    n: u32,
) -> TestResult<wirecatch_protocol::DownloadId> {
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(
            server.url(&format!("watch/{n}")),
            MediaKind::Page,
            None,
        ))
        .await?;
    let choice = choice_requested(&mut ui).await;
    let option = choice.options[0].id.clone();
    Ok(h.manager.choose_media(choice.id, select(&option)).await?)
}

/// A refused HLS address reads the page again, as a refused file address does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_hls_address_reads_the_page_again() -> TestResult {
    let server = FileServer::start().await;
    let h = harness_refreshing(publish(&server, &Releases::fake()?, "r")?, QUICK.to_vec()).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    server.put(
        "hls/index.m3u8",
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:4.0,\nseg0.ts\n#EXT-X-ENDLIST\n",
    );
    let mut segment = test_data(1024);
    segment[0] = 0x47;
    server.put("hls/seg0.ts", segment);
    server.fail("hls/index.m3u8", 1, 403);
    let info = serde_json::json!({
        "title": "Signed address",
        "formats": [{"format_id": "hls-1", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a", "height": 360,
            "protocol": "m3u8_native", "url": server.url("hls/index.m3u8").as_str()}],
    });
    tell_tool(&h, "info.json", &info.to_string())?;
    let id = start_first_option(&h, &server, 92).await?;
    let row = wait_until("the download to end", || {
        h.manager.list_downloads().into_iter().find(|r| {
            r.id == id && matches!(r.status, DownloadStatus::Completed | DownloadStatus::Failed)
        })
    })
    .await;
    assert_eq!(row.status, DownloadStatus::Completed, "{:?}", row.error);
    assert_eq!(ytdlp_calls(&h)?.len(), 2, "the page was not read again");
    let requests = server.seen_at("hls/index.m3u8");
    assert_eq!(requests.first().map(|r| r.status), Some(403));
    assert!(requests.iter().skip(1).any(|r| r.status == 200));
    Ok(())
}

/// What yt-dlp downloads itself: a format Wirecatch cannot fetch.
fn page_for_ytdlp(id: &str) -> String {
    serde_json::json!({
        "title": "Its own download",
        "formats": [{"format_id": id, "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a", "height": 360,
            "protocol": "ism", "url": "https://cdn.example/v.ism"}],
    })
    .to_string()
}

/// A refusal during yt-dlp's own download reads the page again, under the same rule as any other format.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_address_in_ytdlps_own_download_reads_the_page_again() -> TestResult {
    let server = FileServer::start().await;
    let h = harness_refreshing(publish(&server, &Releases::fake()?, "r")?, QUICK.to_vec()).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tell_tool(&h, "info.json", &page_for_ytdlp("ism-1"))?;
    tell_tool(
        &h,
        "download-fail.txt",
        "unable to download video data: HTTP Error 403: Forbidden",
    )?;
    let id = start_first_option(&h, &server, 93).await?;
    let row = wait_until("the download to end", || {
        h.manager.list_downloads().into_iter().find(|r| {
            r.id == id && matches!(r.status, DownloadStatus::Completed | DownloadStatus::Failed)
        })
    })
    .await;
    assert_eq!(row.status, DownloadStatus::Completed, "{:?}", row.error);
    let calls = ytdlp_calls(&h)?
        .iter()
        .map(|call| Ok(args(call)?.iter().any(|arg| arg == "-J")))
        .collect::<TestResult<Vec<_>>>()?;
    // Analyse, fail the first download, analyse again, then download with the fresh result.
    assert_eq!(calls, [true, false, true, false]);
    Ok(())
}

/// Starts the 1080p video of `page_info`, whose first run fails reading the page, and tries again once `changed` is what the page says.
async fn failed_then_page_changes(
    h: &Harness,
    server: &FileServer,
    n: u32,
    changed: impl FnOnce(String) -> String,
) -> TestResult<wirecatch_protocol::DownloadId> {
    let (video, audio) = (mp4_data(300 * KIB_USIZE), mp4_data(20 * KIB_USIZE));
    let first = page_info(server, &video, &audio);
    tell_tool(h, "info.json", &first)?;
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(
            server.url(&format!("watch/{n}")),
            MediaKind::Page,
            None,
        ))
        .await?;
    let choice = choice_requested(&mut ui).await;
    // Chosen once the choice's reading is too old to serve the start.
    h.clock.advance(31.minutes());
    tell_tool(h, "fail.txt", "this page cannot be read right now")?;
    let id = h.manager.choose_media(choice.id, select("137+140")).await?;
    h.wait_status(id, DownloadStatus::Failed).await;
    tell_tool(h, "info.json", &changed(first))?;
    std::fs::remove_file(crate::media_support::tool_dir(h)?.join("fail.txt"))?;
    h.manager.retry(id)?;
    Ok(id)
}

fn downloads_by_ytdlp(h: &Harness) -> TestResult<usize> {
    Ok(ytdlp_calls(h)?
        .iter()
        .filter(|call| {
            call["args"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x == "-f"))
        })
        .count())
}

/// A format the page stopped listing gives way to the page's format of the same quality, and yt-dlp is never sent for the one that is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_format_the_page_stopped_listing_gives_way_to_one_of_its_quality() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let id = failed_then_page_changes(&h, &server, 94, |page| page.replace("\"137\"", "\"299\""))
        .await?;
    let done = h.wait_status(id, DownloadStatus::Completed).await;
    assert!(Path::new(&done.path).is_file());
    assert_eq!(downloads_by_ytdlp(&h)?, 0);
    assert!(server.requests("fmt/video.mp4") >= 1);
    Ok(())
}

/// A page that no longer offers the chosen quality ends the row with words that say so, and no try can change that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quality_the_page_stopped_offering_fails_in_plain_words() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    let id = failed_then_page_changes(&h, &server, 95, |page| {
        page.replace("\"137\"", "\"299\"").replace("1080", "720")
    })
    .await?;
    // The first run's Failed may still show; its error offers Try again.
    let failed = wait_until("the second run to end", || {
        h.manager.list_downloads().into_iter().find(|r| {
            r.id == id
                && r.status == DownloadStatus::Failed
                && r.error.as_ref().is_some_and(|e| e.fix.is_none())
        })
    })
    .await;
    let error = failed.error.unwrap();
    assert!(error.message.contains("1080p"), "{}", error.message);
    assert_eq!(downloads_by_ytdlp(&h)?, 0);
    Ok(())
}

/// yt-dlp is another process, out of the engine's reach: reading a website's page goes through the guard that keeps it off the local network (D136).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reading_a_websites_page_goes_through_the_local_network_guard() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tune(&h.manager, |s| {
        s.proxy.proxy = wirecatch_protocol::proxy::ProxyUse::Direct;
    })?;
    let video = mp4_data(KIB_USIZE);
    tell_tool(&h, "info.json", &page_info(&server, &video, &video))?;
    let mut ui = h.manager.subscribe();
    let page = "https://videos.example.com/watch";
    let mut capture = media_capture(page, MediaKind::Page, None);
    capture.page_url = Some(page.into());
    capture.referrer = Some(page.into());
    h.manager.add_capture(capture).await?;
    choice_requested(&mut ui).await;
    let call = ytdlp_calls(&h)?.pop().ok_or("yt-dlp was not run")?;
    let guard = call["all_proxy"].as_str().unwrap_or_default();
    assert!(guard.starts_with("http://127.0.0.1:"), "{call}");
    Ok(())
}

/// A page on the person's own network may lead anywhere there, so yt-dlp runs without the guard.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reading_a_page_on_the_local_network_goes_without_the_guard() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tune(&h.manager, |s| {
        s.proxy.proxy = wirecatch_protocol::proxy::ProxyUse::Direct;
    })?;
    let video = mp4_data(KIB_USIZE);
    tell_tool(&h, "info.json", &page_info(&server, &video, &video))?;
    let mut ui = h.manager.subscribe();
    h.manager
        .add_capture(media_capture(server.url("watch/97"), MediaKind::Page, None))
        .await?;
    choice_requested(&mut ui).await;
    let call = ytdlp_calls(&h)?.pop().ok_or("yt-dlp was not run")?;
    assert!(call["all_proxy"].is_null(), "{call}");
    Ok(())
}

/// yt-dlp's own download of a website's format goes through the guard as well.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn yt_dlps_own_download_goes_through_the_local_network_guard() -> TestResult {
    let server = FileServer::start().await;
    let h = harness(publish(&server, &Releases::fake()?, "r")?).await?;
    assert_eq!(install(&h).await?.state, AddonState::Installed);
    tune(&h.manager, |s| {
        s.proxy.proxy = wirecatch_protocol::proxy::ProxyUse::Direct;
    })?;
    let info = serde_json::json!({
        "title": "Dash only",
        "formats": [{"format_id": "dash", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a", "height": 720,
            "protocol": "http_dash_segments", "url": "https://cdn.example.com/x.mpd"}],
    });
    tell_tool(&h, "info.json", &info.to_string())?;
    let mut ui = h.manager.subscribe();
    let page = "https://videos.example.com/watch/98";
    let mut capture = media_capture(page, MediaKind::Page, None);
    capture.page_url = Some(page.into());
    capture.referrer = Some(page.into());
    h.manager.add_capture(capture).await?;
    let choice = choice_requested(&mut ui).await;
    let id = h.manager.choose_media(choice.id, select("dash")).await?;
    h.wait_status(id, DownloadStatus::Completed).await;
    let call = ytdlp_calls(&h)?.pop().ok_or("yt-dlp was not run")?;
    assert!(args(&call)?.iter().any(|a| a == "-f"), "{call}");
    let guard = call["all_proxy"].as_str().unwrap_or_default();
    assert!(guard.starts_with("http://127.0.0.1:"), "{call}");
    Ok(())
}
