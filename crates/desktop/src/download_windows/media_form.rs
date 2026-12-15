//! The quality window's form: quality, format, subtitles, chapters and where the file goes.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, Entity, EventEmitter, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, px,
};
use wirecatch_protocol::app::{
    AddonId, AddonInfo, AddonState, Category, MediaChoice, MediaOption, MediaSelection,
    OutputDefaults, OutputFormat, StreamAction, SubtitleChoice,
};
use wirecatch_protocol::{DownloadId, QuestionId, QueueId};
use wirecatch_shell::activity::format_bytes;
use wirecatch_shell::{api, host};

use super::destination::{ProposedFolder, destination_queue, earlier_chip, queue_badge_picker};
use super::media_output::{
    OutputChoice, conversion_note, fit_for, format_label, holds_subtitles, kbps_for, quality_notes,
    shown_subtitles, size_for, subtitle_reason, subtitle_toggle, video_length,
};
use super::proposed_name::ProposedName;
use crate::backend::Backend;
use crate::library::Library;
use crate::text;
use crate::ui::picker::{Choice, Multi, SearchSelect, Single};
use crate::ui::{Control, FormSized as _, Role, Typed as _};

const LABEL_WIDTH: f32 = 64.;
/// How far the notes under a control sit in: the label and the gap after it.
const NOTE_INSET: f32 = 72.;
const BEST_TINT: f32 = 0.14;

/// What the person decided.
pub enum MediaAnswer {
    Cancel,
    Choose(Box<MediaSelection>),
}

/// A quality, with its size and whether it is the best one on the right.
#[derive(Clone)]
struct Quality {
    id: String,
    title: SharedString,
    best: bool,
    size: Option<String>,
    accent: Hsla,
    muted: Hsla,
}

impl Quality {
    fn row(&self, title: impl IntoElement) -> AnyElement {
        h_flex()
            .w_full()
            .gap_2()
            .child(div().flex_1().min_w_0().truncate().child(title))
            .when(self.best, |row| {
                row.child(
                    div()
                        .px_1p5()
                        .rounded(px(4.))
                        .text_xs()
                        .bg(self.accent.opacity(BEST_TINT))
                        .text_color(self.accent)
                        .child("Best"),
                )
            })
            .children(
                self.size
                    .clone()
                    .map(|size| div().text_xs().text_color(self.muted).child(size)),
            )
            .into_any_element()
    }
}

impl SearchableListItem for Quality {
    type Value = String;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn display_title(&self) -> Option<AnyElement> {
        Some(self.row(self.title.clone()))
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.row(self.title.clone())
    }

    fn render_highlighted(
        &self,
        query: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        self.row(self.title.render_highlighted(query, window, cx))
    }

    fn value(&self) -> &String {
        &self.id
    }
}

pub struct MediaForm {
    library: Entity<Library>,
    choice: MediaChoice,
    option_id: String,
    output: OutputChoice,
    /// The name without its extension, which comes from the format chosen.
    file_name: ProposedName,
    folder: Option<String>,
    /// Where audio only goes when its type decides: the question names only the video's folder.
    audio_folder: Option<String>,
    /// The queue picked; `None` is Automatic.
    queue: Option<QueueId>,
    /// The selects list what the quality and format offer: they are rebuilt on the next draw.
    stale: bool,
    /// An answer is on its way.
    pub busy: bool,
    /// The download already in the list for this video.
    pub earlier: Option<DownloadId>,
    /// A quality that needs the media add-on: it is sent once the add-on is in.
    awaiting_addon: Option<MediaSelection>,
    /// The add-on's state when the install was asked for, until the install is seen to start: a change to the list before then says nothing about it.
    addon_before: Option<AddonState>,
    /// Why the last install asked for here did not work.
    install_problem: Option<String>,
    quality: Single<Quality>,
    format: Single<Choice<OutputFormat>>,
    kbps: Single<Choice<Option<u32>>>,
    subtitles: Multi<Choice<String>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<MediaAnswer> for MediaForm {}

impl MediaForm {
    pub fn new(
        choice: MediaChoice,
        library: Entity<Library>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let output = OutputChoice::proposed(&choice.start, &choice.subtitles);
        let option_id = choice.start.option_id.clone();

        let quality = SearchSelect::single(Vec::new(), None, Some("Search qualities"), window, cx);
        let format = SearchSelect::single(Vec::new(), None, None, window, cx);
        let kbps = SearchSelect::single(Vec::new(), None, None, window, cx);
        let subtitles = subtitle_picker(&choice, &output, window, cx);
        let audio_folder = Backend::now(cx).0.and_then(|manager| {
            let folder = manager.type_folder(Category::Audio).ok()?;
            Some(folder.to_string_lossy().into_owned())
        });

        let file_name =
            ProposedName::holding(wirecatch_media::file_stem(&choice.title), window, cx);
        let mut subscriptions = follow_pickers(&quality, &format, &kbps, &subtitles, cx);
        subscriptions.push(cx.observe(&library, |form, _, cx| form.addon_moved(cx)));

        Self {
            library,
            choice,
            option_id,
            output,
            file_name,
            folder: None,
            audio_folder,
            queue: None,
            stale: true,
            busy: false,
            earlier: None,
            awaiting_addon: None,
            addon_before: None,
            install_problem: None,
            quality,
            format,
            kbps,
            subtitles,
            _subscriptions: subscriptions,
        }
    }

