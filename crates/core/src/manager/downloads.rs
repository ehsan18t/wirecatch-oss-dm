//! Adding downloads and moving them through their life: pause, resume, cancel,
//! retry, refresh link, remove, and their place in queues.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use tracing::warn;
use wirecatch_engine::{CancellationToken, Url};
use wirecatch_protocol::app::{
    AddRequest, Category, DownloadStatus, DownloadSummary, PortablePath, UiEvent,
};
use wirecatch_protocol::extension::{AddAction, AddedDownload};
use wirecatch_protocol::rules::QueueReason;
use wirecatch_protocol::{DownloadId, QueueId};
use wirecatch_records::activity::{Activity, Happened};
use wirecatch_records::files::DownloadFiles;
use wirecatch_sites::local_network::ChosenBy;
use wirecatch_store::NameChoice;

use super::Manager;
use super::arrival::{CaptureReceipt, Fetch, Kind, NewEntry, Wanted};
use super::file_exists::give_up_the_name;
use super::handovers::{Handover, Target};
use super::placement::{Candidate, QueueRequest};
use super::run::{mark_cancelled, mark_requeued};
use super::state::{AfterCancel, Entry, Expectation, Hold, NextRun, Partial, Seen, State, Stop};
use crate::error::{CoreError, Result};
use crate::headers::{self, Origin};
use crate::naming;

pub(super) enum Replacement {
    Pasted(LinkFrom),
    Captured {
        origin: Origin,
        chosen_by: ChosenBy,
        expect: Option<Expectation>,
    },
}

fn remember_handover(state: &mut State, handover: &str, row: &DownloadSummary) {
    let action = capture_action(row);
    // A started capture is only taken over once the server answers;
    // until then a duplicate add waits for that outcome.
    let deciding = (action == AddAction::Started).then(CancellationToken::new);
    let record = Handover {
        reply: AddedDownload {
            id: Some(row.id),
            action,
        },
        target: Target::Download(row.id),
        deciding,
    };
    state.handovers.insert(handover, record);
}

/// How a captured download stands right after it was added: started if it is
/// running (provisionally, until the server answers) or already finished, queued
/// if its queue cannot run it yet.
pub(super) fn capture_action(row: &DownloadSummary) -> AddAction {
    match row.status {
        DownloadStatus::Connecting | DownloadStatus::Downloading | DownloadStatus::Completed => {
            AddAction::Started
        }
        _ => AddAction::Queued,
    }
}

/// Where a download's fresh link comes from ([`Manager::refresh_link`]), which decides whose
/// link it is (D39, D43.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkFrom {
    /// The person, where nothing a website chose is shown (the main window): the link becomes
    /// theirs, whoever chose the old one, so it may reach their own network.
    Person,
    /// A page that also shows what websites chose, such as a download's own window, where a
    /// script could have written the link: it keeps the rule of whoever chose the download's
    /// link, so a website's download stays under a website's rule.
    SharedPage,
}

/// What [`Manager::remove`] does with a completed download's file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoveFiles {
    Keep,
    Delete,
}

/// Whether the download can be moved by hand to the given queue.
#[must_use]
pub fn can_move_to_queue(row: &DownloadSummary, queue: QueueId) -> bool {
    row.status != DownloadStatus::Completed && row.queue != queue
}

impl Manager {
    /// Every download, grouped by queue: the queues in the order
    /// [`list_queues`](Self::list_queues) returns them, and within each queue in
    /// line order (the order [`reorder`](Self::reorder) sets, new downloads last).
    /// The UI may rely on this order.
    #[must_use]
    pub fn list_downloads(&self) -> Vec<DownloadSummary> {
        self.in_download_order(Entry::summary)
    }

    /// The ids in [`list_downloads`](Self::list_downloads) order, without copying the rows.
    #[must_use]
    pub fn download_order(&self) -> Vec<DownloadId> {
        self.in_download_order(|entry| entry.row.id)
    }

    fn in_download_order<T>(&self, project: impl Fn(&Entry) -> T) -> Vec<T> {
        let state = self.lock();
        let mut entries: Vec<&Entry> = state.visible().collect();
        let queue_index = |id: QueueId| state.queues.iter().position(|s| s.queue.id == id);
        entries.sort_by_key(|e| (queue_index(e.row.queue), e.position));
        entries.into_iter().map(project).collect()
    }

