//! Notices in the browser (D65): the person is told something in the tab they are looking at, by
//! the extension of the browser in front, instead of in a system notification. Every connected
//! browser is asked; the one in front shows the notice and says so, and when none does within
//! `ANSWER_WAIT` (no browser runs, or it is not in front, or its tab cannot show one) the system
//! notification shows instead. The app keeps what each button does, so the extension and the page
//! never hold a download's id. A notice offers the system notification's buttons, Open included: a
//! website can lay a decoy over the notice so the person presses it unseen, but Open runs a program,
//! a script or a file of unknown type only after the shell's own warning, which no page can cover.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::oneshot;
use wirecatch_core::Manager;
use wirecatch_protocol::DownloadId;
use wirecatch_protocol::app::{DownloadStatus, UiEvent};
use wirecatch_protocol::extension::{BrowserNotice, NoticeId, NoticeKind, NoticePressed};
use wirecatch_protocol::wire::NOTICE_ANSWER_WAIT_MS;

use crate::notifications::{Act, Notification, chosen};

/// How long the app waits for a browser to say it showed a notice before it shows the system
/// notification instead. A browser in front answers within milliseconds.
const ANSWER_WAIT: Duration = Duration::from_millis(NOTICE_ANSWER_WAIT_MS);

/// Notices whose buttons still work, this many of each kind: a notice stays until it is closed,
/// but past this many the oldest of its kind is forgotten and its buttons do nothing. Kinds count
/// apart, so a run of captures never takes the buttons of a failure.
const KEPT_NOTICES: usize = 32;

/// The notices asked for.
#[derive(Default)]
pub struct BrowserNotices(Mutex<Notices>);

#[derive(Default)]
struct Notices {
    last_id: u64,
    /// Notices no browser has said it showed yet, with who waits for the answer.
    waiting: HashMap<NoticeId, oneshot::Sender<()>>,
    /// What each notice's buttons do, and what it is about.
    kept: VecDeque<Kept>,
}

struct Kept {
    id: NoticeId,
    notification: Notification,
    kind: NoticeKind,
    /// The downloads it is about that still are as it says: in the list, and failed for a
    /// failure. The notice is taken back once none is (D97.4).
    still: BTreeSet<DownloadId>,
}

impl BrowserNotices {
    fn lock(&self) -> std::sync::MutexGuard<'_, Notices> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new notice of `kind` for `notification`, and the answer that it was shown.
    fn register(
        &self,
        notification: &Notification,
        kind: NoticeKind,
    ) -> (NoticeId, oneshot::Receiver<()>) {
        let mut notices = self.lock();
        notices.last_id += 1;
        let id = NoticeId(notices.last_id);
        let (shown, answer) = oneshot::channel();
        notices.waiting.insert(id, shown);
        let mut same_kind = notices.kept.iter().filter(|kept| kept.kind == kind);
        if let Some(oldest) = same_kind.next().map(|kept| kept.id)
            && same_kind.count() + 1 >= KEPT_NOTICES
        {
            notices.kept.retain(|kept| kept.id != oldest);
        }
        let still = match &notification.click {
            Act::Show(reveal) => reveal.ids.iter().copied().collect(),
            _ => BTreeSet::new(),
        };
        notices.kept.push_back(Kept {
            id,
            notification: notification.clone(),
            kind,
            still,
        });
        (id, answer)
    }

    /// The notices that no longer apply after `event`, forgotten here: every download one is
    /// about was removed, or, for a failure, removed or tried again.
    fn outdated_by(&self, event: &UiEvent) -> Vec<NoticeId> {
        let mut notices = self.lock();
        let mut outdated = Vec::new();
        notices.kept.retain_mut(|kept| {
            if kept.still.is_empty() {
                return true;
            }
            match event {
                UiEvent::DownloadsRemoved(ids) => {
                    for id in ids {
                        kept.still.remove(id);
                    }
                }
                UiEvent::DownloadsChanged(rows) if kept.kind == NoticeKind::Failed => {
                    for row in rows.iter().filter(|r| r.status != DownloadStatus::Failed) {
                        kept.still.remove(&row.id);
                    }
                }
                _ => return true,
            }
            if !kept.still.is_empty() {
                return true;
            }
            outdated.push(kept.id);
            false
        });
        for id in &outdated {
            notices.waiting.remove(id);
        }
        outdated
    }

