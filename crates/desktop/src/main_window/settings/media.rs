//! Media: the media add-on, whether a pick in the quality window is kept (D200), the resolution
//! and what to do when a video lacks it, and what videos and audio alone are saved as. Whether
//! a video asks first sits on Notifications (D262).

use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::setting::{SettingField, SettingGroup, SettingItem, SettingPage};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::{App, Axis, Entity, IntoElement as _, SharedString, Styled as _, px};
use wirecatch_protocol::app::{
    AddonId, AddonInfo, AppSettings, AppSettingsPatch, MediaDefaultsPatch, OutputDefaultsPatch,
    OutputFormat, QualityFallback, SubtitleChoice, UnembeddedSubtitles, Update, VideoQuality,
};
use wirecatch_protocol::extension::ExtensionSettingsPatch;
use wirecatch_protocol::languages::LANGUAGES;
use wirecatch_shell::host;

use super::choices::{LANGUAGE_WIDTH, Options, named, picker, picker_width, state_key};
use super::{Pickers, Typing, change, choice, current, list_field, switch};
use crate::download_windows::media_output::subtitle_toggle;
use crate::library::Library;
use crate::text::{ASK_EACH_VIDEO, AUDIO_FORMATS, REMEMBER_CHOICES, VIDEO_FORMATS};
use crate::ui::picker::{Choice, SearchSelect};

const QUALITIES: &[(VideoQuality, &str)] = &[
    (VideoQuality::Best, "Best available"),
    (VideoQuality::Height(2160), "2160p"),
    (VideoQuality::Height(1440), "1440p"),
    (VideoQuality::Height(1080), "1080p"),
    (VideoQuality::Height(720), "720p"),
    (VideoQuality::Height(480), "480p"),
    (VideoQuality::Height(360), "360p"),
    (VideoQuality::AudioOnly, "Audio only"),
];
const FALLBACKS: &[(QualityFallback, &str)] = &[
    (QualityFallback::Lower, "Next lower"),
    (QualityFallback::Higher, "Next higher"),
    (QualityFallback::Ask, "Ask me"),
];
const UNEMBEDDED: &[(UnembeddedSubtitles, &str)] = &[
    (UnembeddedSubtitles::Files, "Save them as separate files"),
    (UnembeddedSubtitles::Skip, "Leave them out"),
];
const NEEDS_ADDON: &str = "Install the media add-on above to use these settings.";
const SUBTITLE_LANGUAGES_HELP: &str = "The creator's subtitles, or auto-generated ones if allowed. Languages a video doesn't have are skipped. With none chosen, the video's own language is used.";

pub(super) fn page(pickers: Pickers<'_>, cx: &App) -> SettingPage {
    let library = pickers.library;
    let ready = addon_ready(&library.read(cx).addons);
    let video = needing_addon("Video", video(pickers, cx), ready);
    SettingPage::new(super::Page::Media.title())
        .resettable(false)
        .groups([
            SettingGroup::new()
                .title("Add-on")
                .item(super::addon::item(library, AddonId::Media)),
            if ready {
                video
            } else {
                video.description(NEEDS_ADDON)
            },
            needing_addon("Video subtitles", video_subtitles(pickers, cx), ready),
            needing_addon("Audio", audio(pickers, cx), ready),
        ])
}

/// Whether the media add-on works; true until the add-ons are known, so the page does not open
/// dimmed for a moment.
fn addon_ready(addons: &[AddonInfo]) -> bool {
    addons
        .iter()
        .find(|addon| addon.id == AddonId::Media)
        .is_none_or(|addon| addon.usable)
}

/// `items` under `title`, dimmed and locked until the add-on works.
fn needing_addon(title: &'static str, items: Vec<SettingItem>, ready: bool) -> SettingGroup {
    SettingGroup::new()
        .title(title)
        .items(items.into_iter().map(|item| item.disabled(!ready)))
}

fn media(patch: MediaDefaultsPatch) -> AppSettingsPatch {
    AppSettingsPatch {
        media: Some(patch),
        ..AppSettingsPatch::default()
    }
}

