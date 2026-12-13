//! Creating, editing, ordering and deleting queues.

use std::collections::BTreeSet;

use wirecatch_protocol::QueueId;
use wirecatch_protocol::app::{Queue, QueueSettings, QueueStatus, Setting, UiEvent};
use wirecatch_protocol::rules::{AddDownloads, DraftRules, LinkMatch, LinkTrial, QueueReason};
use wirecatch_protocol::wire::{Event, QueueSummary};
use wirecatch_queues::rules;

use super::Manager;
use super::downloads::parse_url;
use super::media::MediaStage;
use super::placement::{Placed, QueueRequest};
use super::state::{QueueSlot, State, Stop};
use crate::error::{CoreError, Result};

impl Manager {
    /// Every queue, in sidebar order. The default queue is always there.
    #[must_use]
    pub fn list_queues(&self) -> Vec<Queue> {
        self.lock().queue_list()
    }

    /// Queue names and ids, as socket clients see them.
    #[must_use]
    pub fn queue_summaries(&self) -> Vec<QueueSummary> {
        self.lock().queue_summaries()
    }

    /// Where `trial`'s link would go by the rules, saved or as one queue's editor has them (D72.5, D72.7); drafted rules are checked as saving checks them.
    pub fn try_link(&self, trial: &LinkTrial) -> Result<LinkMatch> {
        let url = parse_url(&trial.url)?;
        let draft = trial.draft.clone().map(checked_draft).transpose()?;
        Ok(self.lock_open()?.try_link(&url, draft.as_ref()))
    }

    /// Adds a running queue, last in the sidebar.
    pub fn create_queue(&self, settings: QueueSettings) -> Result<Queue> {
        let mut state = self.lock_open()?;
        wirecatch_settings::check_queue_count(state.queues.len() + 1)?;
        let settings = wirecatch_settings::validate_queue(settings, &self.inner.folders)?;
        ensure_name_free(&state, &settings.name, None)?;
        ensure_proxy_saved(&state, &settings)?;
        let queue = Queue {
            id: state.ids.queue(),
            is_default: false,
            settings,
            status: QueueStatus::default(),
        };
        self.inner.store.save_last_ids(state.ids.last());
        state.queues.push(QueueSlot::new(queue.clone()));
        self.queues_changed(&mut state);
        Ok(queue)
    }

    /// Replaces queue `id`'s settings; new limits apply to running downloads at once.
    pub fn update_queue(&self, id: QueueId, settings: QueueSettings) -> Result<()> {
        self.edit_queue(id, settings, None)
    }

    /// Saves a queue editor's draft. If the switch stayed at its opening value, keep any
    /// change made in the sidebar, even when its event has not reached the editor yet.
    pub fn edit_queue(
        &self,
        id: QueueId,
        settings: QueueSettings,
        opened_rules: Option<bool>,
    ) -> Result<()> {
        let mut settings = wirecatch_settings::validate_queue(settings, &self.inner.folders)?;
        let mut state = self.lock_open()?;
        ensure_name_free(&state, &settings.name, Some(id))?;
        ensure_proxy_saved(&state, &settings)?;
        let slot = state.slot_mut(id)?;
        if let AddDownloads::Auto(draft) = &mut settings.add_downloads
            && Some(draft.enabled) == opened_rules
            && let AddDownloads::Auto(saved) = &slot.queue.settings.add_downloads
        {
            draft.enabled = saved.enabled;
        }
        apply_to_slot(slot, settings);
        self.queues_changed(&mut state);
        Ok(())
    }

    /// Changes just the rules switch. A menu opened before a save must not put back the
    /// previous settings or restore rules the person removed.
    pub fn set_queue_rules_enabled(&self, id: QueueId, enabled: bool) -> Result<()> {
        let mut state = self.lock_open()?;
        let AddDownloads::Auto(rules) = &mut state.slot_mut(id)?.queue.settings.add_downloads
        else {
            return Ok(());
        };
        if rules.enabled == enabled {
            return Ok(());
        }
        rules.enabled = enabled;
        self.queues_changed(&mut state);
        Ok(())
    }

    /// Pauses or resumes a queue. A paused queue starts nothing, including
    /// downloads added later, and its running downloads stop and wait. Resuming it
    /// lets those continue, but not downloads the user paused one by one. Pausing
    /// also ends a "start now" run.
    ///
    /// # Errors
    ///
    /// [`CoreError::QueueNotFound`] when there is no queue `id`, and
    /// [`CoreError::Closed`] once the manager has shut down.
    pub fn set_queue_paused(&self, id: QueueId, paused: bool) -> Result<()> {
        let mut state = self.lock_open()?;
        let status = &mut state.slot_mut(id)?.queue.status;
        status.paused = paused;
        if paused {
            status.running_outside_schedule = false;
        }
        self.queues_changed(&mut state);
        Ok(())
    }

    /// Runs a queue now, ignoring its schedule, until it has nothing left to do or
    /// is paused; then its schedule applies again. Starting a paused queue now also
    /// resumes it.
    ///
    /// # Errors
    ///
    /// [`CoreError::QueueNotFound`] when there is no queue `id`, and
    /// [`CoreError::Closed`] once the manager has shut down.
    pub fn start_queue_now(&self, id: QueueId) -> Result<()> {
        let mut state = self.lock_open()?;
        let status = &mut state.slot_mut(id)?.queue.status;
        status.paused = false;
        status.running_outside_schedule = true;
        self.queues_changed(&mut state);
        Ok(())
    }