    pub fn question(&self) -> QuestionId {
        self.choice.id
    }

    fn picked(&self) -> Option<&MediaOption> {
        self.choice
            .options
            .iter()
            .find(|option| option.id == self.option_id)
    }

    /// Another quality: switching between video and audio only starts from that kind's choices.
    fn pick_quality(&mut self, id: String, cx: &mut Context<'_, Self>) {
        if id == self.option_id {
            return;
        }
        let was_audio = self.picked().map(|option| option.audio_only);
        self.option_id = id;
        let Some(now) = self.picked().cloned() else {
            return;
        };
        if was_audio == Some(now.audio_only) {
            if fit_for(&now, self.output.format).is_none() {
                self.output.format = OutputFormat::Original;
            }
            self.output.kbps = kbps_for(
                fit_for(&now, self.output.format),
                self.output.format,
                self.output.kbps,
            );
        } else {
            let library = self.library.read(cx);
            let media = library.settings.as_ref().map(|settings| &settings.media);
            let defaults = media.map(|media| {
                if now.audio_only {
                    &media.audio
                } else {
                    &media.video
                }
            });
            self.output = self.output.switched(&now, &self.choice, defaults);
        }
        self.stale = true;
        cx.notify();
    }

    fn pick_format(&mut self, format: OutputFormat, cx: &mut Context<'_, Self>) {
        if format == self.output.format {
            return;
        }
        let saved = self
            .library
            .read(cx)
            .settings
            .as_ref()
            .and_then(|settings| {
                let media = &settings.media;
                let audio_only = self.picked().is_some_and(|option| option.audio_only);
                (if audio_only {
                    &media.audio
                } else {
                    &media.video
                })
                .audio_kbps
            });
        let fit = self.picked().and_then(|option| fit_for(option, format));
        self.output.kbps = kbps_for(fit, format, self.output.kbps.or(saved));
        self.output.format = format;
        self.stale = true;
        cx.notify();
    }

    /// Lists what the picked quality and format offer, with what is picked selected.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if !self.stale {
            return;
        }
        self.stale = false;
        let theme = cx.theme();
        let (accent, muted) = (theme.primary, theme.muted_foreground);
        let qualities: Vec<Quality> = self
            .choice
            .options
            .iter()
            .enumerate()
            .map(|(index, option)| {
                let shown = if fit_for(option, self.output.format).is_some() {
                    self.output.format
                } else {
                    OutputFormat::Original
                };
                let kbps = self.output.kbps.filter(|_| option.id == self.option_id);
                Quality {
                    id: option.id.clone(),
                    title: if option.quality.is_empty() {
                        option.label.clone().into()
                    } else {
                        option.quality.clone().into()
                    },
                    best: index == 0,
                    size: size_for(option, shown, kbps, self.choice.duration_ms).map(format_bytes),
                    accent,
                    muted,
                }
            })
            .collect();
        self.quality
            .replace(qualities, Some(&self.option_id), window, cx);

        let picked = self.picked().cloned();
        let formats: Vec<Choice<OutputFormat>> = picked
            .iter()
            .flat_map(|option| &option.outputs)
            .map(|fit| Choice {
                title: format_label(fit).into(),
                value: fit.format,
            })
            .collect();
        let format = self.output.format;
        self.format.replace(formats, Some(&format), window, cx);

