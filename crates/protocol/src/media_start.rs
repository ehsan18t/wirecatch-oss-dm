//! Where a video's quality window starts, and whether it needs to open at all (D50): the
//! quality the saved resolution picks, or its fallback when the video does not offer it, saved
//! as the saved choices say, as far as the video offers them.
//!
//! The core downloads this without asking when the person chose not to be asked.

use crate::app::{
    LanguageSource, MediaDefaults, MediaOption, MediaSelection, MediaSubtitle, OutputDefaults,
    OutputFormat, QualityFallback, StreamAction, SubtitleChoice, VideoQuality,
};

/// Where a video's quality window starts, and whether it must open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaStart {
    /// The quality picked, saved as the saved choices say.
    pub selection: MediaSelection,
    /// The saved resolution, when the video does not offer it ("1080p").
    pub missing: Option<String>,
    /// The window must open: the person asks for each video, or the video does not offer the
    /// saved resolution and the fallback is to ask.
    pub asks: bool,
}

impl MediaDefaults {
    /// Where the quality window starts for a video offering `options` (best first, as a
    /// [`MediaChoice`](crate::app::MediaChoice) lists them), `subtitles`, and chapters when
    /// `chapters`. With no options, the selection names none.
    #[must_use]
    pub fn start(
        &self,
        options: &[MediaOption],
        subtitles: &[MediaSubtitle],
        chapters: bool,
    ) -> MediaStart {
        let (index, missing) = self.pick(options);
        let selection = match options.get(index) {
            Some(option) => {
                let saved = if option.audio_only {
                    &self.audio
                } else {
                    &self.video
                };
                saved.selection(option, subtitles, chapters)
            }
            None => OutputDefaults::default().selection_of(String::new(), &[], false),
        };
        let asks =
            self.ask_each_time || (missing.is_some() && self.fallback == QualityFallback::Ask);
        MediaStart {
            selection,
            missing,
            asks,
        }
    }

    /// The option the saved resolution picks, as its place in `options`, and the saved
    /// resolution when the video does not offer it. Heights are compared only among videos
    /// that say theirs; a video with none, or audio alone, starts on its best option.
    fn pick(&self, options: &[MediaOption]) -> (usize, Option<String>) {
        let videos = || {
            options
                .iter()
                .enumerate()
                .filter(|(_, o)| !o.audio_only)
                .filter_map(|(i, o)| o.height.map(|h| (i, h)))
        };
        match self.quality {
            VideoQuality::Best => (0, None),
            VideoQuality::AudioOnly => match options.iter().position(|o| o.audio_only) {
                Some(index) => (index, None),
                None => (0, Some("Audio only".to_owned())),
            },
            VideoQuality::Height(wanted) => {
                if videos().next().is_none() {
                    return (0, None);
                }
                if let Some((index, _)) = videos().find(|&(_, h)| h == wanted) {
                    return (index, None);
                }
                let lower = || {
                    videos()
                        .filter(|&(_, h)| h < wanted)
                        .max_by_key(|&(_, h)| h)
                        .or_else(|| videos().min_by_key(|&(_, h)| h))
                };
                let picked = match self.fallback {
                    QualityFallback::Higher => videos()
                        .filter(|&(_, h)| h > wanted)
                        .min_by_key(|&(_, h)| h)
                        .or_else(|| videos().max_by_key(|&(_, h)| h)),
                    QualityFallback::Lower | QualityFallback::Ask => lower(),
                };
                (picked.map_or(0, |(i, _)| i), Some(format!("{wanted}p")))
            }
        }
    }
}

impl OutputDefaults {
    /// `option` saved as these choices say, as far as it and the video offer them.
    fn selection(
        &self,
        option: &MediaOption,
        subtitles: &[MediaSubtitle],
        chapters: bool,
    ) -> MediaSelection {
        let fit = option.outputs.iter().find(|f| f.format == self.format);
        let format = fit.map_or(OutputFormat::Original, |f| f.format);
        let audio = fit.map(|f| f.audio);
        let mut selection = self.selection_of(option.id.clone(), subtitles, chapters);
        selection.output = format;
        selection.audio_kbps = audio_kbps(format, audio, self.audio_kbps);
        selection
    }