    /// Deletes a queue. Its downloads move to the end of the default queue, and
    /// captures and videos waiting for an answer that were meant for it go there too.
    ///
    /// # Errors
    ///
    /// [`CoreError::DefaultQueue`] for the default queue, [`CoreError::QueueNotFound`]
    /// when there is no queue `id`, and [`CoreError::Closed`] once the manager has shut
    /// down.
    pub fn delete_queue(&self, id: QueueId) -> Result<()> {
        let mut state = self.lock_open()?;
        if state.slot(id)?.queue.is_default {
            return Err(CoreError::DefaultQueue);
        }
        state.queues.retain(|s| s.queue.id != id);
        state.batches.forget_queue(id);
        let fallback = state.default_queue();
        let mut moved: Vec<_> = state
            .downloads
            .values()
            .filter(|e| e.row.queue == id)
            .map(|e| (e.position, e.row.id))
            .collect();
        moved.sort_unstable();
        for (_, download) in moved {
            let position = state.ids.position();
            if let Some(entry) = state.downloads.get_mut(&download) {
                entry.row.queue = fallback;
                entry.row.queue_reason = QueueReason::DefaultQueue;
                entry.position = position;
                self.stop_run(entry, Stop::Requeue);
            }
            self.save(&mut state, download);
        }
        // Captures waiting for the user's answer go with them.
        for waiting in state.pending.values_mut() {
            if waiting.capture.queue == id {
                waiting.capture.queue = fallback;
                waiting.capture.queue_reason = QueueReason::DefaultQueue;
            }
        }
        for waiting in state.media.values_mut() {
            if waiting.placed.queue == id {
                waiting.placed = Placed {
                    queue: fallback,
                    reason: QueueReason::DefaultQueue,
                };
                if let MediaStage::Ready { choice, .. } = &mut waiting.stage {
                    choice.queue = fallback;
                    choice.queue_reason = QueueReason::DefaultQueue;
                }
            }
            waiting.request = match waiting.request {
                QueueRequest::Picked(queue) if queue == id => QueueRequest::App,
                QueueRequest::Browser(Some(queue)) if queue == id => QueueRequest::Browser(None),
                other => other,
            };
        }
        if state.settings.extension.default_queue == id {
            let mut settings = state.settings.clone();
            settings.extension.default_queue = fallback;
            self.apply_settings(&mut state, settings);
        }
        self.queues_changed(&mut state);
        Ok(())
    }

    /// Puts the queues in `order`, the sidebar's, which also settles ties between rules (D72.9); `order` names every queue once, the default queue first.
    pub fn set_queue_order(&self, order: &[QueueId]) -> Result<()> {
        let mut state = self.lock_open()?;
        if order.first() != Some(&state.default_queue()) {
            return Err(CoreError::Invalid(
                "The default queue stays first in the list.".into(),
            ));
        }
        let current: BTreeSet<QueueId> = state.queues.iter().map(|s| s.queue.id).collect();
        let named: BTreeSet<QueueId> = order.iter().copied().collect();
        if named != current || named.len() != order.len() {
            return Err(CoreError::Invalid(
                "The queues changed while you were moving them. Try again.".into(),
            ));
        }
        let mut slots = std::mem::take(&mut state.queues);
        slots.sort_by_key(|s| order.iter().position(|id| *id == s.queue.id));
        state.queues = slots;
        self.publish_queues(&state);
        Ok(())
    }

    /// Saves the queues, tells everyone, and re-plans with the new limits.
    pub(super) fn queues_changed(&self, state: &mut State) {
        self.publish_queue_edits(state);
        self.reconcile(state);
    }

    pub(super) fn publish_queue_edits(&self, state: &State) {
        self.publish_queues(state);
        self.inner.queues_changed.notify_one();
    }

    /// Saves the queues and tells the UI and every socket client.
    pub(super) fn publish_queues(&self, state: &State) {
        self.inner.store.save_queues(state.queue_list());
        self.emit(UiEvent::QueuesChanged(state.queue_list()));
        self.emit_wire(Event::QueuesChanged(state.queue_summaries()));
        // The popup's queue choice names them.
        self.publish_shell(state);
    }
}

fn ensure_proxy_saved(state: &State, settings: &QueueSettings) -> Result<()> {
    match settings.proxy {
        Setting::Own(proxy) => Ok(wirecatch_settings::proxy::check_use(
            proxy,
            &state.proxy_servers,
        )?),
        Setting::Global => Ok(()),
    }
}

/// A changed schedule ends the run of the old one.
pub(super) fn apply_to_slot(slot: &mut QueueSlot, settings: QueueSettings) {
    let old = &slot.queue.settings;
    if old.schedule != settings.schedule {
        slot.schedule_changed = true;
        slot.queue.status.running_until_empty = false;
    }
    if old.speed_limit != settings.speed_limit {
        slot.limiter.set_limit(settings.speed_limit.own());
    }
    slot.queue.settings = settings;
}

fn ensure_name_free(state: &State, name: &str, except: Option<QueueId>) -> Result<()> {
    if state.queue_name_taken(name, except) {
        return Err(CoreError::Invalid(format!(
            "A queue named \"{name}\" already exists. Choose another name."
        )));
    }
    Ok(())
}

/// `draft` with its rules as saving keeps them, or why they cannot be kept.
fn checked_draft(mut draft: DraftRules) -> Result<DraftRules> {
    if let AddDownloads::Auto(written) = draft.add_downloads {
        draft.add_downloads =
            AddDownloads::Auto(rules::checked(written).map_err(CoreError::Invalid)?);
    }
    Ok(draft)
}
