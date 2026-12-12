//! The extension as a shell (D280): the options its popup shows and the values its own checks
//! use, built from the settings, and a change to one option turned into a settings patch.

mod patch;
#[cfg(test)]
mod tests;

use serde_json::{Map, Value, json};
use wirecatch_product::PRODUCT_NAME;
use wirecatch_protocol::app::{
    AppSettings, MAX_CONCURRENT_DOWNLOADS, OutputDefaults, OutputFormat, QualityFallback,
    SubtitleChoice, UnembeddedSubtitles, VideoQuality,
};
use wirecatch_protocol::languages::LANGUAGES;
use wirecatch_protocol::shell::{
    MediaTables, OptionChoice, OptionGroup, OptionSpec, Revision, ShellConfig, kinds,
};
use wirecatch_protocol::wire::QueueSummary;

pub use patch::option_patch;

const MIB: u64 = 1024 * 1024;
/// The limit a person starts from when turning the speed limit on: a suggestion, not a default.
const FIRST_SPEED_LIMIT: u64 = 5 * MIB;
/// The resolutions offered, tallest first, between Best available and Audio only.
const QUALITY_HEIGHTS: [u32; 6] = [2160, 1440, 1080, 720, 480, 360];

/// The option ids, stable across lists and app versions: the extension only sends them back.
mod ids {
    pub const CAPTURE: &str = "capture_enabled";
    pub const ASK_BEFORE: &str = "ask_before_download";
    pub const ASK_EACH_VIDEO: &str = "ask_each_video";
    pub const PRIVATE_WINDOWS: &str = "private_windows";
    pub const PAGE_SITE: &str = "page_site";
    pub const QUEUE: &str = "default_queue";
    pub const SPEED_LIMIT: &str = "global_speed_limit";
    pub const AT_ONCE: &str = "max_concurrent_downloads";
    pub const MEDIA_BUTTON: &str = "show_media_button";
    pub const SHORTCUT: &str = "shortcut";
    pub const QUALITY: &str = "media_quality";
    pub const FALLBACK: &str = "media_fallback";
    pub const VIDEO_FORMAT: &str = "video_format";
    pub const SUBTITLES: &str = "subtitles";
    pub const LANGUAGES: &str = "subtitle_languages";
    pub const AUTO_SUBTITLES: &str = "auto_subtitles";
    pub const UNEMBEDDED: &str = "unembedded_subtitles";
    pub const CHAPTERS: &str = "chapters";
    pub const AUDIO_FORMAT: &str = "audio_format";
    pub const AUDIO_KBPS: &str = "audio_kbps";
}

/// The values the extension's own checks use.
#[must_use]
pub fn shell_config(settings: &AppSettings, revision: Revision) -> ShellConfig {
    let extension = &settings.extension;
    ShellConfig {
        revision,
        capture_enabled: extension.capture_enabled,
        private_windows: extension.private_windows,
        show_media_button: extension.show_media_button,
        ignored_sites: extension.ignored_sites.clone(),
        capture_extensions: extension.capture_extensions.clone(),
        min_capture_size: extension.min_capture_size,
        video_sites: extension.video_sites.clone(),
        media: MediaTables::default(),
    }
}

/// The groups of options the popup shows, in order.
#[must_use]
pub fn option_groups(settings: &AppSettings, queues: &[QueueSummary]) -> Vec<OptionGroup> {
    vec![
        capture_group(settings),
        downloads_group(settings, queues),
        media_group(settings),
    ]
}

fn option(
    id: &str,
    kind: &'static str,
    label: &str,
    help: Option<&str>,
    value: Value,
) -> OptionSpec {
    OptionSpec {
        id: id.to_owned(),
        kind,
        label: label.to_owned(),
        help: help.map(str::to_owned),
        disabled: None,
        value,
        extra: Map::new(),
    }
}

fn toggle(id: &str, label: &str, help: &str, on: bool) -> OptionSpec {
    option(id, kinds::TOGGLE, label, Some(help), Value::Bool(on))
}

fn choice(
    id: &str,
    label: &str,
    help: &str,
    value: Value,
    choices: Vec<OptionChoice>,
) -> OptionSpec {
    option(id, kinds::CHOICE, label, Some(help), value).with_field(
        "choices",
        serde_json::to_value(choices).unwrap_or(Value::Null),
    )
}

