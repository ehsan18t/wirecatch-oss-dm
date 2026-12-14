//! The file and media questions share the queue picker, folder choice and download badges.

use std::path::Path;
use std::rc::Rc;

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Styled as _, Window, div, px,
};
use wirecatch_protocol::QueueId;
use wirecatch_protocol::app::{DownloadStatus, DownloadSummary, Queue};
use wirecatch_protocol::rules::QueueReason;

use super::TINT;
use crate::backend::Backend;
use crate::library::Library;
use crate::ui::{Control, FormSized as _, PathText, Role, Typed as _, icon, tokens};
use crate::{files, text};

type ChooseQueue = Rc<dyn Fn(Option<QueueId>, &mut App)>;

/// The queue picker's widest, leaving the row's buttons their full labels.
const PICKER_WIDTH: f32 = 136.;
/// The queue menu's widest, inside a window whose width is fixed: the menu's default runs past its edge.
const QUEUE_MENU_WIDTH: f32 = 420.;
/// The most its text takes, after the menu's padding and the tick.
const QUEUE_MENU_TEXT_WIDTH: f32 = 364.;

/// Deleting a queue moves pending questions to the default queue, not an explicit pick.
pub(super) fn destination_queue(
    library: &Library,
    proposed: QueueId,
    picked: Option<QueueId>,
) -> Option<&Queue> {
    if let Some(id) = picked {
        return library.queue(id);
    }
    library
        .queue(proposed)
        .or_else(|| library.queues.iter().find(|queue| queue.is_default))
}

/// The queue a file joins, styled like the queue's badge: a bolt while Automatic picks it. Its menu
/// and tooltip say why Automatic picked that one.
pub(super) fn queue_badge_picker(
    id: &'static str,
    library: &Library,
    proposed: QueueId,
    reason: &QueueReason,
    picked: Option<QueueId>,
    choose: ChooseQueue,
    cx: &App,
) -> AnyElement {
    let automatic = destination_queue(library, proposed, None);
    let reason = if automatic.is_some_and(|queue| queue.id != proposed) {
        &QueueReason::DefaultQueue
    } else {
        reason
    };
    let proposed = automatic.map_or("", |queue| queue.settings.name.as_str());
    let (lead, value) = automatic_reason(proposed, reason);
    let (shown, tip, button_icon) = picker_label(library, proposed, reason, picked);
    let queues: Vec<(QueueId, SharedString)> = library
        .queues
        .iter()
        .map(|queue| (queue.id, SharedString::new(&queue.settings.name)))
        .collect();
    let accent = cx.theme().primary;
    let opener = Button::new(id)
        .form_size(Control::BorderlessButton)
        .ghost()
        .icon(Icon::new(button_icon))
        .label(shown)
        .dropdown_caret(true)
        .max_w(px(PICKER_WIDTH))
        .bg(accent.opacity(TINT))
        .text_color(accent)
        .tooltip(tip)
        .dropdown_menu(move |mut menu, _, _| {
            let on_pick = |queue: Option<QueueId>| {
                let choose = choose.clone();
                move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| choose(queue, cx)
            };
            menu = menu
                .accessibility_label("Choose queue")
                .scrollable(true)
                .max_h(px(220.))
                .max_w(px(QUEUE_MENU_WIDTH))
                .item(
                    automatic_item(&lead, value.as_deref())
                        .checked(picked.is_none())
                        .on_click(on_pick(None)),
                )
                .separator();
            for (id, name) in &queues {
                let text = name.clone();
                menu = menu.item(
                    PopupMenuItem::element(move |_, _| {
                        div()
                            .max_w(px(QUEUE_MENU_TEXT_WIDTH))
                            .truncate()
                            .child(text.clone())
                    })
                    .accessibility_label(name)
                    .checked(picked == Some(*id))
                    .on_click(on_pick(Some(*id))),
                );
            }
            menu
        });
    // The menu's own wrapper keeps the button's full width, which would run a long name under Cancel.
    div()
        .debug_selector(|| id.into())
        .min_w_0()
        .child(opener)
        .into_any_element()
}

fn automatic_item(lead: &str, value: Option<&str>) -> PopupMenuItem {
    let label = match value {
        Some(value) => format!("Automatic. {lead} {value}"),
        None => format!("Automatic. {lead}"),
    };
    let lead = SharedString::new(lead);
    let value = value.map(SharedString::new);
    PopupMenuItem::element(move |_, cx| {
        v_flex().child("Automatic").child(
            h_flex()
                .max_w(px(QUEUE_MENU_TEXT_WIDTH))
                .gap_1()
                .text_role(Role::Meta, cx)
                .child(div().flex_shrink_0().child(lead.clone()))
                .when_some(value.clone(), |line, value| {
                    line.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(cx.theme().primary)
                            .child(value),
                    )
                }),
        )
    })
    .accessibility_label(label)
}