        let fit = picked.as_ref().and_then(|option| fit_for(option, format));
        let mut rates: Vec<Choice<Option<u32>>> = Vec::new();
        if let Some(fit) = fit.filter(|fit| {
            !fit.format.kbps_choices().is_empty() && fit.audio != StreamAction::Encode
        }) {
            let usual = fit
                .audio_kbps
                .map_or_else(String::new, |kbps| format!(" ({kbps} kbps)"));
            rates.push(Choice {
                title: format!("As downloaded{usual}").into(),
                value: None,
            });
        }
        rates.extend(format.kbps_choices().iter().map(|kbps| Choice {
            title: format!("{kbps} kbps").into(),
            value: Some(*kbps),
        }));
        self.kbps
            .replace(rates, Some(&self.output.kbps), window, cx);

        let languages = &self.output.subtitles;
        self.subtitles.state.update(cx, |state, cx| {
            if state.selected_values() != *languages {
                state.set_selected_values(languages, window, cx);
            }
        });
    }

    /// The saved choices for the kind of quality picked.
    fn saved_choices(&self, cx: &App) -> OutputDefaults {
        let audio_only = self.picked().is_some_and(|option| option.audio_only);
        self.library
            .read(cx)
            .settings
            .as_ref()
            .map_or_default(|settings| {
                if audio_only {
                    settings.media.audio.clone()
                } else {
                    settings.media.video.clone()
                }
            })
    }

    fn pick_subtitles(&mut self, pick: SubtitleChoice, cx: &mut Context<'_, Self>) {
        let saved = self.saved_choices(cx);
        self.output
            .choose_subtitles(pick, &self.choice.subtitles, &saved);
        self.stale = true;
        cx.notify();
    }

    fn subtitles_shown(&self) -> SubtitleChoice {
        let fit = self
            .picked()
            .and_then(|option| fit_for(option, self.output.format));
        self.output.subtitles_shown(fit)
    }

    fn needs_install(&self, cx: &App) -> bool {
        let needs_ffmpeg = self.picked().is_some_and(|option| option.needs_ffmpeg)
            || self.subtitles_shown() != SubtitleChoice::Off;
        needs_ffmpeg
            && !self
                .library
                .read(cx)
                .addons
                .iter()
                .any(|addon| addon.usable)
    }

    fn addon_note(&self, cx: &App) -> Option<String> {
        if self.awaiting_addon.is_some() {
            return Some(
                "Installing the media add-on. The download starts when it is ready.".to_owned(),
            );
        }
        let joins = self.picked()?.needs_ffmpeg;
        if !self.needs_install(cx) {
            return None;
        }
        if let Some(problem) = &self.install_problem {
            return Some(problem.clone());
        }
        let library = self.library.read(cx);
        let size = library
            .addons
            .first()
            .and_then(|addon| addon.size)
            .map_or_else(String::new, |size| format!(" ({})", format_bytes(size)));
        let app = host::CHANNEL.name();
        Some(if joins {
            format!(
                "Video and audio download separately: {app} first installs the media add-on{size} to merge them."
            )
        } else {
            format!("Subtitles need the media add-on: {app} first installs it{size}.")
        })
    }

    fn answer(&mut self, later: bool, cx: &mut Context<'_, Self>) {
        let Some(option) = self.picked() else {
            return;
        };
        let mut selection = self.choice.start.clone();
        selection.option_id.clone_from(&option.id);
        selection.file_name = self.file_name.chosen(cx);
        selection.folder.clone_from(&self.folder);
        // The core compares this with the current proposal, which can change after a deletion.
        selection.queue = self.queue;
        selection.later = later;
        self.output.apply(option, &self.choice, &mut selection);
        if self.needs_install(cx) {
            self.install_then(selection, cx);
        } else {
            cx.emit(MediaAnswer::Choose(Box::new(selection)));
        }
    }

    /// Installs the media add-on; `addon_moved` sends `selection` once it is in.
    fn install_then(&mut self, selection: MediaSelection, cx: &mut Context<'_, Self>) {
        self.awaiting_addon = Some(selection);
        self.install_problem = None;
        self.addon_before = self
            .library
            .read(cx)
            .addons
            .first()
            .map(|addon| addon.state.clone());
        cx.notify();
        let started = Backend::run(cx, move |manager| async move {
            api::install_addon(&manager, AddonId::Media).await
        });
        cx.spawn(async move |form, cx| {
            let refused = match started.await {
                Ok(Ok(Ok(()))) => return,
                Ok(Ok(Err(error))) => error.message,
                Ok(Err(unopened)) => unopened.reason.message,
                Err(e) => format!("The install stopped unexpectedly ({e})."),
            };
            crate::closing::may_have_closed(form.update(cx, |form: &mut Self, cx| {
                form.awaiting_addon = None;
                form.install_problem = Some(refused);
                cx.notify();
            }));
        })
        .detach();
    }

    fn addon_moved(&mut self, cx: &mut Context<'_, Self>) {
        if self.awaiting_addon.is_none() {
            return;
        }
        let wait = install_wait(
            self.library.read(cx).addons.first(),
            self.addon_before.as_ref(),
        );
        match wait {
            InstallWait::Ready => {
                if let Some(selection) = self.awaiting_addon.take() {
                    cx.emit(MediaAnswer::Choose(Box::new(selection)));
                }
            }
            InstallWait::Started => self.addon_before = None,
            InstallWait::NotYet => {}
            InstallWait::Ended(problem) => {
                self.awaiting_addon = None;
                self.install_problem = problem;
            }
        }
        cx.notify();
    }

    fn heading(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        let meta = video_meta(
            self.choice.page_url.as_deref(),
            self.choice.duration_ms.map(video_length),
        );
        let title: SharedString = self.choice.title.clone().into();
        let tip = title.clone();
        v_flex()
            .gap_0p5()
            .child(
                div()
                    .id("media-title")
                    .truncate()
                    .text_role(Role::Title, cx)
                    .child(title)
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
            )
            .children(meta.map(|meta| div().text_role(Role::Meta, cx).child(meta)))
            .into_any_element()
    }

    fn earlier_note(&self, cx: &App) -> Option<AnyElement> {
        let earlier = self.earlier?;
        let library = self.library.read(cx);
        let row = library.downloads.find(earlier)?;
        Some(earlier_chip(row, cx))
    }

    fn format_row(&self, cx: &App) -> Option<AnyElement> {
        let option = self.picked()?;
        (option.outputs.len() > 1).then(|| {
            let format = self.output.format;
            let rates = fit_for(option, format).is_some() && !format.kbps_choices().is_empty();
            row(
                "Format",
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.format.field("Format")))
                    .when(rates, |line| {
                        line.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.kbps.field("Audio quality")),
                        )
                    }),
                cx,
            )
        })
    }

    /// How the video keeps its subtitles; a video with none has no row. What the format cannot do
    /// is not offered (D195).
    fn subtitle_rows(&self, cx: &mut Context<'_, Self>) -> Vec<AnyElement> {
        if self.choice.subtitles.is_empty() {
            return Vec::new();
        }
        let fit = self
            .picked()
            .and_then(|option| fit_for(option, self.output.format));
        let shown = self.output.subtitles_shown(fit);
        let toggle = subtitle_toggle(
            "media-subtitles",
            shown,
            holds_subtitles(fit),
            cx.listener(|form, pick: &SubtitleChoice, _, cx| form.pick_subtitles(*pick, cx)),
            cx,
        );
        let mut rows = vec![row("Subtitles", toggle, cx)];
        rows.extend(
            fit.and_then(|fit| subtitle_reason(fit, &self.output))
                .map(|reason| note(reason, cx)),
        );
        if shown != SubtitleChoice::Off {
            rows.push(
                div()
                    .ml(px(NOTE_INSET))
                    .child(self.subtitles.field().placeholder("None"))
                    .into_any_element(),
            );
        }
        rows
    }

    fn chapters(&self, cx: &mut Context<'_, Self>) -> Option<AnyElement> {
        let offered = self.choice.chapters
            && self
                .picked()
                .and_then(|option| fit_for(option, self.output.format))
                .is_some_and(|fit| fit.chapters);
        offered.then(|| {
            let label = "Add the video's chapters";
            row(
                "Chapters",
                h_flex()
                    .gap_2()
                    .child(
                        Switch::new("media-chapters")
                            .small()
                            .checked(self.output.chapters)
                            .accessibility_label(label)
                            .on_click(cx.listener(|form, on: &bool, _, cx| {
                                form.output.chapters = *on;
                                cx.notify();
                            })),
                    )
                    .child(div().text_role(Role::Meta, cx).child(label)),
                cx,
            )
        })
    }

    fn folder_row(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        let by_type = self.choice.type_folder.as_deref().map(|folder| {
            self.audio_folder
                .as_deref()
                .filter(|_| self.picked().is_some_and(|option| option.audio_only))
                .unwrap_or(folder)
        });
        let proposal = ProposedFolder::new(
            destination_queue(self.library.read(cx), self.choice.queue, self.queue),
            by_type,
            &self.choice.folder,
            cx,
        );
        let field = proposal.field(
            "media-folder",
            self.folder.as_deref(),
            |form, folder| form.folder = folder,
            cx,
        );
        row("Folder", field, cx)
    }

    fn buttons(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let busy = self.busy || self.awaiting_addon.is_some();
        let form = cx.entity().downgrade();
        let choose = Rc::new(move |queue: Option<QueueId>, cx: &mut App| {
            crate::closing::may_have_closed(form.update(cx, |form, cx| {
                form.queue = queue;
                cx.notify();
            }));
        });
        let queue = queue_badge_picker(
            "media-queue",
            self.library.read(cx),
            self.choice.queue,
            &self.choice.queue_reason,
            self.queue,
            choose,
            cx,
        );
        let actions = h_flex()
            .debug_selector(|| "media-actions".into())
            .ml_auto()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .child(
                Button::new("media-cancel")
                    .form_size(Control::BorderlessButton)
                    .label("Cancel")
                    .with_variant(ButtonVariant::Ghost)
                    .disabled(self.busy)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(MediaAnswer::Cancel))),
            )
            .child(
                Button::new("media-later")
                    .form_size(Control::BorderlessButton)
                    .label(text::DOWNLOAD_LATER)
                    .with_variant(ButtonVariant::Secondary)
                    .disabled(busy)
                    .on_click(cx.listener(|form, _, _, cx| form.answer(true, cx))),
            )
            .child(
                Button::new("media-now")
                    .form_size(Control::BorderlessButton)
                    .label(if self.needs_install(cx) {
                        "Install and download"
                    } else {
                        "Download"
                    })
                    .with_variant(ButtonVariant::Primary)
                    .disabled(busy)
                    .on_click(cx.listener(|form, _, _, cx| form.answer(false, cx))),
            );
        // A long queue name or "Install and download" can push the actions to a second line.
        h_flex()
            .w_full()
            .pt_1()
            .gap_2()
            .flex_wrap()
            .child(queue)
            .child(actions)
    }
}

