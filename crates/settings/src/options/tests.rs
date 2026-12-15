use wirecatch_protocol::DEFAULT_QUEUE_ID;
use wirecatch_protocol::app::Update;
use wirecatch_protocol::shell::OptionChange;

use super::*;
use crate::default_settings;

fn queues() -> Vec<QueueSummary> {
    vec![QueueSummary {
        id: DEFAULT_QUEUE_ID,
        name: "Main".into(),
        is_default: true,
    }]
}

fn find<'a>(groups: &'a [OptionGroup], id: &str) -> Option<&'a Value> {
    groups
        .iter()
        .flat_map(|g| g.options.iter())
        .find(|o| o["id"] == id)
}

#[test]
fn every_option_has_an_id_a_kind_and_a_label() {
    let groups = option_groups(&default_settings(), &queues());
    assert_eq!(
        groups.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(),
        ["capture", "downloads", "media"]
    );
    for option in groups.iter().flat_map(|g| g.options.iter()) {
        assert!(option["id"].is_string(), "{option}");
        assert!(option["kind"].is_string(), "{option}");
        assert!(option["label"].is_string(), "{option}");
    }
}

#[test]
fn the_speed_limit_is_a_limit_in_megabytes_with_a_value_to_start_from() {
    let mut settings = default_settings();
    settings.global_speed_limit = Some(3 * MIB / 2);
    let groups = option_groups(&settings, &queues());
    let speed = find(&groups, ids::SPEED_LIMIT).unwrap();
    assert_eq!(speed["kind"], "limit");
    assert_eq!(speed["value"], json!(3 * MIB / 2));
    assert_eq!(speed["scale"], json!(MIB));
    assert_eq!(speed["on_value"], json!(FIRST_SPEED_LIMIT));
    assert_eq!(
        groups[1].summary.as_deref(),
        Some("1.5 MB/s · 5 at once · Main")
    );

    let patch = option_patch(&settings, ids::SPEED_LIMIT, OptionChange::Set(Value::Null)).unwrap();
    assert_eq!(patch.global_speed_limit, Update::Set(None));
    let patch = option_patch(
        &settings,
        ids::SPEED_LIMIT,
        OptionChange::Set(json!(2_621_440)),
    )
    .unwrap();
    assert_eq!(patch.global_speed_limit, Update::Set(Some(2_621_440)));
    assert!(option_patch(&settings, ids::SPEED_LIMIT, OptionChange::Set(json!(-5))).is_err());
}

#[test]
fn the_media_summary_shows_the_format_for_the_selected_quality() {
    let mut settings = default_settings();
    settings.media.video.format = OutputFormat::Mp4;
    settings.media.audio.format = OutputFormat::Mp3;
    for (quality, expected) in [
        (VideoQuality::AudioOnly, "Audio only · MP3"),
        (VideoQuality::Best, "Best available · MP4"),
        (VideoQuality::Height(900), "900p · MP4"),
    ] {
        settings.media.quality = quality;
        assert_eq!(media_group(&settings).summary.as_deref(), Some(expected));
    }
}

#[test]
fn a_new_audio_format_keeps_the_nearest_quality_it_offers() {
    let mut settings = default_settings();
    settings.media.audio.format = OutputFormat::Mp3;
    for (saved, nearest) in [(128, 128), (320, 192)] {
        settings.media.audio.audio_kbps = Some(saved);
        let patch = option_patch(
            &settings,
            ids::AUDIO_FORMAT,
            OptionChange::Set(json!("opus")),
        )
        .unwrap();
        let audio = patch.media.unwrap().audio.unwrap();
        assert_eq!(audio.format, Some(OutputFormat::Opus));
        assert_eq!(
            audio.audio_kbps,
            Update::Set(Some(nearest)),
            "saved {saved}"
        );
    }
    assert!(
        option_patch(
            &settings,
            ids::AUDIO_FORMAT,
            OptionChange::Set(json!("mp4"))
        )
        .is_err()
    );
}

#[test]
fn languages_change_by_what_is_added_and_removed() {
    let mut settings = default_settings();
    settings.media.video.subtitles = SubtitleChoice::Files;
    settings.media.video.subtitle_languages = vec!["en".into(), "fr".into()];
    let patch = option_patch(
        &settings,
        ids::LANGUAGES,
        OptionChange::Edit {
            add: vec![json!("de")],
            remove: vec![json!("en")],
        },
    )
    .unwrap();
    assert_eq!(
        patch.media.unwrap().video.unwrap().subtitle_languages,
        Some(vec!["fr".into(), "de".into()])
    );
}