    /// A selection of the option `option_id` in its original format, with the subtitles and
    /// chapters these choices take from what the video offers.
    fn selection_of(
        &self,
        option_id: String,
        subtitles: &[MediaSubtitle],
        chapters: bool,
    ) -> MediaSelection {
        MediaSelection {
            option_id,
            folder: None,
            file_name: None,
            queue: None,
            later: false,
            output: OutputFormat::Original,
            audio_kbps: None,
            subtitles: self.subtitles_at_start(subtitles),
            subtitle_files: self.subtitles == SubtitleChoice::Files,
            languages: LanguageSource::Kept,
            unembedded_subtitles: self.unembedded_subtitles,
            chapters: chapters && self.chapters,
        }
    }

    /// The subtitles a video starts with: none when off, else the saved languages it has, else,
    /// with none saved, its own language. A saved language it lacks is not replaced (D50.3).
    #[must_use]
    pub fn subtitles_at_start(&self, offered: &[MediaSubtitle]) -> Vec<String> {
        match self.subtitles {
            SubtitleChoice::Off => Vec::new(),
            _ if self.subtitle_languages.is_empty() => own_language(offered),
            _ => preselected_subtitles(offered, &self.subtitle_languages, self.auto_subtitles),
        }
    }

    /// The subtitles switching on takes (D195): the saved languages the video has, else its own
    /// language, so on never has nothing selected while it offers any.
    #[must_use]
    pub fn subtitles_when_switched_on(&self, offered: &[MediaSubtitle]) -> Vec<String> {
        let saved = preselected_subtitles(offered, &self.subtitle_languages, self.auto_subtitles);
        if saved.is_empty() {
            own_language(offered)
        } else {
            saved
        }
    }
}

/// The subtitle of the video's own language: the auto-generated ones are in it, YouTube's `-orig`
/// naming it among several, and one written by people comes before them; else the first offered.
fn own_language(offered: &[MediaSubtitle]) -> Vec<String> {
    let own = offered
        .iter()
        .find(|s| s.auto && s.id.ends_with("-orig"))
        .or_else(|| offered.iter().find(|s| s.auto));
    let written =
        own.and_then(|own| in_language(offered.iter().filter(|s| !s.auto), &own.language));
    written
        .or(own)
        .or_else(|| offered.first())
        .map(|s| s.id.clone())
        .into_iter()
        .collect()
}

/// The audio quality to start from for `format`, whose audio is `audio`: none for a format
/// without a quality to pick; the offered quality nearest the saved one; none when the
/// downloaded audio fits as it is; otherwise the format's usual quality.
fn audio_kbps(
    format: OutputFormat,
    audio: Option<StreamAction>,
    saved: Option<u32>,
) -> Option<u32> {
    if let Some(wanted) = saved {
        return format.nearest_kbps(wanted);
    }
    if audio.is_some_and(|a| a != StreamAction::Encode) {
        return None;
    }
    format.default_kbps()
}

/// The subtitles to pick for the saved `languages`, each once: for each language its subtitles
/// written by people, or, when `auto` and it has none, its auto-generated ones. A language the
/// video does not have is skipped, never replaced by another.
fn preselected_subtitles(
    offered: &[MediaSubtitle],
    languages: &[String],
    auto: bool,
) -> Vec<String> {
    let mut picked: Vec<String> = Vec::new();
    for language in languages {
        let found = in_language(offered.iter().filter(|s| !s.auto), language).or_else(|| {
            if auto {
                in_language(offered.iter().filter(|s| s.auto), language)
            } else {
                None
            }
        });
        if let Some(found) = found
            && !picked.contains(&found.id)
        {
            picked.push(found.id.clone());
        }
    }
    picked
}