    /// No browser said it showed the notice `id` in time. Its buttons keep working, for a browser
    /// that shows it late.
    pub fn give_up(&self, id: NoticeId) {
        self.lock().waiting.remove(&id);
    }

    /// A browser showed the notice `id`; a second browser saying so changes nothing.
    pub fn shown(&self, id: NoticeId) {
        if let Some(shown) = self.lock().waiting.remove(&id)
            && shown.send(()).is_err()
        {
            tracing::debug!("a browser showed a notice after its notification had shown");
        }
    }

    /// What the notice `id` stood for, while it is kept.
    fn notification(&self, id: NoticeId) -> Option<Notification> {
        self.lock()
            .kept
            .iter()
            .find(|kept| kept.id == id)
            .map(|kept| kept.notification.clone())
    }

    /// Asks every connected browser to show `notification` as a notice of `kind`, which stays
    /// `stays` (`None` until it is closed). `None` when no browser is connected; otherwise the
    /// notice's id and the answer [`unanswered`] waits for.
    pub fn ask(
        &self,
        manager: &Manager,
        notification: &Notification,
        kind: NoticeKind,
        stays: Option<Duration>,
    ) -> Option<(NoticeId, oneshot::Receiver<()>)> {
        let (id, answer) = self.register(notification, kind);
        if manager.request_notice(browser_notice(id, kind, notification, stays)) == 0 {
            self.give_up(id);
            return None;
        }
        Some((id, answer))
    }

    /// Takes back, wherever a browser shows them, the notices `event` made outdated.
    pub fn follow(&self, manager: &Manager, event: &UiEvent) {
        for id in self.outdated_by(event) {
            manager.withdraw_notice(id);
        }
    }

    /// What pressing one of a notice's buttons, or the notice itself, does: what the same press on
    /// the system notification would.
    #[must_use]
    pub fn pressed(&self, pressed: &NoticePressed) -> Option<Act> {
        let notification = self.notification(pressed.id)?;
        let button = match pressed.button {
            None => None,
            Some(at) => Some(usize::try_from(at).ok()?),
        };
        chosen(&notification, button)
    }
}

/// Whether no browser said within `ANSWER_WAIT` that it showed the notice `answer` is for. A
/// notice taken back meanwhile drops its sender: nothing is left to tell, so it counts as answered.
pub async fn unanswered(answer: oneshot::Receiver<()>) -> bool {
    tokio::time::timeout(ANSWER_WAIT, answer).await.is_err()
}