fn video_patch(patch: OutputDefaultsPatch) -> AppSettingsPatch {
    media(MediaDefaultsPatch {
        video: Some(patch),
        ..MediaDefaultsPatch::default()
    })
}

fn audio_patch(patch: OutputDefaultsPatch) -> AppSettingsPatch {
    media(MediaDefaultsPatch {
        audio: Some(patch),
        ..MediaDefaultsPatch::default()
    })
}

/// Every quality to offer, with the saved one when the list does not hold it: the quality window
/// saves any height a video has.
fn quality_options(saved: VideoQuality) -> Vec<Choice<VideoQuality>> {
    let mut options = named(QUALITIES);
    if let VideoQuality::Height(height) = saved
        && !options.iter().any(|choice| choice.value == saved)
    {
        let place = options
            .iter()
            .take_while(|choice| {
                matches!(choice.value, VideoQuality::Best)
                    || matches!(choice.value, VideoQuality::Height(other) if other > height)
            })
            .count();
        options.insert(
            place,
            Choice {
                value: saved,
                title: format!("{height}p").into(),
            },
        );
    }
    options
}

fn quality_field(pickers: Pickers<'_>) -> SettingItem {
    picker(
        "resolution",
        "Resolution",
        pickers,
        None,
        |library| {
            let saved = library
                .settings
                .as_ref()
                .map_or(VideoQuality::Best, |s| s.media.quality);
            Options::new(quality_options(saved), Some(saved))
        },
        |_, quality, cx| {
            change(
                media(MediaDefaultsPatch {
                    quality: Some(quality),
                    ..MediaDefaultsPatch::default()
                }),
                cx,
            );
        },
    )
}

/// "Ask before each video", for the page about what happens when downloads start (D262).
/// Dimmed like the other video settings while the media add-on does not work (D259.1).
pub(super) fn ask_each_video(library: &Entity<Library>, cx: &App) -> SettingItem {
    let ready = addon_ready(&library.read(cx).addons);
    SettingItem::new(
        ASK_EACH_VIDEO,
        switch(library, |s| s.media.ask_each_time, |on| {
            media(MediaDefaultsPatch {
                ask_each_time: Some(on),
                ..MediaDefaultsPatch::default()
            })
        }),
    )
    .description(if ready {
        "Opens the quality window for each video, to pick its quality and format. Off, videos start at once with the choices in Settings, Media."
    } else {
        "Used once the media add-on is installed, from Settings, Media."
    })
    .disabled(!ready)
    .keywords(["ask", "quality window", "prompt", "video"])
}

fn video(pickers: Pickers<'_>, cx: &App) -> Vec<SettingItem> {
    let library = pickers.library;
    let by_height = current(
        library,
        cx,
        |s| matches!(s.media.quality, VideoQuality::Height(_)),
        false,
    );
    let mut items = vec![
        SettingItem::new(
            REMEMBER_CHOICES,
            switch(library, |s| s.media.remember_choices, |on| {
                media(MediaDefaultsPatch {
                    remember_choices: Some(on),
                    ..MediaDefaultsPatch::default()
                })
            }),
        )
        .description("Saves your quality window picks as the settings below. Off, they apply to that video only.")
        .keywords(["remember", "save", "last", "quality window"]),
        quality_field(pickers)
            .description(format!("Used when {} doesn't ask, and chosen first in the quality window. Audio-only downloads use the audio settings.", host::CHANNEL.name()))
            .keywords(["quality", "1080p", "4k", "720p", "best"]),
    ];
    if by_height {
        items.push(fallback(pickers));
    }
    items.extend([
        choice(
            "video-format",
            "Save videos as",
            pickers,
            VIDEO_FORMATS,
            |s| s.media.video.format,
            |format| {
                video_patch(OutputDefaultsPatch {
                    format: Some(format),
                    ..OutputDefaultsPatch::default()
                })
            },
        )
        .description("Original keeps the site's format. Other formats convert only when needed.")
        .keywords(["format", "mp4", "mkv", "webm", "convert"]),
        SettingItem::new(
            "Add chapters",
            switch(
                library,
                |s| s.media.video.chapters,
                |on| {
                    video_patch(OutputDefaultsPatch {
                        chapters: Some(on),
                        ..OutputDefaultsPatch::default()
                    })
                },
            ),
        )
        .description(
            "Adds a video's chapters to MP4, MKV and WebM files, so players can jump between them.",
        )
        .keywords(["chapters"]),
        video_sites(library),
    ]);
    items
}