impl Render for MediaForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        self.refresh(window, cx);
        let addon = self.addon_note(cx);
        let offered = addon.is_some() && self.awaiting_addon.is_none();
        let fit = self
            .picked()
            .and_then(|option| fit_for(option, self.output.format))
            .cloned();
        v_flex()
            .gap_2p5()
            .child(
                v_flex()
                    .gap_1p5()
                    .child(self.heading(cx))
                    .children(self.earlier_note(cx)),
            )
            .when_some(self.choice.missing_quality.clone(), |body, missing| {
                body.child(div().text_role(Role::Meta, cx).child(format!(
                    "This video doesn't offer {missing}, your saved resolution."
                )))
            })
            .child(row("Quality", self.quality.field("Quality"), cx))
            .children(self.format_row(cx))
            .children(addon.map(|text| note(text, cx)))
            .children(text::media_install_hint(offered).map(|hint| note(hint.to_owned(), cx)))
            .children(conversion_note(fit.as_ref(), self.output.kbps).map(|text| note(text, cx)))
            .children(
                quality_notes(fit.as_ref(), self.output.kbps)
                    .into_iter()
                    .map(|text| note(text, cx)),
            )
            .children(self.subtitle_rows(cx))
            .children(self.chapters(cx))
            .child(row(
                "File name",
                Input::new(self.file_name.field()).form_size(Control::Field),
                cx,
            ))
            .child(self.folder_row(cx))
            .child(self.buttons(cx))
    }
}

