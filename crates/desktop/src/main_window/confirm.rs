//! Removing and cancelling downloads, each after a question that says what happens to their files.

use std::collections::HashSet;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Div, Entity, IntoElement, ParentElement as _, Pixels,
    Render, Styled as _, Window, div, px,
};
use wirecatch_core::RemoveFiles;
use wirecatch_download_list::Rows;
use wirecatch_protocol::DownloadId;
use wirecatch_protocol::app::{DownloadStatus, DownloadSummary};
use wirecatch_shell::api;

use super::{applies, selection};
use crate::backend::command_saying;
use crate::library::Library;
use crate::text::{TRASH, left_in_place};
use crate::ui::{Control, FormSized as _, Role, Typed as _};

const WIDTH: f32 = 440.;

/// What the downloads asked about are, read when the question opens.
struct Asked {
    ids: Vec<DownloadId>,
    /// The name when there is one download.
    one: Option<String>,
    finished: usize,
    started: bool,
    /// How many unfinished ones have a partial file.
    parts: usize,
    running: bool,
}

/// Those of `ids` that can be cancelled: a selection may hold finished rows too.
fn cancellable(downloads: &Rows, ids: &[DownloadId]) -> Vec<DownloadId> {
    ids.iter()
        .copied()
        .filter(|id| downloads.find(*id).is_some_and(applies::can_cancel))
        .collect()
}

/// Whether cancelling `rows` deletes a partial file, before any question is asked (D272).
pub(super) fn cancel_deletes(rows: &[&DownloadSummary]) -> bool {
    let cancelled: Vec<&DownloadSummary> = rows
        .iter()
        .copied()
        .filter(|row| applies::can_cancel(row))
        .collect();
    Asked::of(&cancelled).started
}

/// Whether removing `rows` deletes files whatever the person picks in the question (D272).
pub(super) fn removal_deletes(rows: &[&DownloadSummary]) -> bool {
    Asked::of(rows).removal_deletes(false)
}

impl Asked {
    fn read(library: &Entity<Library>, ids: &[DownloadId], cx: &App) -> Self {
        let ids: HashSet<DownloadId> = ids.iter().copied().collect();
        let rows: Vec<_> = library
            .read(cx)
            .downloads
            .iter()
            .filter(|row| ids.contains(&row.id))
            .collect();
        Self::of(&rows)
    }

    fn of(rows: &[&DownloadSummary]) -> Self {
        Self {
            ids: rows.iter().map(|row| row.id).collect(),
            one: (rows.len() == 1).then(|| rows[0].file_name.clone()),
            finished: rows
                .iter()
                .filter(|row| row.status == DownloadStatus::Completed)
                .count(),
            started: rows.iter().any(|row| row.done > 0),
            parts: rows
                .iter()
                .filter(|row| row.status != DownloadStatus::Completed && row.done > 0)
                .count(),
            running: rows.iter().any(|row| {
                matches!(
                    row.status,
                    DownloadStatus::Downloading | DownloadStatus::Connecting
                )
            }),
        }
    }

    fn count(&self) -> usize {
        self.ids.len()
    }

    /// Whether removing them deletes files: an unfinished one's partial file always goes, the
    /// finished files when the person asks.
    fn removal_deletes(&self, delete_finished: bool) -> bool {
        self.parts > 0 || (delete_finished && self.finished > 0)
    }
}

/// The Remove question's form: whether finished files go too.
struct RemoveForm {
    asked: Asked,
    /// How many of the downloads are in collapsed groups, out of sight.
    folded: usize,
    delete_files: bool,
}

/// Says how much of what is being removed the list does not show.
fn folded_note(count: usize, folded: usize) -> Option<String> {
    match (count, folded) {
        (_, 0) => None,
        (1, _) => Some("It is in a collapsed group.".to_owned()),
        (_, 1) => Some("1 of them is in a collapsed group.".to_owned()),
        (_, folded) => Some(format!("{folded} of them are in collapsed groups.")),
    }
}