    /// One download, as [`list_downloads`](Self::list_downloads) shows it.
    ///
    /// # Errors
    ///
    /// [`CoreError::DownloadNotFound`] when there is no download `id`.
    pub fn get_download(&self, id: DownloadId) -> Result<DownloadSummary> {
        Ok(self.lock().entry(id)?.summary())
    }

    /// What happened to download `id` after it was added, oldest first (D236).
    ///
    /// # Errors
    ///
    /// [`CoreError::DownloadNotFound`] when there is no download `id`.
    pub fn activity(&self, id: DownloadId) -> Result<Vec<Happened>> {
        Ok(self.lock().entry(id)?.activity.events().to_vec())
    }

    /// Adds a download from the app itself (paste, Add dialog, command palette) and
    /// returns its id. Its row arrives with the next `DownloadsChanged` event and is
    /// in [`list_downloads`](Self::list_downloads) at once.
    ///
    /// # Errors
    ///
    /// [`CoreError::InvalidUrl`] for a link that is not http, https or FTP;
    /// [`CoreError::QueueNotFound`] for an unknown queue; [`CoreError::Path`] when the
    /// folder does not resolve; [`CoreError::Invalid`] for a file name that cannot be
    /// used; and [`CoreError::Closed`] once the manager has shut down.
    pub async fn add_download(&self, request: AddRequest) -> Result<DownloadId> {
        let url = parse_url(request.url.as_str())?;
        let folder = request
            .folder
            .map(|f| self.inner.folders.resolve(&PortablePath(f)))
            .transpose()?;
        let placed = {
            let state = self.lock_open()?;
            let chosen = request.file_name.as_deref().map(naming::without_folders);
            let name = naming::file_name(chosen.as_deref(), &url)?;
            let candidate = Candidate {
                url: &url,
                file_name: &name,
                category: None,
            };
            state.place(QueueRequest::in_app(request.queue), &candidate)?
        };
        let added = self
            .insert(NewEntry {
                fetch: Fetch::typed(url),
                wanted: Wanted {
                    file_name: request.file_name,
                    folder,
                    ..Wanted::default()
                },
                placed,
                start: request.start,
                kind: Kind::File { video_check: true },
            })
            .await?;
        match added {
            Some(row) => Ok(row.id),
            None => Err(CoreError::Internal(
                "a download without a handover was matched to one".into(),
            )),
        }
    }

    /// Pauses a download. A paused download only starts again when resumed.
    ///
    /// # Errors
    ///
    /// [`CoreError::DownloadNotFound`] when there is no download `id`, and
    /// [`CoreError::Closed`] once the manager has shut down.
    pub fn pause(&self, id: DownloadId) -> Result<()> {
        let mut state = self.lock_open()?;
        let entry = state.entry_mut(id)?;
        if !self.stop_run(entry, Stop::Pause) && entry.row.status == DownloadStatus::Queued {
            entry.row.status = DownloadStatus::Paused;
            self.save(&mut state, id);
            self.reconcile(&mut state);
        }
        Ok(())
    }

    /// Puts a paused or failed download back in line; it starts when its queue has room.
    ///
    /// # Errors
    ///
    /// [`CoreError::WrongState`] for a download that has finished,
    /// [`CoreError::DownloadNotFound`] when there is no download `id`, and
    /// [`CoreError::Closed`] once the manager has shut down.
    pub fn resume(&self, id: DownloadId) -> Result<()> {
        self.requeue(id)
    }

    /// Tries a failed download again, keeping what was already downloaded when the
    /// server allows it.
    ///
    /// # Errors
    ///
    /// The errors of [`resume`](Self::resume).
    pub fn retry(&self, id: DownloadId) -> Result<()> {
        self.requeue(id)
    }

    /// Stops a download and deletes what was downloaded so far. It stays in the
    /// list as cancelled, so it can be tried again.
    ///
    /// # Errors
    ///
    /// [`CoreError::WrongState`] for a download that has finished,
    /// [`CoreError::DownloadNotFound`] when there is no download `id`, and
    /// [`CoreError::Closed`] once the manager has shut down.
    pub fn cancel(&self, id: DownloadId) -> Result<()> {
        let mut state = self.lock_open()?;
        let entry = state.entry_mut(id)?;
        if entry.row.status == DownloadStatus::Completed {
            return Err(CoreError::WrongState(
                "This download has already finished, so there is nothing to cancel.",
            ));
        }
        self.close_questions_of(&mut state, id);
        let entry = state.entry_mut(id)?;
        if self.stop_run(entry, Stop::Cancel) {
            return Ok(());
        }
        if entry.row.status != DownloadStatus::Cancelled {
            mark_cancelled(entry);
            self.discard_partial(&mut state, id);
            give_up_the_name(&mut state, id);
            self.save(&mut state, id);
            self.reconcile(&mut state);
        }
        Ok(())
    }