/// What is picked when a video lacks the saved resolution.
fn fallback(pickers: Pickers<'_>) -> SettingItem {
    choice(
        "resolution-fallback",
        "If a video doesn't offer that resolution",
        pickers,
        FALLBACKS,
        |s| s.media.fallback,
        |fallback| {
            media(MediaDefaultsPatch {
                fallback: Some(fallback),
                ..MediaDefaultsPatch::default()
            })
        },
    )
    .description("Take the next lower or next higher resolution, or ask with the quality window.")
    .keywords(["fallback", "lower", "higher"])
}

/// Sites whose pages are read for video, besides those that work already.
fn video_sites(library: &Entity<Library>) -> SettingItem {
    let label = "Additional video sites";
    let sites = {
        let library = library.clone();
        SettingField::render(move |options, window, cx| {
            list_field(
                "video-sites".into(),
                &current(
                    &library,
                    cx,
                    |s| s.extension.video_sites.clone(),
                    Vec::new(),
                ),
                Typing::Lines,
                "example.com",
                |sites, cx| {
                    change(
                        AppSettingsPatch {
                            extension: Some(ExtensionSettingsPatch {
                                video_sites: Some(sites),
                                ..ExtensionSettingsPatch::default()
                            }),
                            ..AppSettingsPatch::default()
                        },
                        cx,
                    );
                },
                window,
                cx,
            )
            .aria_label(label)
            .disabled(options.is_disabled())
        })
    };
    SettingItem::new(label, sites)
                .layout(Axis::Vertical)
                .description(format!("{} also looks for video on pages from these sites. YouTube, Vimeo, TikTok and many others work already. One per line.", host::CHANNEL.name()))
                .keywords(["sites", "video", "pages"])
}

/// The subtitle control the quality window has, showing what `read` comes to (D195).
fn subtitle_field(
    library: &Entity<Library>,
    id: &'static str,
    holds: bool,
    read: fn(&AppSettings) -> SubtitleChoice,
    patch: fn(SubtitleChoice) -> AppSettingsPatch,
) -> SettingField<SharedString> {
    let library = library.clone();
    SettingField::render(move |options, _, cx| {
        let shown = current(&library, cx, read, SubtitleChoice::Off);
        subtitle_toggle(
            id,
            shown,
            holds,
            move |pick, _, cx| change(patch(*pick), cx),
            cx,
        )
        .with_size(options.size())
        .disabled(options.is_disabled())
        .into_any_element()
    })
}

/// Which subtitle languages to take.
fn languages_item(
    pickers: Pickers<'_>,
    key: &'static str,
    read: fn(&AppSettings) -> Vec<String>,
    patch: fn(Vec<String>) -> AppSettingsPatch,
) -> SettingItem {
    SettingItem::new(
        "Subtitle languages",
        languages(pickers.library, key, read, patch),
    )
    .layout(pickers.subtitles)
    .description(SUBTITLE_LANGUAGES_HELP)
    .keywords(["subtitles", "captions", "languages"])
}

fn auto_subtitles_item(
    library: &Entity<Library>,
    read: fn(&AppSettings) -> bool,
    patch: fn(bool) -> AppSettingsPatch,
) -> SettingItem {
    SettingItem::new("Use auto-generated subtitles", switch(library, read, patch))
        .description("Used when a language has no subtitles written by people.")
        .keywords(["subtitles", "captions", "auto"])
}