/// Where the file goes if the window sends no folder override (D94.6).
pub(super) struct ProposedFolder {
    path: String,
    reason: String,
    reset: &'static str,
}

impl ProposedFolder {
    pub(super) fn new(
        queue: Option<&Queue>,
        by_type: Option<&str>,
        original: &str,
        cx: &App,
    ) -> Self {
        let Some(by_type) = by_type else {
            return Self {
                path: original.to_owned(),
                reason: "Chosen when adding the link".to_owned(),
                reset: "Use original",
            };
        };
        let (path, reason) = if let Some(queue) = queue
            && let Some(folder) = queue.settings.folder.own_ref()
        {
            let path = Backend::now(cx)
                .0
                .and_then(|manager| manager.folder_here(folder).ok())
                .map_or_else(|| folder.0.clone(), |path| path.display().to_string());
            (path, format!("{} queue folder", queue.settings.name))
        } else if queue.is_none() && original != by_type {
            (original.to_owned(), "Suggested folder".to_owned())
        } else {
            (
                by_type.to_owned(),
                "Default folder for this file type".to_owned(),
            )
        };
        Self {
            path,
            reason,
            reset: "Use default",
        }
    }

    fn override_for(proposed: &str, picked: String) -> Option<String> {
        (Path::new(&picked) != Path::new(proposed)).then_some(picked)
    }

    pub(super) fn field<V: 'static>(
        self,
        id: &'static str,
        custom: Option<&str>,
        set: fn(&mut V, Option<String>),
        cx: &mut Context<'_, V>,
    ) -> AnyElement {
        let shown = text::folder(custom.unwrap_or(&self.path));
        let reason = if custom.is_some() {
            "Custom folder"
        } else {
            &self.reason
        };
        let reset = self.reset;
        let clear = cx.listener(move |view, event: &gpui_kit::ClickEvent, window, cx| {
            if event.is_keyboard() {
                // Reset disappears. Keep focus on its folder picker.
                window.focus_prev(cx);
            }
            set(view, None);
            cx.notify();
        });
        let picker = Button::new(id)
            .form_size(Control::Button)
            .outline()
            .w_full()
            .accessibility_label(format!("Change folder: {shown}"))
            .child(div().flex_1().min_w_0().child(PathText::new(shown.clone())))
            .child(
                Icon::new(Lucide::Folder)
                    .with_size(tokens::ICON)
                    .text_color(cx.theme().muted_foreground),
            )
            .tooltip(shown)
            .on_click(cx.listener(move |_, _, _, cx| {
                let folder = files::choose_folder(cx);
                let proposed = self.path.clone();
                cx.spawn(async move |view, cx| {
                    let Some(folder) = folder.await else {
                        return;
                    };
                    crate::closing::may_have_closed(view.update(cx, |view, cx| {
                        set(view, Self::override_for(&proposed, folder));
                        cx.notify();
                    }));
                })
                .detach();
            }));
        v_flex()
            .w_full()
            .gap_1()
            .child(picker)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_role(Role::Meta, cx)
                            .child(reason.to_owned()),
                    )
                    .when(custom.is_some(), |row| {
                        row.child(
                            Button::new("reset-folder")
                                .xsmall()
                                .ghost()
                                .label(reset)
                                .on_click(clear),
                        )
                    }),
            )
            .into_any_element()
    }
}

/// Why Automatic picks `queue`: the words, and the value to colour after them.
fn automatic_reason(queue: &str, reason: &QueueReason) -> (String, Option<String>) {
    match reason {
        QueueReason::Matched(rule) => (
            format!("Goes to {queue}, for"),
            Some(text::rule_phrase(rule)),
        ),
        QueueReason::BrowserQueue => (format!("Goes to {queue}, for browser downloads"), None),
        QueueReason::Picked => (format!("Goes to {queue}, as you picked"), None),
        QueueReason::DefaultQueue => (format!("Goes to {queue}, the default queue"), None),
    }
}

fn picker_label(
    library: &Library,
    proposed: &str,
    reason: &QueueReason,
    picked: Option<QueueId>,
) -> (String, String, Lucide) {
    let Some(id) = picked else {
        return (
            proposed.to_owned(),
            picker_tip(proposed, reason, None),
            Lucide::Zap,
        );
    };
    let Some(queue) = library.queue(id) else {
        return (
            "Choose queue".to_owned(),
            "That queue was deleted. Choose another queue.".to_owned(),
            icon::queue_icon(None),
        );
    };
    let name = &queue.settings.name;
    (
        name.clone(),
        picker_tip(proposed, reason, Some(name)),
        icon::queue_icon(queue.settings.icon.as_deref()),
    )
}