    /// Removes downloads from the list, stopping them first. The partial files of an unfinished download are always deleted; the file of a completed download, with its subtitle files, goes to the Recycle Bin or the trash only with [`RemoveFiles::Delete`] (D231). Answers how many finished files could not go to the trash and stay in their folder. Ids that no longer exist are ignored.
    ///
    /// # Errors
    ///
    /// [`CoreError::Closed`] once the manager has shut down. Partial files that cannot be
    /// deleted are logged, not reported.
    ///
    /// Runs to the end even when the caller stops waiting.
    pub async fn remove(&self, ids: &[DownloadId], completed: RemoveFiles) -> Result<usize> {
        // From here on nothing can resume, move or start them, so once their runs
        // have stopped they stay stopped.
        let (under_way, private) = {
            let mut state = self.lock_open()?;
            let private = any_private(&state, ids);
            self.begin_removing(&mut state, ids);
            (removal_under_way(&mut state), private)
        };
        let (manager, ids) = (self.clone(), ids.to_vec());
        self.to_the_end(super::private_sessions::private_scope(
            private,
            async move {
                let _under_way = under_way;
                manager.finish_removing(&ids, completed).await
            },
        ))
        .await
    }

    /// Marks downloads as being removed and takes them off the saved list, so a quit before the removal ends cannot bring them back. Their files stay until [`finish_removing`](Self::finish_removing), which a quit waits for; the next start finishes what a kill cut short (D134).
    pub(super) fn begin_removing(&self, state: &mut State, ids: &[DownloadId]) {
        let mut begun = Vec::new();
        for id in ids {
            if let Ok(entry) = state.entry_mut(*id) {
                entry.hold.begin_remove();
                begun.push(*id);
                if (entry.row.status != DownloadStatus::Completed && entry.owns_partial())
                    || entry.files.moving.is_some()
                {
                    let deletion = entry.pending_deletion();
                    state.pending_deletions.insert(*id, deletion);
                }
            }
        }
        if state
            .link_refresh
            .as_ref()
            .is_some_and(|watch| begun.contains(&watch.id))
        {
            state.link_refresh = None;
        }
        // Before the rows go: a kill between the two leaves a row, whose files the next start spares.
        self.save_pending_deletions(state);
        self.inner.store.delete_downloads(begun);
    }

    /// Stops downloads being removed and waits for their runs, moves and cancellation cleanups.
    async fn wait_until_stopped(&self, ids: &[DownloadId]) {
        // The engine must close its files before they can be deleted, and a move to
        // another folder must finish so the right files are deleted. A cancellation
        // still deleting at this path must finish before removal gives up the name.
        loop {
            let mut waits = Vec::new();
            {
                let mut state = self.lock();
                for id in ids {
                    let Some(entry) = state.downloads.get_mut(id).filter(|e| e.hold.is_removing())
                    else {
                        continue;
                    };
                    waits.extend(entry.hold.move_under_way());
                    waits.extend(entry.cleanup.clone());
                    if let Some(run) = &entry.run {
                        waits.push(run.exited.clone());
                        self.stop_run(entry, Stop::Remove);
                    }
                }
            }
            if waits.is_empty() {
                break;
            }
            for done in waits {
                done.cancelled().await;
            }
        }
    }