#[test]
fn rows_that_depend_on_another_value_show_only_with_it() {
    let mut settings = default_settings();
    let height = VideoQuality::Height(1080);
    let best = VideoQuality::Best;
    let queues = queues();
    for (quality, subtitles, visible) in [
        (best, SubtitleChoice::Off, [false, false, false]),
        (height, SubtitleChoice::Off, [true, false, false]),
        (best, SubtitleChoice::Files, [false, true, false]),
        (best, SubtitleChoice::Inside, [false, true, true]),
        (height, SubtitleChoice::Inside, [true, true, true]),
    ] {
        settings.media.quality = quality;
        settings.media.video.subtitles = subtitles;
        let groups = option_groups(&settings, &queues);
        let actual =
            [ids::FALLBACK, ids::LANGUAGES, ids::UNEMBEDDED].map(|id| find(&groups, id).is_some());
        assert_eq!(actual, visible, "{quality:?}, {subtitles:?}");
    }
}

#[test]
fn a_saved_resolution_outside_the_usual_list_is_offered() {
    let choices = quality_choices(VideoQuality::Height(900));
    assert!(choices.iter().any(|c| c.value == json!(900)));
    assert_eq!(choices.first().unwrap().value, json!("best"));
    assert_eq!(choices.last().unwrap().value, json!("audio_only"));
}

#[test]
fn a_value_of_the_wrong_type_or_an_unknown_id_is_refused() {
    let settings = default_settings();
    assert!(option_patch(&settings, ids::CAPTURE, OptionChange::Set(json!("yes"))).is_err());
    assert!(option_patch(&settings, "teleport", OptionChange::Set(json!(true))).is_err());
    assert!(
        option_patch(
            &settings,
            ids::CAPTURE,
            OptionChange::Edit {
                add: vec![],
                remove: vec![]
            }
        )
        .is_err()
    );
}

/// The option lists the extension's tests and preview draw, written by this builder so they
/// never drift from it: `WIRECATCH_WRITE_FIXTURES=1 cargo test -p wirecatch-settings options`
/// writes them again.
#[test]
fn the_extension_samples_match_what_the_app_sends() {
    let revision = || Revision {
        instance: "sample".into(),
        counter: 1,
    };
    let mut long = default_settings();
    long.global_speed_limit = Some(3 * MIB / 2);
    long.media.quality = VideoQuality::Height(1080);
    long.media.video.subtitles = SubtitleChoice::Inside;
    long.media.video.subtitle_languages = vec!["en".into(), "pt-br".into()];
    let long_queues = vec![
        queues()[0].clone(),
        QueueSummary {
            id: wirecatch_protocol::QueueId(2),
            name: "Videos for the long weekend trip, sorted by who sent them".into(),
            is_default: false,
        },
    ];
    long.extension.default_queue = wirecatch_protocol::QueueId(2);
    let lists = json!({
        "shell_config": shell_config(&default_settings(), revision()),
        "default": wirecatch_protocol::shell::OptionList {
            revision: revision(),
            groups: option_groups(&default_settings(), &queues()),
        },
        "long": wirecatch_protocol::shell::OptionList {
            revision: revision(),
            groups: option_groups(&long, &long_queues),
        },
    });
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/protocol/src/options.sample.json");
    if std::env::var_os("WIRECATCH_WRITE_FIXTURES").is_some() {
        std::fs::write(&path, serde_json::to_string_pretty(&lists).unwrap()).unwrap();
    }
    // Compared as JSON: Prettier formats the file with the rest of the package.
    let saved: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    assert!(
        saved == lists,
        "{} is out of date: run WIRECATCH_WRITE_FIXTURES=1 cargo test -p wirecatch-settings options, then pnpm format",
        path.display()
    );
}

#[test]
fn rates_read_as_the_popup_shows_them() {
    assert_eq!(rate_text(5 * MIB), "5 MB/s");
    assert_eq!(rate_text(3 * MIB / 2), "1.5 MB/s");
    assert_eq!(rate_text(512 * 1024), "512 KB/s");
    assert_eq!(rate_text(u64::MAX), "17592186044416 MB/s");
}