/// The queue picker's tooltip: where the download goes, `picked` by the person or else `proposed`.
fn picker_tip(proposed: &str, reason: &QueueReason, picked: Option<&str>) -> String {
    let (lead, value) = picked.map_or_else(
        || automatic_reason(proposed, reason),
        |picked| automatic_reason(picked, &QueueReason::Picked),
    );
    value.map_or_else(|| lead.clone(), |value| format!("{lead} {value}"))
}

/// A queue's name and icon, tinted so it reads as the name of something.
pub(super) fn queue_badge(queue_icon: Lucide, name: String, cx: &App) -> impl IntoElement {
    tinted_chip(queue_icon, name, cx.theme().primary, cx)
}

/// A warning that the question's link is already in the list, with the way to the file once it
/// is finished: downloading again stays allowed.
pub(super) fn earlier_chip(row: &DownloadSummary, cx: &App) -> AnyElement {
    let id = row.id;
    h_flex()
        .gap_2()
        .child(tinted_chip(
            Lucide::TriangleAlert,
            text::earlier_notice(row),
            cx.theme().warning,
            cx,
        ))
        .when(row.status == DownloadStatus::Completed, |line| {
            line.child(
                Button::new("earlier-show-in-folder")
                    .xsmall()
                    .link()
                    .label("Show in folder")
                    .on_click(move |_, window, cx| files::show_in_folder(id, window, cx)),
            )
        })
        .into_any_element()
}

fn tinted_chip(icon: Lucide, label: String, tint: Hsla, cx: &App) -> impl IntoElement {
    h_flex()
        .min_w_0()
        .h(px(24.))
        .px_2()
        .gap_1()
        .rounded(cx.theme().radius)
        .bg(tint.opacity(TINT))
        .text_role(Role::Meta, cx)
        .text_color(tint)
        .child(Icon::new(icon).with_size(tokens::ICON))
        .child(div().min_w_0().truncate().child(label))
}

#[cfg(test)]
mod tests {
    use wirecatch_protocol::rules::Rule;

    use super::*;

    #[test]
    fn only_a_different_folder_is_sent_as_an_override() {
        assert_eq!(ProposedFolder::override_for("Films", "Films".into()), None);
        assert_eq!(ProposedFolder::override_for("Films", "Films/".into()), None);
        assert_eq!(
            ProposedFolder::override_for("Films", "Archive".into()).as_deref(),
            Some("Archive")
        );
    }

    #[test]
    fn only_automatic_follows_a_deleted_queue_to_the_default() {
        let mut library = Library::empty();
        let default = QueueId(3);
        let gone = QueueId(7);
        library.queues.push(Queue {
            id: default,
            is_default: true,
            settings: wirecatch_protocol::app::QueueSettings::new("Incoming"),
            status: wirecatch_protocol::app::QueueStatus::default(),
        });

        assert_eq!(
            destination_queue(&library, gone, None).map(|q| q.id),
            Some(default)
        );
        assert!(destination_queue(&library, gone, Some(gone)).is_none());
    }

    #[test]
    fn the_picker_tip_names_the_queue_the_download_goes_to() {
        let rule = QueueReason::Matched(Rule::Site("github.com".to_owned()));
        assert_eq!(
            picker_tip("Main", &rule, None),
            "Goes to Main, for github.com"
        );
        assert_eq!(
            picker_tip("Main", &QueueReason::DefaultQueue, Some("Archive")),
            "Goes to Archive, as you picked"
        );
    }

    #[test]
    fn automatic_says_why_it_picked_the_queue() {
        assert_eq!(
            automatic_reason(
                "Auto Git",
                &QueueReason::Matched(Rule::Site("github.com".to_owned()))
            ),
            (
                "Goes to Auto Git, for".to_owned(),
                Some("github.com".to_owned())
            )
        );
        assert_eq!(
            automatic_reason("Main", &QueueReason::DefaultQueue).0,
            "Goes to Main, the default queue"
        );
        assert_eq!(
            automatic_reason("Main", &QueueReason::BrowserQueue).0,
            "Goes to Main, for browser downloads"
        );
        assert_eq!(
            automatic_reason("Main", &QueueReason::Picked).0,
            "Goes to Main, as you picked"
        );
    }
}