    /// Removes downloads already marked as being removed, once their runs and moves have ended, answering how many finished files stayed in their folder. Carries on after a shutdown began, as the removal was already promised.
    async fn finish_removing(&self, ids: &[DownloadId], completed: RemoveFiles) -> Result<usize> {
        self.wait_until_stopped(ids).await;

        let mut finished_files = Vec::new();
        let mut subtitles = Vec::new();
        let (mut partials, mut removed, mut leaving) = (Vec::new(), Vec::new(), Vec::new());
        {
            let mut state = self.lock();
            for id in ids {
                if !state
                    .downloads
                    .get(id)
                    .is_some_and(|e| e.hold.is_removing())
                {
                    continue;
                }
                self.close_questions_of(&mut state, *id);
                let Some(entry) = state.remove_entry(*id) else {
                    continue;
                };
                self.inner.page_readings.forget(*id);
                leaving.push((entry.path().to_path_buf(), *id));
                if entry.row.status == DownloadStatus::Completed {
                    if completed == RemoveFiles::Delete {
                        let file = entry.path().to_path_buf();
                        if !entry.files.sidecars.is_empty() {
                            subtitles.push((*id, file.clone(), entry.files.sidecars));
                        }
                        finished_files.push(file);
                    }
                } else if entry.owns_partial() {
                    // An unfinished download has no file of its own at its final
                    // path yet; whatever is there belongs to someone else.
                    // A move may have changed the path since the removal began.
                    let deletion = entry.pending_deletion();
                    partials.extend(Partial::both_places(&deletion));
                    leaving.extend(deletion.moving_to.iter().map(|to| (to.clone(), *id)));
                    state.pending_deletions.insert(*id, deletion);
                }
                removed.push(*id);
            }
            if removed.is_empty() {
                return Ok(0);
            }
            self.save_pending_deletions(&state);
            finished_files = files_no_row_lists(&state, finished_files);
            // Only with the file itself: another row may keep it.
            for (id, file, beside) in subtitles {
                if finished_files.contains(&file) {
                    let beside = files_no_row_lists(&state, beside);
                    leaving.extend(beside.iter().map(|path| (path.clone(), id)));
                    finished_files.extend(beside);
                }
            }
            // After that check, which reads a claim as another download's. A new download's name must not meet files about to be deleted.
            leaving.retain(|(path, id)| state.claimed.reserve(path, *id));
            self.emit(UiEvent::DownloadsRemoved(removed.clone()));
            // Their queue may be done now; the ticker says so.
            self.inner.rows_changed.notify_one();
            self.reconcile(&mut state);
        }
        #[cfg(test)]
        let before_deleting = self.before_deleting();
        let left_in_place = self
            .blocking(move || {
                #[cfg(test)]
                if let Some(hook) = before_deleting {
                    hook();
                }
                let left = wirecatch_files::discard::to_trash(&finished_files);
                for partial in &partials {
                    partial.delete();
                }
                Ok(left)
            })
            .await?;
        let mut state = self.lock();
        state
            .pending_deletions
            .retain(|id, _| !removed.contains(id));
        self.save_pending_deletions(&state);
        for (path, id) in &leaving {
            state.claimed.release(path, *id);
        }
        Ok(left_in_place)
    }

    pub(super) fn save_pending_deletions(&self, state: &State) {
        self.inner
            .store
            .save_pending_deletions(state.pending_deletions.values().cloned().collect());
    }

    /// Hides downloads at once, as [`remove`](Self::remove) does, and finishes
    /// removing them in the background.
    pub(super) fn remove_in_background(&self, ids: Vec<DownloadId>) {
        self.remove_in_background_locked(&mut self.lock(), ids);
    }

    /// Begins removal while the caller's decision is still protected by the manager lock.
    pub(super) fn remove_in_background_locked(&self, state: &mut State, ids: Vec<DownloadId>) {
        let private = any_private(state, &ids);
        self.begin_removing(state, &ids);
        let under_way = removal_under_way(state);
        let manager = self.clone();
        self.spawn(super::private_sessions::private_scope(
            private,
            async move {
                let _under_way = under_way;
                if let Err(e) = manager.finish_removing(&ids, RemoveFiles::Keep).await {
                    warn!(error = %e, "could not finish removing a download");
                }
            },
        ));
    }

    /// Gives a download a fresh link, for example after the old one expired, from `from`, which
    /// decides whose link it is and so whether it may reach the local network (D39, D43.5). What
    /// was already downloaded is kept as long as the server can continue a download and still serves the same file, except for
    /// a video read from a page, whose work folder belongs to one link and is cleared for another.
    /// A link to another site (scheme, host or port) does not get the browser's
    /// cookies and credentials for the old one; the user agent and harmless
    /// headers such as the preferred language are kept.
    ///
    /// # Errors
    ///
    /// [`CoreError::InvalidUrl`] for a link that is not http, https or FTP,
    /// [`CoreError::WrongState`] for a download that has finished or whose files
    /// a failed move left split between two folders,
    /// [`CoreError::DownloadNotFound`] when there is no download `id`, and
    /// [`CoreError::Closed`] once the manager has shut down.
    pub fn refresh_link(&self, id: DownloadId, url: &str, from: LinkFrom) -> Result<()> {
        let url = parse_url(url)?;
        let mut state = self.lock_open()?;
        self.replace_link(&mut state, id, &url, Replacement::Pasted(from))?;
        state.stop_watching_link(id);
        Ok(())
    }