/// The first of `subtitles` in exactly `wanted` (`en-gb` takes `en-GB`), else the first in its
/// base language or a regional form of it (`en`, or `en-US` for `en`). Two regional forms
/// (`en-GB`, `en-US`) are not the same language.
fn in_language<'a>(
    subtitles: impl Iterator<Item = &'a MediaSubtitle> + Clone,
    wanted: &str,
) -> Option<&'a MediaSubtitle> {
    let code = |code: &str| code.to_ascii_lowercase().replace('_', "-");
    let want = code(wanted);
    let is_base_of = |base: &str, code: &str| code.split('-').next() == Some(base);
    subtitles
        .clone()
        .find(|s| code(&s.language) == want)
        .or_else(|| {
            subtitles.into_iter().find(|s| {
                let have = code(&s.language);
                is_base_of(&want, &have) || is_base_of(&have, &want)
            })
        })
}

/// A quality of `height`, or audio alone, offered as the original and as MKV (audio: MP3 and
/// Opus, the MP3 converted).
#[cfg(test)]
fn test_option(height: Option<u32>, audio_only: bool) -> MediaOption {
    use crate::app::OutputFit;
    let fit = |format: OutputFormat, audio: StreamAction| OutputFit {
        format,
        ext: "x".into(),
        video: if audio_only {
            StreamAction::None
        } else {
            StreamAction::Copy
        },
        audio,
        video_codec: None,
        audio_codec: None,
        audio_kbps: Some(160),
        lossless_source: false,
        size: None,
        embeds_subtitles: true,
        chapters: true,
    };
    let outputs = if audio_only {
        vec![
            fit(OutputFormat::Original, StreamAction::Copy),
            fit(OutputFormat::Mp3, StreamAction::Encode),
            fit(OutputFormat::Opus, StreamAction::Copy),
        ]
    } else {
        vec![
            fit(OutputFormat::Original, StreamAction::Copy),
            fit(OutputFormat::Mkv, StreamAction::Copy),
        ]
    };
    let quality = match (audio_only, height) {
        (true, _) => "Audio only".to_owned(),
        (false, Some(h)) => format!("{h}p"),
        (false, None) => "Best quality".to_owned(),
    };
    MediaOption {
        id: format!("q-{quality}"),
        label: quality.clone(),
        height,
        audio_only,
        size: None,
        needs_ffmpeg: false,
        quality,
        outputs,
    }
}