fn choices_of<T: serde::Serialize>(list: &[(T, &str)]) -> Vec<OptionChoice> {
    list.iter()
        .map(|(value, label)| OptionChoice {
            value: json!(value),
            label: (*label).to_owned(),
            keywords: None,
        })
        .collect()
}

fn browser_row(id: &str, row: &str) -> OptionSpec {
    option(id, kinds::BROWSER, "", None, Value::Null).with_field("browser", json!(row))
}

fn to_value(spec: OptionSpec) -> Value {
    serde_json::to_value(spec).unwrap_or(Value::Null)
}

fn group(
    id: &str,
    title: Option<&str>,
    summary: Option<String>,
    options: Vec<OptionSpec>,
) -> OptionGroup {
    OptionGroup {
        id: id.to_owned(),
        title: title.map(str::to_owned),
        summary,
        folded: title.is_some(),
        options: options.into_iter().map(to_value).collect(),
    }
}

fn capture_group(settings: &AppSettings) -> OptionGroup {
    let extension = &settings.extension;
    group(
        "capture",
        None,
        None,
        vec![
            toggle(
                ids::CAPTURE,
                "Capture downloads",
                &format!("Send downloads from this browser to {PRODUCT_NAME}."),
                extension.capture_enabled,
            ),
            toggle(
                ids::ASK_BEFORE,
                "Ask before each download",
                "Choose where each file goes before it starts.",
                extension.ask_before_download,
            ),
            toggle(
                ids::ASK_EACH_VIDEO,
                "Ask about each video",
                "Choose a quality for each video. When off, videos use your Video and audio settings.",
                settings.media.ask_each_time,
            ),
            toggle(
                ids::PRIVATE_WINDOWS,
                "Work in private windows",
                &format!("The browser must also allow {PRODUCT_NAME} there."),
                extension.private_windows,
            ),
            browser_row(ids::PAGE_SITE, "page_site"),
        ],
    )
}

/// A speed as the popup's summary shows it: `5 MB/s`, `1.5 MB/s`, `512 KB/s`.
fn rate_text(bytes_per_second: u64) -> String {
    if bytes_per_second >= MIB {
        // In u128: the settings take a limit up to `i64::MAX`, past what `* 10` fits in a u64.
        let mib = u128::from(MIB);
        let tenths = (u128::from(bytes_per_second) * 10 + mib / 2) / mib;
        let (whole, tenth) = (tenths / 10, tenths % 10);
        if tenth == 0 {
            format!("{whole} MB/s")
        } else {
            format!("{whole}.{tenth} MB/s")
        }
    } else {
        format!("{} KB/s", bytes_per_second.div_ceil(1024))
    }
}

fn downloads_group(settings: &AppSettings, queues: &[QueueSummary]) -> OptionGroup {
    let queue_name = queues
        .iter()
        .find(|q| q.id == settings.extension.default_queue)
        .map(|q| q.name.clone());
    let speed = settings
        .global_speed_limit
        .map_or_else(|| "No speed limit".to_owned(), rate_text);
    // The queue last: a long name is the part that gets cut.
    let summary = [
        Some(speed),
        Some(format!("{} at once", settings.max_concurrent_downloads)),
        queue_name,
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let queue_choices = queues
        .iter()
        .map(|q| OptionChoice {
            value: json!(q.id),
            label: q.name.clone(),
            keywords: None,
        })
        .collect();
    let speed_limit = option(
        ids::SPEED_LIMIT,
        kinds::LIMIT,
        "Global speed limit",
        Some("Keeps browsing and calls smooth while downloads run."),
        json!(settings.global_speed_limit),
    );
    let at_once = option(
        ids::AT_ONCE,
        kinds::NUMBER,
        "Downloads at the same time",
        Some("Across all queues."),
        json!(settings.max_concurrent_downloads),
    );
    group(
        "downloads",
        Some("Downloads"),
        Some(summary),
        vec![
            choice(
                ids::QUEUE,
                "Queue for browser downloads",
                "Downloads captured from the browser are added to this queue.",
                json!(settings.extension.default_queue),
                queue_choices,
            ),
            number_fields(speed_limit, "MB/s", MIB, 0.1, None, 0.5, 1)
                .with_field("on_value", json!(FIRST_SPEED_LIMIT)),
            number_fields(
                at_once,
                "",
                1,
                1.0,
                Some(f64::from(MAX_CONCURRENT_DOWNLOADS)),
                1.0,
                0,
            ),
        ],
    )
}

trait WithField {
    fn with_field(self, field: &str, value: Value) -> Self;
}

impl WithField for OptionSpec {
    fn with_field(mut self, field: &str, value: Value) -> Self {
        self.extra.insert(field.to_owned(), value);
        self
    }
}

fn number_fields(
    option: OptionSpec,
    unit: &str,
    scale: u64,
    min: f64,
    max: Option<f64>,
    step: f64,
    decimals: u8,
) -> OptionSpec {
    option
        .with_field("unit", json!(unit))
        .with_field("scale", json!(scale))
        .with_field("min", json!(min))
        .with_field("max", json!(max))
        .with_field("step", json!(step))
        .with_field("decimals", json!(decimals))
}

fn format_label(format: OutputFormat) -> &'static str {
    match format {
        OutputFormat::Original => "Original",
        OutputFormat::Mp4 => "MP4",
        OutputFormat::Mkv => "MKV",
        OutputFormat::Webm => "WebM",
        OutputFormat::Mp3 => "MP3",
        OutputFormat::M4a => "M4A",
        OutputFormat::Opus => "Opus",
        OutputFormat::Flac => "FLAC",
        OutputFormat::Wav => "WAV",
    }
}