    /// The common link change, with fresh request context when it came from the browser.
    pub(super) fn replace_link(
        &self,
        state: &mut State,
        id: DownloadId,
        url: &Url,
        replacement: Replacement,
    ) -> Result<()> {
        let entry = state.entry_mut(id)?;
        if entry.row.status == DownloadStatus::Completed {
            return Err(CoreError::WrongState(
                "This download has already finished, so its link cannot be changed.",
            ));
        }
        entry.refuse_if_stranded()?;
        self.close_questions_of(state, id);
        state.handovers.forget_takeovers_of(id);
        let replacements: Vec<_> = state
            .unfinished()
            .filter(|entry| entry.replaces == Some(id))
            .map(|entry| entry.row.id)
            .collect();
        for replacement in replacements {
            if let Ok(entry) = state.entry_mut(replacement) {
                entry.replaces = None;
                self.save(state, replacement);
            }
        }
        let entry = state.entry_mut(id)?;
        entry.replaces = None;
        match replacement {
            Replacement::Pasted(from) => {
                let same_site =
                    Url::parse(&entry.row.url).is_ok_and(|old| old.origin() == url.origin());
                if !same_site {
                    entry.origin.headers = headers::for_another_site(&entry.origin.headers);
                }
                entry.expect = None;
                if from == LinkFrom::Person {
                    entry.chosen_by = ChosenBy::Person;
                }
            }
            Replacement::Captured {
                mut origin,
                chosen_by,
                expect,
            } => {
                origin.sign_in_refreshed_at = Some(self.inner.clock.unix_millis());
                entry.origin = origin;
                entry.chosen_by = chosen_by;
                entry.expect = expect;
            }
        }
        entry.row.url = url.to_string();
        entry.row.error = None;
        // A running download restarts on the new link; the engine continues the part file.
        if !self.stop_run(entry, Stop::Requeue) {
            entry.row.status = DownloadStatus::Queued;
        }
        // A reading made with the earlier sign-in is not reused.
        self.inner.page_readings.forget(id);
        self.save(state, id);
        self.reconcile(state);
        Ok(())
    }

    /// Moves unfinished downloads to the end of another queue. Running ones restart there, under
    /// that queue's limits, continuing their part files. Completed downloads keep their queue.
    ///
    /// # Errors
    ///
    /// [`CoreError::QueueNotFound`] or [`CoreError::DownloadNotFound`] when the queue
    /// or one of the downloads does not exist, in which case nothing moves; and
    /// [`CoreError::Closed`] once the manager has shut down.
    pub fn move_to_queue(&self, ids: &[DownloadId], queue: QueueId) -> Result<()> {
        let mut state = self.lock_open()?;
        state.slot(queue)?;
        for id in ids {
            state.entry(*id)?;
        }
        for id in ids {
            let position = state.ids.position();
            if let Some(entry) = state.downloads.get_mut(id)
                && can_move_to_queue(&entry.row, queue)
            {
                entry.row.queue = queue;
                entry.row.queue_reason = QueueReason::Picked;
                entry.position = position;
                self.stop_run(entry, Stop::Requeue);
                self.save(&mut state, *id);
            }
        }
        self.reconcile(&mut state);
        Ok(())
    }

    /// Puts the given downloads of `queue` in this order. They take the places in
    /// line they held between them; other downloads keep theirs.
    ///
    /// # Errors
    ///
    /// [`CoreError::QueueNotFound`] or [`CoreError::DownloadNotFound`] for an unknown
    /// queue or download, [`CoreError::Invalid`] when a download is in another queue or
    /// appears twice, and [`CoreError::Closed`] once the manager has shut down. Nothing
    /// changes on an error.
    pub fn reorder(&self, queue: QueueId, ids_in_order: &[DownloadId]) -> Result<()> {
        let mut state = self.lock_open()?;
        state.slot(queue)?;
        let mut places = Vec::with_capacity(ids_in_order.len());
        for id in ids_in_order {
            let entry = state.entry(*id)?;
            if entry.row.queue != queue {
                return Err(CoreError::Invalid(
                    "Only downloads of the same queue can be put in order together.".into(),
                ));
            }
            places.push(entry.position);
        }
        places.sort_unstable();
        places.dedup();
        if places.len() != ids_in_order.len() {
            return Err(CoreError::Invalid(
                "Each download can appear only once in the new order.".into(),
            ));
        }
        for (id, position) in ids_in_order.iter().zip(places) {
            if let Some(entry) = state.downloads.get_mut(id)
                && entry.position != position
            {
                entry.position = position;
                self.save(&mut state, *id);
            }
        }
        self.reconcile(&mut state);
        Ok(())
    }