/// What removing does to the partial files: said only of downloads that have one.
fn parts_deleted(asked: &Asked) -> Option<String> {
    match asked.parts {
        0 => None,
        parts if parts == asked.count() && parts == 1 => {
            Some("It stops, and the part already downloaded is deleted.".to_owned())
        }
        parts if parts == asked.count() => {
            Some("They stop, and the parts already downloaded are deleted.".to_owned())
        }
        1 => Some("1 of them has a partial file, which is deleted.".to_owned()),
        parts => Some(format!(
            "{parts} of them have partial files, which are deleted."
        )),
    }
}

impl Render for RemoveForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let asked = &self.asked;
        let consequence = parts_deleted(asked);
        v_flex()
            .gap_4()
            .text_sm()
            .when_some(asked.one.clone(), |form, name| {
                form.child(div().text_role(Role::Strong, cx).child(name))
            })
            .when_some(folded_note(asked.count(), self.folded), |form, said| {
                form.child(div().text_role(Role::Secondary, cx).child(said))
            })
            .when_some(consequence, |form, said| {
                form.child(div().text_role(Role::Secondary, cx).child(said))
            })
            .when(asked.finished > 0, |form| {
                form.child(
                    Checkbox::new("delete-files")
                        .label(if asked.finished == 1 {
                            format!("Also move the file to {TRASH}")
                        } else {
                            format!("Also move the finished files to {TRASH}")
                        })
                        .checked(self.delete_files)
                        .on_click(cx.listener(|form, checked: &bool, _, cx| {
                            form.delete_files = *checked;
                            cx.notify();
                        })),
                )
            })
    }
}

/// The remove button's label, by whether the finished files go, and its look: the danger colour
/// only when files are deleted, partial ones included.
fn remove_button(asked: &Asked, delete_finished: bool) -> (&'static str, ButtonVariant) {
    let label = if delete_finished && asked.finished > 0 {
        "Remove and delete"
    } else {
        "Remove from list"
    };
    let variant = if asked.removal_deletes(delete_finished) {
        ButtonVariant::Danger
    } else {
        ButtonVariant::Primary
    };
    (label, variant)
}

/// Asks before removing `ids` from the list, beside the row `near` when given; `folded` are the
/// ones the list does not show.
pub(super) fn remove(
    library: &Entity<Library>,
    ids: &[DownloadId],
    folded: &[DownloadId],
    near: Option<Bounds<Pixels>>,
    window: &mut Window,
    cx: &mut App,
) {
    let asked = Asked::read(library, ids, cx);
    if asked.count() == 0 {
        return;
    }
    let title = if asked.one.is_some() {
        "Remove this download?".to_owned()
    } else {
        format!("Remove {} downloads?", asked.count())
    };
    let folded = asked.ids.iter().filter(|id| folded.contains(id)).count();
    let form = cx.new(|_| RemoveForm {
        asked,
        folded,
        delete_files: false,
    });
    crate::ui::dialog::open_beside(
        near,
        window,
        cx,
        move |_| title.clone().into(),
        move |dialog, _, cx| {
            let (label, variant) = {
                let form = form.read(cx);
                remove_button(&form.asked, form.delete_files)
            };
            let (removing, entered) = (form.clone(), form.clone());
            crate::ui::dialog::enter_answers(
                dialog.w(px(WIDTH)).child(form.clone()),
                variant,
                move |window, cx| remove_now(&entered, window, cx),
            )
            .footer(answers(
                "Keep",
                Button::new("remove")
                    .form_size(Control::BorderlessButton)
                    .with_variant(variant)
                    .label(label)
                    .on_click(move |_, window, cx| remove_now(&removing, window, cx)),
            ))
        },
    );
}

/// Keep, labelled `keep`, then the question's main answer.
fn answers(keep: &'static str, main: Button) -> Div {
    h_flex()
        .w_full()
        .gap_2()
        .justify_end()
        .child(
            Button::new("keep")
                .form_size(Control::Button)
                .label(keep)
                .on_click(|_, window, cx| window.close_dialog(cx)),
        )
        .child(main)
}