/// How a video keeps its subtitles, then what only applies when it keeps them.
fn video_subtitles(pickers: Pickers<'_>, cx: &App) -> Vec<SettingItem> {
    let library = pickers.library;
    let choice_now = current(
        library,
        cx,
        |s| s.media.video.subtitles,
        SubtitleChoice::Off,
    );
    let mut items = vec![
        SettingItem::new(
            "Subtitles",
            subtitle_field(
                library,
                "video-subtitles",
                true,
                |s| s.media.video.subtitles,
                |subtitles| {
                    video_patch(OutputDefaultsPatch {
                        subtitles: Some(subtitles),
                        ..OutputDefaultsPatch::default()
                    })
                },
            ),
        )
        .layout(pickers.subtitles)
        .description("In the video file, where players show them, or as .srt files next to it.")
        .keywords(["subtitles", "captions", "srt", "embed", "off"]),
    ];
    if choice_now == SubtitleChoice::Off {
        return items;
    }
    items.extend([
        languages_item(
            pickers,
            "video-languages",
            |s| s.media.video.subtitle_languages.clone(),
            |languages| {
                video_patch(OutputDefaultsPatch {
                    subtitle_languages: Some(languages),
                    ..OutputDefaultsPatch::default()
                })
            },
        ),
        auto_subtitles_item(
            library,
            |s| s.media.video.auto_subtitles,
            |on| {
                video_patch(OutputDefaultsPatch {
                    auto_subtitles: Some(on),
                    ..OutputDefaultsPatch::default()
                })
            },
        ),
    ]);
    // Asked only while subtitles go inside the video (D93).
    if choice_now == SubtitleChoice::Inside {
        items.push(
            choice(
                "unembedded-subtitles",
                "If the format can't hold subtitles",
                pickers,
                UNEMBEDDED,
                |s| s.media.video.unembedded_subtitles,
                |when| {
                    video_patch(OutputDefaultsPatch {
                        unembedded_subtitles: Some(when),
                        ..OutputDefaultsPatch::default()
                    })
                },
            )
            .description("MP4, MKV and WebM hold subtitles. Original keeps the site's file as it is, which may not, and audio files hold none.")
            .keywords(["subtitles", "srt"]),
        );
    }
    items
}

fn audio(pickers: Pickers<'_>, cx: &App) -> Vec<SettingItem> {
    let library = pickers.library;
    let format = current(
        library,
        cx,
        |s| s.media.audio.format,
        OutputFormat::Original,
    );
    let mut items = vec![
        audio_format(pickers)
            .description("Downloaded audio is converted to this format. MP3, M4A and FLAC files include the title, artist and cover art.")
            .keywords(["audio", "music", "mp3", "m4a", "opus", "flac", "wav"]),
    ];
    if !format.kbps_choices().is_empty() {
        items.push(
            audio_quality(pickers)
                .description("Higher bit rates sound better and make larger files.")
                .keywords(["bitrate", "kbps", "quality"]),
        );
    }
    audio_subtitles(&mut items, pickers, cx);
    items.push(
        SettingItem::new(
            "Add chapters",
            switch(
                library,
                |s| s.media.audio.chapters,
                |on| {
                    audio_patch(OutputDefaultsPatch {
                        chapters: Some(on),
                        ..OutputDefaultsPatch::default()
                    })
                },
            ),
        )
        .description("Adds the video's chapters to M4A files.")
        .keywords(["chapters"]),
    );
    items
}

/// How audio keeps its subtitles, then what only applies when it keeps them.
fn audio_subtitles(items: &mut Vec<SettingItem>, pickers: Pickers<'_>, cx: &App) {
    let library = pickers.library;
    let on = current(
        library,
        cx,
        |s| audio_subtitles_shown(s) != SubtitleChoice::Off,
        false,
    );
    items.push(
        SettingItem::new(
            "Subtitles",
            subtitle_field(
                library,
                "audio-subtitles",
                false,
                audio_subtitles_shown,
                |subtitles| {
                    audio_patch(OutputDefaultsPatch {
                        subtitles: Some(subtitles),
                        ..OutputDefaultsPatch::default()
                    })
                },
            ),
        )
        .layout(pickers.subtitles)
        .description(
            "Audio files cannot hold subtitles, so they are saved as .srt files next to the file.",
        )
        .keywords(["subtitles", "captions", "srt", "off"]),
    );
    if on {
        items.extend([
            languages_item(
                pickers,
                "audio-languages",
                |s| s.media.audio.subtitle_languages.clone(),
                |languages| {
                    audio_patch(OutputDefaultsPatch {
                        subtitle_languages: Some(languages),
                        ..OutputDefaultsPatch::default()
                    })
                },
            ),
            auto_subtitles_item(
                library,
                |s| s.media.audio.auto_subtitles,
                |on| {
                    audio_patch(OutputDefaultsPatch {
                        auto_subtitles: Some(on),
                        ..OutputDefaultsPatch::default()
                    })
                },
            ),
        ]);
    }
}