    /// Pauses every download that is running or waiting.
    ///
    /// # Errors
    ///
    /// [`CoreError::Closed`] once the manager has shut down.
    pub fn pause_all(&self) -> Result<()> {
        let mut state = self.lock_open()?;
        let ids: Vec<DownloadId> = state.unfinished.iter().copied().collect();
        for id in ids {
            let Ok(entry) = state.entry_mut(id) else {
                continue;
            };
            // Not a choice about this download: one it is already stopping by stays.
            if entry
                .run
                .as_ref()
                .and_then(|run| run.stop)
                .is_some_and(Stop::is_users_choice)
            {
                continue;
            }
            if !self.stop_run(entry, Stop::Pause) && entry.row.status == DownloadStatus::Queued {
                entry.row.status = DownloadStatus::Paused;
                self.save(&mut state, id);
            }
        }
        // A paused download no longer waits for its queue: clear its reason now.
        self.reconcile(&mut state);
        Ok(())
    }

    /// Puts every paused download back in line.
    ///
    /// # Errors
    ///
    /// [`CoreError::Closed`] once the manager has shut down.
    pub fn resume_all(&self) -> Result<()> {
        let mut state = self.lock_open()?;
        let mut paused = Vec::new();
        for entry in state
            .downloads
            .values_mut()
            .filter(|e| !e.hold.is_removing())
        {
            if entry.is_running() {
                // Still stopping after a pause: it goes back in line once stopped.
                entry.requeue_when_stopped(AfterCancel::Stay);
            } else if entry.row.status == DownloadStatus::Paused {
                entry.row.status = DownloadStatus::Queued;
                paused.push(entry.row.id);
            }
        }
        for id in paused {
            self.close_questions_of(&mut state, id);
            self.save(&mut state, id);
        }
        self.reconcile(&mut state);
        Ok(())
    }

    /// Puts a paused, failed or cancelled download back in line. One that is still
    /// stopping goes back in line as soon as it has stopped. A cancelled download
    /// starts over.
    fn requeue(&self, id: DownloadId) -> Result<()> {
        let mut state = self.lock_open()?;
        state.entry_mut(id)?;
        self.close_questions_of(&mut state, id);
        // Trying again means the person has dealt with files a failed move left.
        state.release_stranded(id);
        let entry = state.entry_mut(id)?;
        if entry.is_running() {
            entry.requeue_when_stopped(AfterCancel::Restart);
            return Ok(());
        }
        match entry.row.status {
            DownloadStatus::Completed => {
                Err(CoreError::WrongState("This download has already finished."))
            }
            DownloadStatus::Paused | DownloadStatus::Failed | DownloadStatus::Cancelled => {
                mark_requeued(entry);
                self.save(&mut state, id);
                self.reconcile(&mut state);
                Ok(())
            }
            DownloadStatus::Queued
            | DownloadStatus::Connecting
            | DownloadStatus::Downloading
            | DownloadStatus::Processing => Ok(()),
        }
    }