/// Subtitles as a page lists them: written by people first, then auto-generated ones.
#[cfg(test)]
fn test_subtitles() -> Vec<MediaSubtitle> {
    let subtitle = |id: &str, language: &str, auto: bool| MediaSubtitle {
        id: id.into(),
        language: language.into(),
        name: language.into(),
        auto,
    };
    vec![
        subtitle("en", "en-GB", false),
        subtitle("pt", "pt-BR", false),
        subtitle("auto:en", "en", true),
        subtitle("auto:bn", "bn", true),
        subtitle("auto:pt", "pt", true),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(saved: &MediaDefaults, options: &[MediaOption]) -> (String, Option<String>, bool) {
        let start = saved.start(options, &[], false);
        (start.selection.option_id, start.missing, start.asks)
    }

    fn saved(quality: VideoQuality, fallback: QualityFallback) -> MediaDefaults {
        MediaDefaults {
            quality,
            fallback,
            ask_each_time: false,
            ..MediaDefaults::default()
        }
    }

    fn offered(heights: &[u32]) -> Vec<MediaOption> {
        heights
            .iter()
            .map(|h| test_option(Some(*h), false))
            .chain([test_option(None, true)])
            .collect()
    }

    fn picks(id: &str, missing: Option<&str>, asks: bool) -> (String, Option<String>, bool) {
        (id.to_owned(), missing.map(str::to_owned), asks)
    }

    /// The saved resolution when offered; otherwise the closest lower, else the lowest.
    #[test]
    fn next_lower_takes_the_closest_lower_or_else_the_lowest() {
        let s = saved(VideoQuality::Height(1080), QualityFallback::Lower);
        assert_eq!(
            start(&s, &offered(&[2160, 1080, 720])),
            picks("q-1080p", None, false)
        );
        assert_eq!(
            start(&s, &offered(&[2160, 720, 480])),
            picks("q-720p", Some("1080p"), false)
        );
        assert_eq!(
            start(&s, &offered(&[2160, 1440])),
            picks("q-1440p", Some("1080p"), false)
        );
    }

    /// The closest higher, else the best: the user picked 1080p, the video goes up to 720p.
    #[test]
    fn next_higher_takes_the_closest_higher_or_else_the_best() {
        let s = saved(VideoQuality::Height(1080), QualityFallback::Higher);
        assert_eq!(
            start(&s, &offered(&[2160, 1440, 720])),
            picks("q-1440p", Some("1080p"), false)
        );
        assert_eq!(
            start(&s, &offered(&[720, 480])),
            picks("q-720p", Some("1080p"), false)
        );
    }

    /// Ask opens the window on the closest lower, and only when the resolution is missing.
    #[test]
    fn ask_opens_the_window_only_when_the_resolution_is_missing() {
        let s = saved(VideoQuality::Height(1080), QualityFallback::Ask);
        assert_eq!(
            start(&s, &offered(&[2160, 1080])),
            picks("q-1080p", None, false)
        );
        assert_eq!(
            start(&s, &offered(&[2160, 720])),
            picks("q-720p", Some("1080p"), true)
        );
        let each_time = MediaDefaults {
            ask_each_time: true,
            ..s
        };
        assert_eq!(
            start(&each_time, &offered(&[2160, 1080])),
            picks("q-1080p", None, true)
        );
    }

    /// Best and audio only never need a fallback, nor does a video that does not say its
    /// heights or that is audio alone.
    #[test]
    fn best_audio_and_heightless_videos_need_no_fallback() {
        let ask = |q| saved(q, QualityFallback::Ask);
        let options = offered(&[1080, 720]);
        assert_eq!(
            start(&ask(VideoQuality::Best), &options),
            picks("q-1080p", None, false)
        );
        assert_eq!(
            start(&ask(VideoQuality::AudioOnly), &options),
            picks("q-Audio only", None, false)
        );
        let heightless = vec![test_option(None, false), test_option(None, true)];
        assert_eq!(
            start(&ask(VideoQuality::Height(1080)), &heightless),
            picks("q-Best quality", None, false)
        );
        // A stream with no audio alone: audio only is missing, and asks.
        let videos = vec![test_option(Some(720), false)];
        assert_eq!(
            start(&ask(VideoQuality::AudioOnly), &videos),
            picks("q-720p", Some("Audio only"), true)
        );
    }

    /// Bengali: written by people first, else auto-generated, else nothing; never another
    /// language in its place.
    #[test]
    fn each_saved_language_takes_its_own_subtitles_or_none() {
        let offered = test_subtitles();
        let languages = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            preselected_subtitles(&offered, &languages(&["bn", "en", "fr"]), true),
            ["auto:bn", "en"]
        );
        assert_eq!(
            preselected_subtitles(&offered, &languages(&["bn", "en", "fr"]), false),
            ["en"]
        );
        assert_eq!(
            preselected_subtitles(&offered, &languages(&["pt-br", "pt"]), true),
            ["pt"]
        );
    }

    /// A code matches its base language either way round, and two regional forms of one language never match.
    #[test]
    fn a_language_matches_its_base_language_both_ways() {
        let subtitle = |id: &str, language: &str, auto: bool| MediaSubtitle {
            id: id.into(),
            language: language.into(),
            name: language.into(),
            auto,
        };
        let english = [subtitle("sub:en", "en", false)];
        let languages = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            preselected_subtitles(&english, &languages(&["en-us"]), true),
            ["sub:en"]
        );
        assert_eq!(
            preselected_subtitles(&english, &languages(&["EN_us"]), true),
            ["sub:en"]
        );
        let british = [subtitle("sub:en-GB", "en-GB", false)];
        assert_eq!(
            preselected_subtitles(&british, &languages(&["en_gb"]), true),
            ["sub:en-GB"]
        );
        assert_eq!(
            preselected_subtitles(&british, &languages(&["en-us"]), true),
            Vec::<String>::new()
        );
        let both = [
            subtitle("sub:en", "en", false),
            subtitle("sub:en-GB", "en-GB", false),
        ];
        assert_eq!(
            preselected_subtitles(&both, &languages(&["en-gb"]), true),
            ["sub:en-GB"],
            "the code itself before its base language"
        );
        assert_eq!(
            preselected_subtitles(&both, &languages(&["en", "en-gb"]), true),
            ["sub:en", "sub:en-GB"]
        );
        let chinese = [
            subtitle("sub:zh", "zh", false),
            subtitle("auto:zh-Hans-orig", "zh-Hans", true),
        ];
        assert_eq!(
            OutputDefaults::default().subtitles_when_switched_on(&chinese),
            ["sub:zh"],
            "written by people comes before the auto-generated original"
        );
    }

    /// Re-encoded audio starts from the format's usual quality, unless one was saved; audio kept as
    /// it is has none to pick.
    #[test]
    fn audio_starts_from_the_saved_or_usual_quality_only_when_it_is_encoded() {
        let audio = [test_option(None, true)];
        let saved = |format: OutputFormat, audio_kbps: Option<u32>| MediaDefaults {
            quality: VideoQuality::AudioOnly,
            ask_each_time: false,
            audio: OutputDefaults {
                format,
                audio_kbps,
                ..OutputDefaults::default()
            },
            ..MediaDefaults::default()
        };
        let kbps = |saved: &MediaDefaults| saved.start(&audio, &[], false).selection.audio_kbps;
        assert_eq!(kbps(&saved(OutputFormat::Mp3, None)), Some(192), "encoded");
        assert_eq!(
            kbps(&saved(OutputFormat::Mp3, Some(250))),
            Some(256),
            "nearest saved"
        );
        assert_eq!(
            kbps(&saved(OutputFormat::Opus, None)),
            None,
            "kept as it is"
        );
        assert_eq!(kbps(&saved(OutputFormat::Opus, Some(100))), Some(96));
        assert_eq!(
            kbps(&saved(OutputFormat::Original, Some(192))),
            None,
            "no choice"
        );
    }

    /// A page that offers nothing still starts a window, empty, which asks when the person said to.
    #[test]
    fn a_page_without_options_starts_empty() {
        for ask_each_time in [false, true] {
            let saved = MediaDefaults {
                ask_each_time,
                ..MediaDefaults::default()
            };
            let start = saved.start(&[], &test_subtitles(), true);
            assert_eq!(start.selection.option_id, "");
            assert_eq!(start.selection.subtitles, Vec::<String>::new());
            assert!(!start.selection.chapters);
            assert_eq!(start.missing, None);
            assert_eq!(start.asks, ask_each_time);
        }
    }

    /// Among several auto-generated subtitles the original one is the video's language, and only a
    /// written one in that language comes before it.
    #[test]
    fn the_videos_own_language_is_its_original_auto_subtitle() {
        let subtitle = |id: &str, language: &str, auto: bool| MediaSubtitle {
            id: id.into(),
            language: language.into(),
            name: language.into(),
            auto,
        };
        let offered = [
            subtitle("sub:de", "de", false),
            subtitle("auto:en", "en", true),
            subtitle("auto:fr-orig", "fr", true),
            subtitle("auto:es", "es", true),
        ];
        assert_eq!(own_language(&offered), ["auto:fr-orig"]);
        let mut with_french = offered.to_vec();
        with_french.push(subtitle("sub:fr", "fr", false));
        assert_eq!(own_language(&with_french), ["sub:fr"]);
        let no_original = [
            subtitle("auto:en", "en", true),
            subtitle("auto:es", "es", true),
        ];
        assert_eq!(own_language(&no_original), ["auto:en"]);
    }

    /// Off takes nothing whatever is saved; on takes the saved languages the video has, and only
    /// with none saved its own language: a saved language it lacks is not replaced.
    #[test]
    fn a_video_starts_with_what_the_saved_choice_says() {
        let offered = test_subtitles();
        let mut saved = OutputDefaults {
            subtitle_languages: vec!["bn".to_owned()],
            ..OutputDefaults::default()
        };
        assert_eq!(saved.subtitles_at_start(&offered), Vec::<String>::new());
        saved.subtitles = SubtitleChoice::Inside;
        assert_eq!(saved.subtitles_at_start(&offered), ["auto:bn"]);
        saved.subtitle_languages = vec!["fr".to_owned()];
        assert_eq!(saved.subtitles_at_start(&offered), Vec::<String>::new());
        saved.subtitle_languages = Vec::new();
        assert_eq!(saved.subtitles_at_start(&offered), ["en"]);
    }

    /// The saved language, else the video's own: written by people if it has that, else the
    /// auto-generated one, else whatever comes first.
    #[test]
    fn switching_on_always_selects_something_a_video_offers() {
        let subtitle = |id: &str, language: &str, auto: bool| MediaSubtitle {
            id: id.into(),
            language: language.into(),
            name: language.into(),
            auto,
        };
        let saved = OutputDefaults {
            subtitle_languages: vec!["pt".to_owned()],
            ..OutputDefaults::default()
        };
        let subtitles = test_subtitles();
        assert_eq!(saved.subtitles_when_switched_on(&subtitles), ["pt"]);
        let missing = OutputDefaults {
            subtitles: SubtitleChoice::Inside,
            subtitle_languages: vec!["fr".to_owned()],
            ..saved
        };
        assert_eq!(missing.subtitles_at_start(&subtitles), Vec::<String>::new());
        assert_eq!(missing.subtitles_when_switched_on(&subtitles), ["en"]);

        let own = |offered: &[MediaSubtitle]| {
            OutputDefaults::default().subtitles_when_switched_on(offered)
        };
        let spoken = [
            subtitle("auto:bn", "bn", true),
            subtitle("auto:en-orig", "en", true),
        ];
        assert_eq!(own(&spoken), ["auto:en-orig"]);
        let with_written = [subtitle("sub:en", "en-GB", false), spoken[1].clone()];
        assert_eq!(own(&with_written), ["sub:en"]);
        assert_eq!(own(&[subtitle("sub:fr", "fr", false)]), ["sub:fr"]);
        assert_eq!(own(&[]), Vec::<String>::new());
    }

    /// The saved format when the quality offers it, else the original; the nearest audio
    /// quality; chapters only when the video has them.
    #[test]
    fn the_saved_format_and_audio_quality_are_kept_when_offered() {
        let mut s = MediaDefaults::default();
        s.video.format = OutputFormat::Mp4;
        s.video.chapters = true;
        s.audio.format = OutputFormat::Mp3;
        s.audio.audio_kbps = Some(200);
        let options = offered(&[1080]);
        let video = s.start(&options, &[], true).selection;
        assert_eq!(
            (video.output, video.chapters),
            (OutputFormat::Original, true)
        );
        assert!(!s.start(&options, &[], false).selection.chapters);
        s.video.subtitles = SubtitleChoice::Files;
        assert!(
            s.start(&options, &test_subtitles(), true)
                .selection
                .subtitle_files
        );
        s.quality = VideoQuality::AudioOnly;
        let audio = s.start(&options, &[], false).selection;
        assert!(!audio.subtitle_files, "audio has saved choices of its own");
        assert_eq!(
            (audio.output, audio.audio_kbps),
            (OutputFormat::Mp3, Some(192))
        );
        // Opus copies the audio as it is, so no quality is picked unless one was saved.
        s.audio.format = OutputFormat::Opus;
        s.audio.audio_kbps = None;
        assert_eq!(s.start(&options, &[], false).selection.audio_kbps, None);
    }
}