/// `notification` as notice `id` in the browser offers it, with the same buttons.
fn browser_notice(
    id: NoticeId,
    kind: NoticeKind,
    notification: &Notification,
    stays: Option<Duration>,
) -> BrowserNotice {
    BrowserNotice {
        id,
        kind,
        title: notification.title.clone(),
        body: notification.body.clone(),
        buttons: notification
            .buttons
            .iter()
            .map(|b| b.label.to_owned())
            .collect(),
        stays_ms: stays.map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::{Button, plain};

    #[test]
    fn a_note_is_answered_once_and_its_buttons_work_after_the_wait() {
        let notices = BrowserNotices::default();
        let (id, mut answer) =
            notices.register(&plain("a".into(), "b".into()), NoticeKind::Finished);
        assert_eq!(answer.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        notices.shown(id);
        notices.shown(id);
        assert_eq!(answer.try_recv(), Ok(()));
        let notification = Notification {
            buttons: vec![Button {
                label: "Open",
                act: Act::Open(DownloadId(2)),
            }],
            ..plain("c".into(), "d".into())
        };
        let (late, mut unanswered) = notices.register(&notification, NoticeKind::Finished);
        assert_eq!(
            unanswered.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        );
        notices.give_up(late);
        notices.shown(late);
        assert_eq!(
            unanswered.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        );
        assert_eq!(
            notices.pressed(&NoticePressed {
                id: late,
                button: Some(0)
            }),
            Some(Act::Open(DownloadId(2))),
        );
    }

    /// Open runs nothing a website chose unseen: a program, a script or an unknown type opens
    /// only after the shell's own warning, which no page can cover (D65.4).
    #[test]
    fn a_notice_in_the_browser_offers_the_same_buttons() {
        let notification = Notification {
            buttons: vec![
                Button {
                    label: "Open",
                    act: Act::Open(DownloadId(1)),
                },
                Button {
                    label: "Show in folder",
                    act: Act::ShowInFolder(DownloadId(1)),
                },
            ],
            ..plain("Download finished".into(), "a.zip".into())
        };
        let notices = BrowserNotices::default();
        let (id, _) = notices.register(&notification, NoticeKind::Finished);
        let notice = browser_notice(id, NoticeKind::Finished, &notification, None);
        assert_eq!(notice.buttons, ["Open", "Show in folder"]);
        for (at, expected) in [
            (0, Some(Act::Open(DownloadId(1)))),
            (1, Some(Act::ShowInFolder(DownloadId(1)))),
            (2, None),
        ] {
            assert_eq!(
                notices.pressed(&NoticePressed {
                    id,
                    button: Some(at)
                }),
                expected
            );
        }
    }

    #[test]
    fn only_the_newest_notes_keep_their_buttons() {
        let notices = BrowserNotices::default();
        let ids: Vec<NoticeId> = (0..=KEPT_NOTICES)
            .map(|_| {
                notices
                    .register(&plain("a".into(), String::new()), NoticeKind::Finished)
                    .0
            })
            .collect();
        assert!(
            notices.notification(ids[0]).is_none(),
            "the oldest is forgotten"
        );
        assert!(
            ids[1..]
                .iter()
                .all(|id| notices.notification(*id).is_some())
        );
    }

    #[test]
    fn a_run_of_one_kind_keeps_the_buttons_of_another() {
        let notices = BrowserNotices::default();
        let note = plain("a".into(), String::new());
        let (failure, _) = notices.register(&note, NoticeKind::Failed);
        for _ in 0..=KEPT_NOTICES {
            notices.register(&note, NoticeKind::Started);
        }
        assert!(notices.notification(failure).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_notice_no_browser_answered_goes_to_a_system_notification() {
        use crate::notifications::tests::row;
        use wirecatch_protocol::app::DownloadStatus::Failed;
        let notices = BrowserNotices::default();
        let failed = row(1, "downloads", Failed);
        let notification = crate::notifications::failed(&[&failed]).unwrap();

        let (shown, answer) = notices.register(&notification, NoticeKind::Failed);
        notices.shown(shown);
        assert!(!unanswered(answer).await);

        let (_, answer) = notices.register(&notification, NoticeKind::Failed);
        let removed = UiEvent::DownloadsRemoved(vec![failed.id]);
        assert_eq!(notices.outdated_by(&removed).len(), 2);
        assert!(!unanswered(answer).await, "taken back while waiting");

        let (_, answer) = notices.register(&notification, NoticeKind::Failed);
        assert!(unanswered(answer).await);
    }

    /// A notice about downloads that are gone, or a failure tried again, is taken back (D97.4).
    #[test]
    fn a_notice_is_taken_back_once_its_downloads_are_gone_or_tried_again() {
        use crate::notifications::tests::row;
        use wirecatch_protocol::app::DownloadStatus::{Failed, Queued};
        let notices = BrowserNotices::default();
        let failed = |ids: &[i64]| {
            let rows: Vec<_> = ids.iter().map(|&id| row(id, "downloads", Failed)).collect();
            crate::notifications::failed(&rows.iter().collect::<Vec<_>>()).unwrap()
        };
        let (two, _) = notices.register(&failed(&[1, 2]), NoticeKind::Failed);
        let (three, _) = notices.register(&failed(&[3]), NoticeKind::Failed);

        let retried = UiEvent::DownloadsChanged(vec![row(1, "downloads", Queued)]);
        assert_eq!(notices.outdated_by(&retried), []);
        let removed = UiEvent::DownloadsRemoved(vec![DownloadId(2)]);
        assert_eq!(notices.outdated_by(&removed), [two]);
        assert!(notices.notification(two).is_none());

        let still_failed = UiEvent::DownloadsChanged(vec![row(3, "downloads", Failed)]);
        assert_eq!(notices.outdated_by(&still_failed), []);
        assert!(notices.notification(three).is_some());
    }
}