/// What the saved audio choice comes to: no audio format holds subtitles.
fn audio_subtitles_shown(settings: &AppSettings) -> SubtitleChoice {
    let audio = &settings.media.audio;
    audio.subtitles.in_format(false, audio.unembedded_subtitles)
}

/// The audio format; a new one keeps the bit rate nearest the one chosen, when it has a choice.
fn audio_format(pickers: Pickers<'_>) -> SettingItem {
    picker(
        "audio-format",
        "Save audio as",
        pickers,
        None,
        |library| {
            let saved = library
                .settings
                .as_ref()
                .map_or(OutputFormat::Original, |s| s.media.audio.format);
            Options::new(named(AUDIO_FORMATS), Some(saved))
        },
        |library, format, cx| {
            let kept = current(library, cx, |s| s.media.audio.audio_kbps, None);
            change(
                audio_patch(OutputDefaultsPatch {
                    format: Some(format),
                    audio_kbps: Update::Set(kbps_for(format, kept)),
                    ..OutputDefaultsPatch::default()
                }),
                cx,
            );
        },
    )
}

/// The bit rates the selected format offers, after its usual one.
fn audio_quality(pickers: Pickers<'_>) -> SettingItem {
    picker(
        "audio-quality",
        "Audio quality",
        pickers,
        None,
        |library| {
            let audio = library.settings.as_ref().map(|s| &s.media.audio);
            let format = audio.map_or(OutputFormat::Original, |a| a.format);
            audio_rates(format, audio.and_then(|a| a.audio_kbps))
        },
        |_, kbps, cx| {
            change(
                audio_patch(OutputDefaultsPatch {
                    audio_kbps: Update::Set(kbps),
                    ..OutputDefaultsPatch::default()
                }),
                cx,
            );
        },
    )
}

fn audio_rates(format: OutputFormat, saved: Option<u32>) -> Options<Option<u32>> {
    let mut items = vec![Choice {
        title: "Usual quality".into(),
        value: None,
    }];
    items.extend(format.kbps_choices().iter().map(|kbps| Choice {
        title: format!("{kbps} kbps").into(),
        value: Some(*kbps),
    }));
    let mut rates = Options::new(items, Some(saved));
    // Imported settings can hold a rate that this format does not offer.
    if let Some(rate) = saved
        && !format.kbps_choices().contains(&rate)
    {
        rates.fallback = format!("{rate} kbps").into();
    }
    rates
}

/// The bit rate to keep when the audio format becomes `format`: the one nearest `kbps` when the
/// format has a choice, else the format's usual one.
fn kbps_for(format: OutputFormat, kbps: Option<u32>) -> Option<u32> {
    format.nearest_kbps(kbps?)
}

/// A language to pick subtitles in, found by its name, its code or another name.
#[derive(Clone)]
struct LanguageChoice {
    title: SharedString,
    code: String,
    also_called: Option<&'static str>,
}

impl SearchableListItem for LanguageChoice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.code
    }

    fn matches(&self, query: &str) -> bool {
        let query = query.to_lowercase();
        self.title.to_lowercase().contains(&query)
            || self
                .also_called
                .is_some_and(|names| names.to_lowercase().contains(&query))
    }
}

/// Every language, by name with its code, and a code saved earlier that the list lacks.
fn language_choices(saved: &[String]) -> Vec<LanguageChoice> {
    let mut choices: Vec<LanguageChoice> = LANGUAGES
        .iter()
        .map(|language| LanguageChoice {
            title: format!("{} ({})", language.name, language.code).into(),
            code: language.code.to_owned(),
            also_called: language.also_called,
        })
        .collect();
    for code in saved {
        if !LANGUAGES.iter().any(|language| language.code == code) {
            choices.push(LanguageChoice {
                title: format!("{code} ({code})").into(),
                code: code.clone(),
                also_called: None,
            });
        }
    }
    choices.sort_by(|a, b| a.title.cmp(&b.title));
    choices
}