fn subtitle_picker(
    choice: &MediaChoice,
    output: &OutputChoice,
    window: &mut Window,
    cx: &mut Context<'_, MediaForm>,
) -> Multi<Choice<String>> {
    let languages: Vec<Choice<String>> = shown_subtitles(&choice.subtitles)
        .into_iter()
        .map(|(id, label)| Choice {
            title: label.into(),
            value: id,
        })
        .collect();
    SearchSelect::multiple(languages, &output.subtitles, "Search languages", window, cx)
}

fn follow_pickers(
    quality: &Single<Quality>,
    format: &Single<Choice<OutputFormat>>,
    kbps: &Single<Choice<Option<u32>>>,
    subtitles: &Multi<Choice<String>>,
    cx: &mut Context<'_, MediaForm>,
) -> Vec<Subscription> {
    vec![
        quality.on_confirm(cx, |form, id, cx| form.pick_quality(id.clone(), cx)),
        format.on_confirm(cx, |form, format, cx| form.pick_format(*format, cx)),
        kbps.on_confirm(cx, |form, kbps, cx| {
            form.output.kbps = *kbps;
            form.stale = true;
            cx.notify();
        }),
        subtitles.on_change(cx, |form, ids, cx| {
            form.output.pick_languages(ids);
            cx.notify();
        }),
    ]
}