    /// Adds a download: picks its file name, category and a path no other download holds, then lets it start if its queue has room. Returns the new row, or `None` for a capture whose handover is already known (a retry from the extension, or two copies racing), which adds nothing.
    pub(super) async fn insert(&self, new: NewEntry) -> Result<Option<DownloadSummary>> {
        let (dir, name, category) = self.destination(&new)?;
        // If another add claimed the same path meanwhile, look again.
        loop {
            // Asked of the live set, under a short lock per name tried: a copy of the set for
            // each add makes a bulk add quadratic (CORE-10).
            let (dir, name, manager) = (dir.clone(), name.clone(), self.clone());
            let path = self
                .blocking(move || {
                    // Not `unique_path`: a file on disk is for the setting to judge once the name is final (D96), and a name changed for it here would hide it from that.
                    Ok(naming::unclaimed_path(&dir, &name, |path: &Path| {
                        manager.lock().claimed.contains(path)
                    }))
                })
                .await?;

            let mut state = self.lock_open()?;
            if new
                .kind
                .handover()
                .is_some_and(|h| state.handovers.get(h).is_some())
            {
                return Ok(None);
            }
            // Two captures of one link can both have found no download to join, off the lock.
            let session = super::private_sessions::session_of(&new.fetch.origin);
            if let Some(handover) = new.kind.handover()
                && self
                    .join_unfinished_locked(
                        &mut state,
                        handover,
                        new.fetch.url.as_str(),
                        session.as_deref(),
                        &new.fetch.origin,
                    )
                    .is_some()
            {
                return Ok(None);
            }
            if state.claimed.contains(&path) {
                continue;
            }
            state.slot(new.placed.queue)?;
            return self.add_entry(&mut state, new, &path, category).map(Some);
        }
    }

    /// Where a new download goes: its folder, its file name and its category.
    fn destination(&self, new: &NewEntry) -> Result<(PathBuf, String, Category)> {
        let state = self.lock_open()?;
        state.slot(new.placed.queue)?;
        let wanted = &new.wanted;
        let chosen = wanted.file_name.as_deref().map(naming::without_folders);
        let name = naming::file_name(
            chosen.as_deref().or(wanted.hint_name.as_deref()),
            &new.fetch.url,
        )?;
        let category = wanted
            .category
            .unwrap_or_else(|| wirecatch_settings::category_of(&state.settings, &name));
        let dir = match &wanted.folder {
            Some(folder) => folder.clone(),
            None => state.folder_for(new.placed.queue, category, &self.inner.folders)?,
        };
        Ok((dir, name, category))
    }

    /// Puts `new` in the list at `path`, lets it start if its queue has room, and remembers its handover; returns its row.
    fn add_entry(
        &self,
        state: &mut State,
        new: NewEntry,
        path: &Path,
        category: Category,
    ) -> Result<DownloadSummary> {
        let NewEntry {
            fetch,
            wanted,
            placed,
            start,
            kind,
        } = new;
        let private_session = super::private_sessions::session_of(&fetch.origin);
        self.refused_private_session(private_session.as_deref())?;
        let id = self.allocate_download(state, &kind);
        let (receipt, expect, media, video_check) = kind.into_parts();
        let replaces = match &receipt {
            Some(CaptureReceipt::Confirmed(handovers)) => state.handovers.take_replaced(handovers),
            _ => None,
        };
        let position = state.ids.position();
        let row = DownloadSummary {
            id,
            url: fetch.url.to_string(),
            file_name: crate::naming::file_name_of(path),
            path: path.to_string_lossy().into_owned(),
            queue: placed.queue,
            queue_reason: placed.reason,
            category,
            status: if start {
                DownloadStatus::Queued
            } else {
                DownloadStatus::Paused
            },
            total: None,
            done: 0,
            speed: 0,
            connections: 0,
            eta_secs: None,
            error: None,
            added_at: self.inner.clock.unix_millis(),
            completed_at: None,
            waiting: None,
            media: media.as_ref().map(|m| m.summary.clone()),
            processing: None,
            proxy: None,
            private: private_session.is_some(),
        };
        let media_job = media.and_then(|m| m.job);
        // The path is a guess until the server answers with its own name; a
        // media job's is final.
        state.insert_entry(Entry {
            seen: Seen::of(&row),
            row,
            position,
            origin: fetch.origin,
            chosen_by: fetch.chosen_by,
            naming: NameChoice {
                settled: media_job.is_some(),
                writing: false,
                name: wanted.file_name,
                folder: wanted.folder.map(|f| f.to_string_lossy().into_owned()),
            },
            expect,
            replaces,
            run: None,
            resume_first: false,
            through_proxy: None,
            cleanup: None,
            hold: Hold::Free,
            destination: super::state::DestinationAnswer::default(),
            plain_name: None,
            confirmed_name: wanted.confirmed_name,
            next_run: NextRun::Continues,
            offered_file: false,
            stranded: None,
            files: DownloadFiles::default(),
            media_job,
            video_check,
            activity: Activity::default(),
            private_session,
        });
        self.finish_adding_entry(state, id, receipt)
    }