fn format_choices(keep: fn(OutputFormat) -> bool) -> Vec<OptionChoice> {
    OutputFormat::ALL
        .into_iter()
        .filter(|&f| keep(f))
        .map(|f| OptionChoice {
            value: json!(f),
            label: format_label(f).to_owned(),
            keywords: None,
        })
        .collect()
}

fn quality_value(quality: VideoQuality) -> Value {
    match quality {
        VideoQuality::Best => json!("best"),
        VideoQuality::AudioOnly => json!("audio_only"),
        VideoQuality::Height(height) => json!(height),
    }
}

/// Best available, the usual heights and the saved one if it is another (a pick from the
/// quality window), Audio only.
fn quality_choices(saved: VideoQuality) -> Vec<OptionChoice> {
    let mut heights = QUALITY_HEIGHTS.to_vec();
    if let VideoQuality::Height(height) = saved
        && !heights.contains(&height)
    {
        heights.push(height);
        heights.sort_unstable_by(|a, b| b.cmp(a));
    }
    let mut choices = vec![OptionChoice {
        value: json!("best"),
        label: "Best available".into(),
        keywords: None,
    }];
    choices.extend(heights.into_iter().map(|h| OptionChoice {
        value: json!(h),
        label: format!("{h}p"),
        keywords: None,
    }));
    choices.push(OptionChoice {
        value: json!("audio_only"),
        label: "Audio only".into(),
        keywords: None,
    });
    choices
}

/// Every subtitle language by name with its code, so either finds it; a code saved earlier that
/// the list lacks is kept as it is.
fn language_choices(saved: &[String]) -> Vec<OptionChoice> {
    let mut choices: Vec<OptionChoice> = LANGUAGES
        .iter()
        .map(|language| OptionChoice {
            value: json!(language.code),
            label: format!("{} ({})", language.name, language.code),
            keywords: language.also_called.map(str::to_owned),
        })
        .collect();
    for code in saved {
        if !LANGUAGES.iter().any(|language| language.code == code) {
            choices.push(OptionChoice {
                value: json!(code),
                label: format!("{code} ({code})"),
                keywords: None,
            });
        }
    }
    choices.sort_by(|a, b| a.label.cmp(&b.label));
    choices
}

fn kbps_choices(format: OutputFormat) -> Vec<OptionChoice> {
    let list = format.kbps_choices();
    if list.is_empty() {
        return Vec::new();
    }
    let mut choices = vec![OptionChoice {
        value: json!("usual"),
        label: "Usual quality".into(),
        keywords: None,
    }];
    choices.extend(list.iter().map(|kbps| OptionChoice {
        value: json!(kbps),
        label: format!("{kbps} kbps"),
        keywords: None,
    }));
    choices
}