fn row(label: &'static str, control: impl IntoElement, cx: &App) -> AnyElement {
    h_flex()
        .w_full()
        .gap_2()
        .child(
            div()
                .w(px(LABEL_WIDTH))
                .flex_shrink_0()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(control))
        .into_any_element()
}

fn note(text: String, cx: &App) -> AnyElement {
    div()
        .ml(px(NOTE_INSET))
        .text_role(Role::Meta, cx)
        .child(text)
        .into_any_element()
}

/// The line under a video's title: its site and length, whichever are known.
fn video_meta(page: Option<&str>, length: Option<String>) -> Option<String> {
    let site = page.map(text::host).filter(|host| !host.is_empty());
    match (site, length) {
        (Some(site), Some(length)) => Some(format!("{site} · {length}")),
        (Some(site), None) => Some(site.to_owned()),
        (None, length) => length,
    }
}

/// Where the form's wait for an install stands.
#[derive(Debug, PartialEq, Eq)]
enum InstallWait {
    Ready,
    Started,
    NotYet,
    /// It ended without the add-on, for this reason if it failed.
    Ended(Option<String>),
}

/// The wait, with the add-on now `addon`; `before` is its state when the install was asked for, until the install is seen to start.
fn install_wait(addon: Option<&AddonInfo>, before: Option<&AddonState>) -> InstallWait {
    let Some(addon) = addon else {
        return InstallWait::NotYet;
    };
    if addon.usable {
        return InstallWait::Ready;
    }
    match &addon.state {
        AddonState::Installing { .. } => InstallWait::Started,
        state if Some(state) == before => InstallWait::NotYet,
        AddonState::Failed { message } => InstallWait::Ended(Some(message.clone())),
        _ => InstallWait::Ended(None),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui_kit::{AppContext as _, TestAppContext, VisualTestContext};
    use wirecatch_protocol::app::MediaDefaults;
    use wirecatch_protocol::rules::QueueReason;

    use super::*;

    fn video_called(title: &str) -> MediaChoice {
        let options = vec![MediaOption {
            id: "best".to_owned(),
            label: "1080p".to_owned(),
            height: Some(1080),
            audio_only: false,
            size: None,
            needs_ffmpeg: false,
            quality: "1080p".to_owned(),
            outputs: Vec::new(),
        }];
        let start = MediaDefaults::default()
            .start(&options, &[], false)
            .selection;
        MediaChoice {
            id: QuestionId(1),
            title: title.to_owned(),
            page_url: None,
            options,
            folder: "/videos".to_owned(),
            type_folder: None,
            queue: QueueId(1),
            queue_reason: QueueReason::BrowserQueue,
            subtitles: Vec::new(),
            chapters: false,
            duration_ms: None,
            start,
            missing_quality: None,
        }
    }

    fn open_form(
        choice: MediaChoice,
        cx: &mut TestAppContext,
    ) -> (Entity<MediaForm>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(Backend::unopened());
        });
        cx.add_window_view(|window, cx| {
            let library = cx.new(|_| Library::empty());
            MediaForm::new(choice, library, window, cx)
        })
    }

    fn field_text(form: &Entity<MediaForm>, cx: &mut VisualTestContext) -> String {
        form.read_with(cx, |form, cx| {
            form.file_name.field().read(cx).value().as_ref().to_owned()
        })
    }

    fn type_in_field(form: &Entity<MediaForm>, text: &str, cx: &mut VisualTestContext) {
        let field = form.read_with(cx, |form, _| form.file_name.field().clone());
        let text = text.to_owned();
        cx.update(|window, cx| {
            field.update(cx, |state, cx| state.set_value(text, window, cx));
        });
    }

    /// What the form sends when Download is pressed.
    fn answer_sent(form: &Entity<MediaForm>, cx: &mut VisualTestContext) -> MediaSelection {
        let sent = Rc::new(RefCell::new(None));
        let seen = Rc::clone(&sent);
        let _listening = cx.update(|_, cx| {
            cx.subscribe(form, move |_, answer: &MediaAnswer, _| {
                if let MediaAnswer::Choose(selection) = answer {
                    seen.replace(Some(selection.as_ref().clone()));
                }
            })
        });
        form.update(cx, |form, cx| form.answer(false, cx));
        cx.run_until_parked();
        sent.take().expect("the form answered")
    }

    #[gpui_kit::test]
    fn installing_does_not_squeeze_the_queue_badge_out_of_the_footer(cx: &mut TestAppContext) {
        use wirecatch_protocol::app::{DOWNLOAD_WINDOW_WIDTH, Queue, QueueSettings, QueueStatus};

        let mut choice = video_called("Evening news");
        choice.options[0].needs_ffmpeg = true;
        let (form, cx) = open_form(choice, cx);
        form.update(cx, |form, cx| {
            form.library.update(cx, |library, _| {
                library.queues.push(Queue {
                    id: form.choice.queue,
                    is_default: true,
                    settings: QueueSettings::new("Main"),
                    status: QueueStatus::default(),
                });
            });
            cx.notify();
        });

        cx.simulate_resize(gpui_kit::size(px(800.), px(700.)));
        cx.run_until_parked();
        let full = cx.debug_bounds("media-queue").unwrap();
        // The download window has one rem of padding on each side.
        let width = gpui_kit::Pixels::from(DOWNLOAD_WINDOW_WIDTH) - px(32.);
        cx.simulate_resize(gpui_kit::size(width, px(700.)));
        cx.run_until_parked();
        let badge = cx.debug_bounds("media-queue").unwrap();
        let actions = cx.debug_bounds("media-actions").unwrap();
        assert!(badge.size.width >= full.size.width - px(1.));
        assert!(badge.right() <= actions.left() || badge.bottom() <= actions.top());
        assert!(actions.left() >= px(0.) && actions.right() <= width);
    }

    #[gpui_kit::test]
    fn a_filtered_subtitle_pick_keeps_the_other_language_when_the_menu_closes(
        cx: &mut TestAppContext,
    ) {
        let mut choice = video_called("Evening news");
        choice.subtitles = [("en", "English"), ("fr", "French")]
            .into_iter()
            .map(|(code, name)| wirecatch_protocol::app::MediaSubtitle {
                id: format!("manual-{code}"),
                language: code.into(),
                name: name.into(),
                auto: false,
            })
            .collect();
        choice.start.subtitles = vec!["manual-en".to_owned()];
        choice.start.subtitle_files = true;
        let (form, cx) = open_form(choice, cx);
        let field = form.read_with(cx, |form, _| form.subtitles.state.clone());
        cx.update(|window, cx| field.update(cx, |state, cx| state.focus(window, cx)));
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.simulate_input("french");
        cx.simulate_keystrokes("enter");
        form.read_with(cx, |form, _| {
            assert_eq!(form.output.subtitles, ["manual-en", "manual-fr"]);
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            assert_eq!(form.subtitles_shown(), SubtitleChoice::Files);
            assert_eq!(form.output.subtitles, ["manual-en", "manual-fr"]);
        });
    }

    #[gpui_kit::test]
    fn an_untouched_form_keeps_the_saved_rate_above_the_source(cx: &mut TestAppContext) {
        let info = serde_json::from_str(
            r#"{"title":"Song","formats":[
                {"format_id":"140","ext":"m4a","vcodec":"none","acodec":"mp4a","abr":128,"url":"u"}
            ]}"#,
        )
        .unwrap();
        let mut choice = video_called("Song");
        choice.options = wirecatch_media::choice::from_page(&info)
            .unwrap()
            .into_iter()
            .map(|(option, _)| option)
            .collect();
        let mut saved = MediaDefaults::default();
        saved.audio.format = OutputFormat::Mp3;
        saved.audio.audio_kbps = Some(320);
        choice.start = saved.start(&choice.options, &[], false).selection;

        let (form, cx) = open_form(choice, cx);
        form.update_in(cx, MediaForm::refresh);
        let shown = form.read_with(cx, |form, cx| {
            form.kbps.state.read(cx).selected_value().copied()
        });
        let sent = answer_sent(&form, cx);
        assert_eq!(shown, Some(Some(320)));
        assert_eq!(
            (sent.output, sent.audio_kbps),
            (OutputFormat::Mp3, Some(320))
        );
    }

    #[gpui_kit::test]
    fn a_video_opens_with_its_name_to_edit_and_sends_none_untouched(cx: &mut TestAppContext) {
        let (form, cx) = open_form(video_called("Evening news"), cx);
        assert_eq!(field_text(&form, cx), "Evening news");
        assert_eq!(answer_sent(&form, cx).file_name, None);
    }

    #[gpui_kit::test]
    fn a_queue_picked_explicitly_is_sent_even_if_it_was_proposed(cx: &mut TestAppContext) {
        let (form, cx) = open_form(video_called("Evening news"), cx);
        form.update(cx, |form, _| form.queue = Some(form.choice.queue));
        assert_eq!(answer_sent(&form, cx).queue, Some(QueueId(1)));
    }

    #[gpui_kit::test]
    fn the_field_holds_what_the_file_would_be_called(cx: &mut TestAppContext) {
        let (form, cx) = open_form(video_called("AC/DC - Thunderstruck"), cx);
        assert_eq!(field_text(&form, cx), "AC-DC - Thunderstruck");
        assert_eq!(
            answer_sent(&form, cx).file_name,
            None,
            "the core makes the same name"
        );
    }

    #[gpui_kit::test]
    fn an_edited_name_is_sent_and_a_cleared_one_goes_back_to_the_proposal(cx: &mut TestAppContext) {
        let (form, cx) = open_form(video_called("Evening news"), cx);
        type_in_field(&form, "Evening news, part 2", cx);
        assert_eq!(
            answer_sent(&form, cx).file_name.as_deref(),
            Some("Evening news, part 2")
        );
        type_in_field(&form, "  ", cx);
        assert_eq!(answer_sent(&form, cx).file_name, None);
        type_in_field(&form, " Evening news ", cx);
        assert_eq!(answer_sent(&form, cx).file_name, None);
    }

    fn addon(state: AddonState, usable: bool) -> AddonInfo {
        AddonInfo {
            id: AddonId::Media,
            name: "Media add-on".to_owned(),
            description: String::new(),
            state,
            usable,
            installed_version: None,
            latest_version: None,
            size: None,
            note: None,
        }
    }

    #[test]
    fn a_list_change_before_the_install_starts_keeps_the_choice() {
        let not_installed = addon(AddonState::NotInstalled, false);
        assert_eq!(
            install_wait(Some(&not_installed), Some(&not_installed.state)),
            InstallWait::NotYet
        );
        let failed = addon(
            AddonState::Failed {
                message: "No connection.".to_owned(),
            },
            false,
        );
        assert_eq!(
            install_wait(Some(&failed), Some(&failed.state)),
            InstallWait::NotYet,
            "the failure of an earlier try"
        );
    }

    #[test]
    fn an_install_that_fails_says_why_and_one_that_stops_ends_the_wait() {
        let failed = addon(
            AddonState::Failed {
                message: "No connection.".to_owned(),
            },
            false,
        );
        let installing = AddonState::Installing {
            done: 0,
            total: None,
        };
        assert_eq!(
            install_wait(
                Some(&addon(installing, false)),
                Some(&AddonState::NotInstalled)
            ),
            InstallWait::Started
        );
        assert_eq!(
            install_wait(Some(&failed), None),
            InstallWait::Ended(Some("No connection.".to_owned()))
        );
        assert_eq!(
            install_wait(Some(&addon(AddonState::NotInstalled, false)), None),
            InstallWait::Ended(None)
        );
    }

    #[test]
    fn a_working_add_on_is_ready_whatever_is_being_done_to_it() {
        let failed_update = addon(
            AddonState::Failed {
                message: "No connection.".to_owned(),
            },
            true,
        );
        assert_eq!(
            install_wait(Some(&failed_update), Some(&failed_update.state)),
            InstallWait::Ready
        );
    }

    #[test]
    fn a_video_without_a_page_or_length_has_no_line_under_its_title() {
        let page = Some("https://example.com/watch");
        let length = || Some("12:04".to_owned());
        assert_eq!(
            video_meta(page, length()).as_deref(),
            Some("example.com · 12:04")
        );
        assert_eq!(video_meta(page, None).as_deref(), Some("example.com"));
        assert_eq!(video_meta(None, length()).as_deref(), Some("12:04"));
        assert_eq!(video_meta(None, None), None);
    }
}