    fn finish_adding_entry(
        &self,
        state: &mut State,
        id: DownloadId,
        receipt: Option<CaptureReceipt>,
    ) -> Result<DownloadSummary> {
        self.save(state, id);
        self.reconcile(state);
        let row = state.entry(id)?.summary();
        if let Some(CaptureReceipt::Automatic(handover)) = receipt {
            remember_handover(state, &handover, &row);
            if row.status == DownloadStatus::Queued {
                self.accept_captured_file(state, &handover, id);
            } else if capture_action(&row) == AddAction::Queued {
                state.handovers.discard_replacement(&handover);
            }
        }
        Ok(row)
    }

    fn allocate_download(&self, state: &mut State, kind: &Kind) -> DownloadId {
        let id = state.ids.download();
        if let Kind::Media {
            reading: Some((read_at, info)),
            ..
        } = kind
        {
            self.inner.page_readings.put(
                id,
                (*read_at, info.clone()),
                self.inner.clock.unix_millis(),
                &self.inner.stopped,
            );
        }
        self.inner.store.save_last_ids(state.ids.last());
        id
    }
}

/// Whether any of `ids` is a private download: removing it then logs nothing about its files (D280).
fn any_private(state: &State, ids: &[DownloadId]) -> bool {
    ids.iter().any(|id| {
        state
            .downloads
            .get(id)
            .is_some_and(|entry| entry.row.private)
    })
}

/// Parses a link, accepting http, https and the FTP family (`ftp`, `ftps` for
/// implicit TLS, `ftpes` for explicit TLS), which the engine downloads too.
pub(super) fn parse_url(raw: &str) -> Result<Url> {
    let trimmed = raw.trim();
    Url::parse(trimmed)
        .ok()
        .filter(|url| {
            wirecatch_engine::url::is_supported(url)
                && url.host_str().is_some_and(|h| !h.is_empty())
        })
        .map(wirecatch_engine::url::with_normal_host)
        .ok_or_else(|| CoreError::InvalidUrl(trimmed.to_string()))
}

/// Parses a web link (http or https only), for media pages and streams.
pub(super) fn parse_web_url(raw: &str) -> Result<Url> {
    parse_url(raw)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .ok_or_else(|| CoreError::InvalidUrl(raw.trim().to_string()))
}

/// Keeps a quit waiting until what it returns is dropped.
fn removal_under_way(state: &mut State) -> impl Send + use<> {
    state.removals.retain(|done| !done.is_cancelled());
    let done = CancellationToken::new();
    state.removals.push(done.clone());
    done.drop_guard()
}

/// `files` of removed finished downloads, each once, without those another finished row lists or another download holds (D118).
fn files_no_row_lists(state: &State, mut files: Vec<PathBuf>) -> Vec<PathBuf> {
    if files.is_empty() {
        return files;
    }
    let mut seen: HashSet<String> = state
        .downloads
        .values()
        .filter(|e| e.row.status == DownloadStatus::Completed)
        .map(|e| naming::key(e.path()))
        .collect();
    files.retain(|file| !state.claimed.contains(file) && seen.insert(naming::key(file)));
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    /// So a refusal of a local address and a `<local>` queue rule read what a connection will reach.
    #[test]
    fn an_ftp_links_host_reaches_every_check_in_its_normal_form() {
        let host = |raw: &str| parse_url(raw).unwrap().host_str().unwrap().to_owned();
        assert_eq!(host("ftps://%31%32%37.0.0.1/a"), "127.0.0.1");
        assert_eq!(host("ftps://2130706433/a"), "127.0.0.1");
        assert_eq!(host("ftps://FILES.Home.Arpa/a.zip"), "files.home.arpa");
    }

    #[test]
    fn web_and_ftp_links_are_accepted() {
        assert!(parse_url(" https://example.com/a.zip ").is_ok());
        assert!(parse_url("http://example.com").is_ok());
        for ftp in [
            "ftp://example.com/a",
            "ftps://example.com/a",
            "ftpes://u:p@example.com/a",
        ] {
            assert!(parse_url(ftp).is_ok(), "{ftp}");
            assert!(parse_web_url(ftp).is_err(), "{ftp}");
        }
        for bad in [
            "sftp://example.com/a",
            "file:///etc/passwd",
            "not a url",
            "",
            "http://",
        ] {
            assert!(
                matches!(parse_url(bad), Err(CoreError::InvalidUrl(_))),
                "{bad}"
            );
        }
    }
}