/// Removes what `form` asked about, as its answer says, and closes the question.
fn remove_now(form: &Entity<RemoveForm>, window: &mut Window, cx: &mut App) {
    let (ids, files) = {
        let form = form.read(cx);
        (
            form.asked.ids.clone(),
            if form.delete_files && form.asked.finished > 0 {
                RemoveFiles::Delete
            } else {
                RemoveFiles::Keep
            },
        )
    };
    window.close_dialog(cx);
    command_saying(
        window.window_handle(),
        cx,
        move |manager| async move { api::remove(&manager, &ids, files).await },
        left_in_place,
    );
}

/// What cancelling does, by whether there is one download and whether any has a part.
fn cancel_said(one: bool, started: bool) -> &'static str {
    match (one, started) {
        (true, true) => {
            "It stops, and the part already downloaded is deleted. It stays in the list, so you can start it over later."
        }
        (true, false) => "It will not start. It stays in the list, so you can start it over later.",
        (false, true) => {
            "They stop, and the parts already downloaded are deleted. They stay in the list, so you can start them over later."
        }
        (false, false) => {
            "They will not start. They stay in the list, so you can start them over later."
        }
    }
}

/// Cancel is a danger answer only when it deletes a part already downloaded (D272.1).
fn cancel_variant(asked: &Asked) -> ButtonVariant {
    if asked.started {
        ButtonVariant::Danger
    } else {
        ButtonVariant::Primary
    }
}