fn media_group(settings: &AppSettings) -> OptionGroup {
    let media = &settings.media;
    let quality_label = quality_choices(media.quality)
        .into_iter()
        .find(|c| c.value == quality_value(media.quality))
        .map(|c| c.label);
    let summary = [
        quality_label,
        Some(format_label(media.video.format).to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let mut options = video_rows(settings);
    options.extend(subtitle_rows(&media.video));
    options.extend(audio_rows(&media.audio));
    group("media", Some("Video and audio"), Some(summary), options)
}

/// The button over videos, the shortcut, the resolution and the video format.
fn video_rows(settings: &AppSettings) -> Vec<OptionSpec> {
    let media = &settings.media;
    let mut options = vec![
        toggle(
            ids::MEDIA_BUTTON,
            "Show a download button on videos",
            "Adds a small button over video and audio on web pages.",
            settings.extension.show_media_button,
        ),
        browser_row(ids::SHORTCUT, "shortcut"),
        choice(
            ids::QUALITY,
            "Resolution",
            "Used for videos that download without asking, and preselected in the quality window.",
            quality_value(media.quality),
            quality_choices(media.quality),
        ),
    ];
    if matches!(media.quality, VideoQuality::Height(_)) {
        options.push(choice(
            ids::FALLBACK,
            "If a video doesn’t offer that resolution",
            "Take the next lower or next higher resolution, or ask with the quality window.",
            json!(media.fallback),
            choices_of(&[
                (QualityFallback::Lower, "Next lower"),
                (QualityFallback::Higher, "Next higher"),
                (QualityFallback::Ask, "Ask me"),
            ]),
        ));
    }
    options.push(choice(
        ids::VIDEO_FORMAT,
        "Save videos as",
        "Original keeps the site’s format. Other formats convert only when needed.",
        json!(media.video.format),
        format_choices(OutputFormat::saves_video),
    ));
    options
}

/// How a video keeps its subtitles, which languages, and its chapters.
fn subtitle_rows(video: &OutputDefaults) -> Vec<OptionSpec> {
    let mut options = vec![choice(
        ids::SUBTITLES,
        "Subtitles",
        "In the video file, where players show them, or as .srt files next to it.",
        json!(video.subtitles),
        choices_of(&[
            (SubtitleChoice::Off, "Off"),
            (SubtitleChoice::Inside, "In the video"),
            (SubtitleChoice::Files, "Separate files"),
        ]),
    )];
    if video.subtitles != SubtitleChoice::Off {
        options.push(
            option(
                ids::LANGUAGES,
                kinds::CHOICES,
                "Subtitle languages",
                Some("Languages a video doesn’t have are skipped."),
                json!(video.subtitle_languages),
            )
            .with_field(
                "choices",
                json!(language_choices(&video.subtitle_languages)),
            )
            .with_field("placeholder", json!("The video’s language"))
            .with_field("search_placeholder", json!("Search languages")),
        );
        options.push(toggle(
            ids::AUTO_SUBTITLES,
            "Use auto-generated subtitles",
            "Used when a language has no subtitles written by people.",
            video.auto_subtitles,
        ));
    }
    if video.subtitles == SubtitleChoice::Inside {
        options.push(choice(
            ids::UNEMBEDDED,
            "If the format can’t hold subtitles",
            "MP4, MKV and WebM hold subtitles. Original keeps the site’s file as it is, which may not, and audio files hold none.",
            json!(video.unembedded_subtitles),
            choices_of(&[
                (UnembeddedSubtitles::Files, "Save them as separate files"),
                (UnembeddedSubtitles::Skip, "Leave them out"),
            ]),
        ));
    }
    options.push(toggle(
        ids::CHAPTERS,
        "Add chapters",
        "Adds a video’s chapters to MP4, MKV and WebM files, so players can jump between them.",
        video.chapters,
    ));
    options
}

/// The format and quality of audio-only downloads.
fn audio_rows(audio: &OutputDefaults) -> Vec<OptionSpec> {
    let mut options = vec![choice(
        ids::AUDIO_FORMAT,
        "Save audio as",
        "Downloaded audio is converted to this format. MP3, M4A and FLAC files include the title, artist and cover art.",
        json!(audio.format),
        format_choices(OutputFormat::saves_audio),
    )];
    let kbps = kbps_choices(audio.format);
    if !kbps.is_empty() {
        options.push(choice(
            ids::AUDIO_KBPS,
            "Audio quality",
            "Higher sounds better and takes more space.",
            audio
                .audio_kbps
                .map_or_else(|| json!("usual"), |k| json!(k)),
            kbps,
        ));
    }
    options
}