/// Subtitle languages, picked from a searchable list; each change is saved as it is made.
fn languages(
    library: &Entity<Library>,
    key: &'static str,
    read: fn(&AppSettings) -> Vec<String>,
    patch: fn(Vec<String>) -> AppSettingsPatch,
) -> SettingField<SharedString> {
    let library = library.clone();
    SettingField::render(move |options, window, cx| {
        let saved = current(&library, cx, read, Vec::new());
        let picker = window.use_keyed_state(state_key(key, options), cx, |window, cx| {
            let picker = SearchSelect::multiple(
                language_choices(&saved),
                &saved,
                "Search languages",
                window,
                cx,
            );
            picker
                .on_change(cx, move |_, codes, cx| change(patch(codes.to_vec()), cx))
                .detach();
            (picker, saved.clone())
        });
        // A redraw before a save lands must not roll back the pick. An import may also
        // introduce a language code that was not in the list when the field opened.
        if picker.read(cx).1 != saved {
            picker.update(cx, |(picker, last), cx| {
                if picker.state.read(cx).selected_values() != saved {
                    picker.state.update(cx, |state, cx| {
                        state.set_items(language_choices(&saved).into(), window, cx);
                        state.set_selected_values(&saved, window, cx);
                    });
                }
                *last = saved;
            });
        }
        picker
            .read(cx)
            .0
            .field()
            .with_size(options.size())
            .disabled(options.is_disabled())
            .placeholder("The video's language")
            .w(picker_width(options, px(LANGUAGE_WIDTH)))
    })
}

#[cfg(test)]
mod tests {
    use wirecatch_protocol::app::AddonState;

    use super::*;

    #[test]
    fn a_saved_height_the_list_lacks_shows_as_itself_in_height_order() {
        let saved = VideoQuality::Height(1200);
        let options = quality_options(saved);
        let place = options.iter().position(|choice| choice.value == saved);
        assert_eq!(place, Some(3));
        assert_eq!(options[3].title.as_ref(), "1200p");
        assert_eq!(options.len(), QUALITIES.len() + 1);
    }

    #[test]
    fn the_video_settings_wait_only_for_an_add_on_that_does_not_work() {
        let media = |usable| AddonInfo {
            id: AddonId::Media,
            name: "Media add-on".to_owned(),
            description: String::new(),
            state: AddonState::NotInstalled,
            usable,
            installed_version: None,
            latest_version: None,
            size: None,
            note: None,
        };
        assert!(addon_ready(&[]));
        assert!(addon_ready(&[media(true)]));
        assert!(!addon_ready(&[media(false)]));
    }

    #[test]
    fn a_listed_quality_adds_nothing() {
        for &(quality, _) in QUALITIES {
            assert_eq!(quality_options(quality).len(), QUALITIES.len());
        }
    }

    #[test]
    fn the_menus_offer_only_formats_that_save_their_kind() {
        assert!(VIDEO_FORMATS.iter().all(|(format, _)| format.saves_video()));
        assert!(AUDIO_FORMATS.iter().all(|(format, _)| format.saves_audio()));
    }

    #[test]
    fn an_imported_bit_rate_is_shown_without_offering_it_as_a_preset() {
        let rates = audio_rates(OutputFormat::Mp3, Some(200));
        assert_eq!(rates.fallback.as_ref(), "200 kbps");
        assert_eq!(rates.saved, Some(Some(200)));
        assert!(!rates.items.iter().any(|row| row.value == Some(200)));
    }

    #[test]
    fn a_new_audio_format_keeps_the_nearest_bit_rate() {
        assert_eq!(kbps_for(OutputFormat::Opus, Some(320)), Some(192));
        assert_eq!(kbps_for(OutputFormat::M4a, Some(160)), Some(128));
        assert_eq!(kbps_for(OutputFormat::Flac, Some(320)), None);
        assert_eq!(kbps_for(OutputFormat::Mp3, None), None);
    }
}