/// Asks before cancelling `ids`: they stop and lose what was downloaded, but stay in the list.
/// `folded` are the ones the list does not show; the question opens beside the row `near` when
/// given.
pub fn cancel(
    library: &Entity<Library>,
    ids: &[DownloadId],
    folded: &[DownloadId],
    near: Option<Bounds<Pixels>>,
    window: &mut Window,
    cx: &mut App,
) {
    let asked = Asked::read(library, &cancellable(&library.read(cx).downloads, ids), cx);
    if asked.count() == 0 {
        return;
    }
    let one = asked.one.is_some();
    let title = if one {
        "Cancel this download?".to_owned()
    } else {
        format!("Cancel {} downloads?", asked.count())
    };
    let said = cancel_said(one, asked.started);
    let keep = if asked.running {
        "Keep downloading"
    } else if one {
        "Keep it"
    } else {
        "Keep them"
    };
    let note = folded_note(
        asked.count(),
        asked.ids.iter().filter(|id| folded.contains(id)).count(),
    );
    let (name, variant) = (asked.one.clone(), cancel_variant(&asked));
    let ids = asked.ids;
    crate::ui::dialog::open_beside(
        near,
        window,
        cx,
        move |_| title.clone().into(),
        move |dialog, _, cx| {
            let (cancelled, entered) = (ids.clone(), ids.clone());
            crate::ui::dialog::enter_answers(dialog, variant, move |window, cx| {
                window.close_dialog(cx);
                selection::each_id(entered.clone(), api::cancel, window, cx);
            })
            .w(px(WIDTH))
            .child(
                v_flex()
                    .gap_4()
                    .text_sm()
                    .when_some(name.clone(), |body, name| {
                        body.child(div().text_role(Role::Strong, cx).child(name))
                    })
                    .when_some(note.clone(), |body, note| {
                        body.child(div().text_role(Role::Secondary, cx).child(note))
                    })
                    .child(div().text_role(Role::Secondary, cx).child(said)),
            )
            .footer(answers(
                keep,
                Button::new("cancel-download")
                    .form_size(Control::BorderlessButton)
                    .with_variant(variant)
                    .label("Cancel download")
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        selection::each_id(cancelled.clone(), api::cancel, window, cx);
                    }),
            ))
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use wirecatch_protocol::app::DownloadSummary;
    use wirecatch_test_support::downloads::download;

    #[test]
    fn only_a_removal_that_deletes_files_is_marked_as_danger() {
        let row = |id, status, done| DownloadSummary {
            status,
            done,
            ..download(id)
        };
        let finished = row(1, DownloadStatus::Completed, 10);
        let partial = row(2, DownloadStatus::Paused, 10);
        let empty = row(3, DownloadStatus::Queued, 0);
        let button = |rows: &[&DownloadSummary], delete_finished| {
            remove_button(&Asked::of(rows), delete_finished)
        };

        let keep = ("Remove from list", ButtonVariant::Primary);
        assert_eq!(button(&[&finished, &empty], false), keep);
        assert_eq!(
            button(&[&finished], true),
            ("Remove and delete", ButtonVariant::Danger)
        );
        assert_eq!(
            button(&[&finished, &partial], false),
            ("Remove from list", ButtonVariant::Danger)
        );
        assert_eq!(button(&[&empty], true), keep);
    }

    #[test]
    fn the_menu_marks_only_a_cancel_or_removal_that_deletes_files() {
        let row = |id, status, done| DownloadSummary {
            status,
            done,
            ..download(id)
        };
        let finished = row(1, DownloadStatus::Completed, 10);
        let partial = row(2, DownloadStatus::Downloading, 10);
        let empty = row(3, DownloadStatus::Queued, 0);

        assert!(cancel_deletes(&[&partial, &empty]));
        assert!(!cancel_deletes(&[&finished, &empty]));
        assert!(removal_deletes(&[&finished, &partial]));
        assert!(!removal_deletes(&[&finished, &empty]));
    }

    #[test]
    fn only_a_cancel_that_deletes_a_part_is_a_danger_answer() {
        let row = |id, done| DownloadSummary {
            status: DownloadStatus::Paused,
            done,
            ..download(id)
        };
        let (partial, empty) = (row(1, 10), row(2, 0));
        let variant = |rows: &[&DownloadSummary]| cancel_variant(&Asked::of(rows));
        assert_eq!(variant(&[&empty]), ButtonVariant::Primary);
        assert_eq!(variant(&[&empty, &partial]), ButtonVariant::Danger);
    }

    #[test]
    fn removing_speaks_of_partial_files_only_where_there_are_some() {
        let row = |id, status, done| DownloadSummary {
            status,
            done,
            ..download(id)
        };
        let empty = row(1, DownloadStatus::Paused, 0);
        let partial = row(2, DownloadStatus::Paused, 10);
        let other = row(3, DownloadStatus::Downloading, 5);
        let finished = row(4, DownloadStatus::Completed, 10);
        let said = |rows: &[&DownloadSummary]| parts_deleted(&Asked::of(rows));
        assert_eq!(said(&[&empty]), None);
        assert_eq!(
            said(&[&partial]).as_deref(),
            Some("It stops, and the part already downloaded is deleted.")
        );
        assert_eq!(
            said(&[&partial, &other]).as_deref(),
            Some("They stop, and the parts already downloaded are deleted.")
        );
        assert_eq!(
            said(&[&partial, &empty, &finished]).as_deref(),
            Some("1 of them has a partial file, which is deleted.")
        );
    }

    #[test]
    fn removing_says_how_much_of_it_is_out_of_sight() {
        assert_eq!(folded_note(5, 0), None);
        assert_eq!(folded_note(1, 1).unwrap(), "It is in a collapsed group.");
        assert_eq!(
            folded_note(5, 1).unwrap(),
            "1 of them is in a collapsed group."
        );
        assert_eq!(
            folded_note(5, 3).unwrap(),
            "3 of them are in collapsed groups."
        );
    }

    #[test]
    fn cancel_leaves_out_finished_empty_and_unknown_rows() {
        let row = |id, status| DownloadSummary {
            status,
            ..download(id)
        };
        let mut rows = Rows::default();
        rows.replace(vec![
            row(1, DownloadStatus::Downloading),
            row(2, DownloadStatus::Completed),
            row(3, DownloadStatus::Cancelled),
            DownloadSummary {
                done: 1,
                ..row(4, DownloadStatus::Failed)
            },
            row(6, DownloadStatus::Failed),
        ]);
        let ids = [1, 2, 3, 4, 5, 6].map(DownloadId);
        assert_eq!(cancellable(&rows, &ids), [DownloadId(1), DownloadId(4)]);
    }
}
