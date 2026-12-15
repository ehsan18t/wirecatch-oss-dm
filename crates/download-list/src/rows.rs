//! The downloads as the windows keep them, in the manager's order, with what a window asks on
//! every progress tick kept ready, so a tick costs what changed and not the whole list.

use std::collections::{BTreeSet, HashMap};
use std::ops::Deref;

use wirecatch_protocol::app::{DownloadStatus, DownloadSummary, ProcessingStep};
use wirecatch_protocol::{DownloadId, QueueId};

use crate::Group;

/// Counts and sums over a set of downloads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub count: usize,
    groups: [usize; Group::ALL.len()],
    /// How fast what runs moves.
    pub speed: u64,
    /// The sizes of what runs and waits, when known.
    pub size: u64,
    /// How much of `size` is done.
    pub done: u64,
    /// How many of what runs and waits have no known size.
    pub unsized_rows: usize,
    /// How many of what runs are merging or converting.
    pub joining: usize,
    pub running: BTreeSet<DownloadId>,
}

/// The tally of a queue that holds no downloads.
static EMPTY: Tally = Tally {
    count: 0,
    groups: [0; Group::ALL.len()],
    speed: 0,
    size: 0,
    done: 0,
    unsized_rows: 0,
    joining: 0,
    running: BTreeSet::new(),
};

/// What one row adds to a tally beyond its counts.
#[derive(Default)]
struct Share {
    speed: u64,
    size: u64,
    done: u64,
    unsized_rows: usize,
    joining: usize,
}

impl Share {
    fn of(row: &DownloadSummary) -> Self {
        let group = Group::of(row.status);
        let running = group == Group::Downloading;
        let sized = (running || group == Group::UpNext).then_some(row.total);
        Self {
            speed: if running { row.speed } else { 0 },
            size: sized.flatten().unwrap_or(0),
            done: sized.flatten().map_or(0, |total| row.done.min(total)),
            unsized_rows: usize::from(sized == Some(None)),
            joining: usize::from(
                running
                    && (row.status == DownloadStatus::Processing
                        || row
                            .processing
                            .as_ref()
                            .is_some_and(|p| p.step == ProcessingStep::Joining)),
            ),
        }
    }
}

impl Tally {
    #[must_use]
    pub fn in_group(&self, group: Group) -> usize {
        self.groups[group.place()]
    }

    fn add(&mut self, row: &DownloadSummary) {
        let group = Group::of(row.status);
        self.count += 1;
        self.groups[group.place()] += 1;
        self.change_share(&Share::default(), &Share::of(row));
        if group == Group::Downloading {
            self.running.insert(row.id);
        }
    }

    fn take(&mut self, row: &DownloadSummary) {
        let group = Group::of(row.status);
        self.count -= 1;
        self.groups[group.place()] -= 1;
        self.change_share(&Share::of(row), &Share::default());
        if group == Group::Downloading {
            self.running.remove(&row.id);
        }
    }

    fn update(&mut self, old: &DownloadSummary, row: &DownloadSummary) {
        if Group::of(old.status) == Group::of(row.status) {
            // Removing and reinserting the same running id can allocate on every tick.
            self.change_share(&Share::of(old), &Share::of(row));
        } else {
            self.take(old);
            self.add(row);
        }
    }

    fn change_share(&mut self, old: &Share, new: &Share) {
        self.speed = self.speed - old.speed + new.speed;
        self.size = self.size - old.size + new.size;
        self.done = self.done - old.done + new.done;
        self.unsized_rows = self.unsized_rows - old.unsized_rows + new.unsized_rows;
        self.joining = self.joining - old.joining + new.joining;
    }
}

/// The download list. It reads as a slice; it changes only through its methods, which keep the
/// rest in step.
#[derive(Default)]
pub struct Rows {
    list: Vec<DownloadSummary>,
    places: HashMap<DownloadId, usize>,
    all: Tally,
    queues: HashMap<QueueId, Tally>,
    revision: u64,
    folder_revision: u64,
}

impl Deref for Rows {
    type Target = [DownloadSummary];

    fn deref(&self) -> &Self::Target {
        &self.list
    }
}

impl Rows {
    /// Starts over from the manager's full list.
    pub fn replace(&mut self, list: Vec<DownloadSummary>) {
        self.list = list;
        self.all = Tally::default();
        self.queues.clear();
        for row in &self.list {
            self.all.add(row);
            self.queues.entry(row.queue).or_default().add(row);
        }
        self.index();
        self.revision += 1;
    }

    /// Takes in `row`, as new or in place of the one with its id. Answers whether the row may now
    /// sit elsewhere in the manager's order, which no row says: it joined another queue's line, or
    /// came new behind another queue's row.
    pub fn put(&mut self, row: DownloadSummary) -> bool {
        let Some(place) = self.places.get(&row.id).copied() else {
            let misplaced = self.list.last().is_some_and(|last| last.queue != row.queue);
            let place = self.list.len();
            self.places.insert(row.id, place);
            self.all.add(&row);
            self.queues.entry(row.queue).or_default().add(&row);
            self.list.push(row);
            self.revision += 1;
            return misplaced;
        };
        let known = std::mem::replace(&mut self.list[place], row);
        let row = &self.list[place];
        if !sits_alike(&known, row) {
            self.revision += 1;
        }
        if known.path != row.path || (known.done == 0) != (row.done == 0) {
            self.folder_revision += 1;
        }
        self.all.update(&known, row);
        let queue = self.queues.entry(row.queue).or_default();
        if known.queue == row.queue {
            queue.update(&known, row);
            return false;
        }
        queue.add(row);
        self.leave_queue(&known);
        true
    }

    /// Puts the rows in the manager's order `ids`; rows it does not name yet stay after them.
    pub fn take_order(&mut self, ids: &[DownloadId]) {
        let ranks: HashMap<DownloadId, usize> = ids
            .iter()
            .enumerate()
            .map(|(rank, id)| (*id, rank))
            .collect();
        self.list
            .sort_by_key(|row| ranks.get(&row.id).copied().unwrap_or(usize::MAX));
        self.index();
        self.revision += 1;
    }

    pub fn remove(&mut self, ids: &[DownloadId]) {
        for id in ids {
            self.places.remove(id);
        }
        let mut list = std::mem::take(&mut self.list);
        let mut next = 0;
        list.retain(|row| {
            if let Some(place) = self.places.get_mut(&row.id) {
                *place = next;
                next += 1;
                true
            } else {
                self.all.take(row);
                self.leave_queue(row);
                false
            }
        });
        // At exactly half full, alternating one add and one removal could resize every time.
        if 2 * list.len() < list.capacity() {
            list.shrink_to_fit();
            self.places.shrink_to_fit();
        }
        self.list = list;
        self.revision += 1;
    }

    /// Puts `ids_in_order` in that order among the places they hold.
    pub fn reorder(&mut self, ids_in_order: &[DownloadId]) {
        let mut places = Vec::with_capacity(ids_in_order.len());
        places.extend(
            ids_in_order
                .iter()
                .filter_map(|id| self.places.get(id).copied()),
        );
        places.sort_unstable();
        let mut targets = places.into_iter();
        for id in ids_in_order {
            // A row may have left since the order was requested. It takes no place.
            if let Some(place) = self.places.get_mut(id)
                && let Some(target) = targets.next()
                && *place != target
            {
                let from = std::mem::replace(place, target);
                self.list.swap(from, target);
                self.places.insert(self.list[from].id, from);
            }
        }
        self.revision += 1;
    }

    #[must_use]
    pub fn find(&self, id: DownloadId) -> Option<&DownloadSummary> {
        self.list.get(*self.places.get(&id)?)
    }

    /// Every download's tally.
    #[must_use]
    pub fn tally(&self) -> &Tally {
        &self.all
    }

    #[must_use]
    pub fn tally_of(&self, queue: QueueId) -> &Tally {
        self.queues.get(&queue).unwrap_or(&EMPTY)
    }

    /// The tally of each queue that holds downloads.
    pub fn queue_tallies(&self) -> impl Iterator<Item = (QueueId, &Tally)> {
        self.queues.iter().map(|(queue, tally)| (*queue, tally))
    }

    /// Moves whenever the list's grouping or order may differ; a progress tick leaves it.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Moves when a download changes paths or starts or stops having bytes on disk.
    #[must_use]
    pub fn folder_revision(&self) -> u64 {
        self.folder_revision
    }

    fn index(&mut self) {
        self.places = self
            .list
            .iter()
            .enumerate()
            .map(|(place, row)| (row.id, place))
            .collect();
    }

    fn leave_queue(&mut self, row: &DownloadSummary) {
        if let Some(tally) = self.queues.get_mut(&row.queue) {
            tally.take(row);
            if tally.count == 0 {
                self.queues.remove(&row.queue);
            }
        }
    }
}

/// Whether two states of a row group, sort and search alike. What runs moves only its figures, a
/// stream's `total` among them as it is estimated; a row at rest shows both in its day's total.
fn sits_alike(a: &DownloadSummary, b: &DownloadSummary) -> bool {
    a.status == b.status
        && a.queue == b.queue
        && a.file_name == b.file_name
        && a.url == b.url
        && a.completed_at == b.completed_at
        && (Group::of(a.status) == Group::Downloading || (a.done == b.done && a.total == b.total))
}

#[cfg(test)]
impl<'a> FromIterator<&'a DownloadSummary> for Tally {
    fn from_iter<I: IntoIterator<Item = &'a DownloadSummary>>(rows: I) -> Self {
        let mut tally = Self::default();
        for row in rows {
            tally.add(row);
        }
        tally
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wirecatch_protocol::UnixMillis;
    use wirecatch_test_support::downloads::download;

    fn row(id: i64, queue: i64, status: DownloadStatus, speed: u64) -> DownloadSummary {
        DownloadSummary {
            queue: QueueId(queue),
            status,
            speed,
            total: Some(100),
            done: 10,
            ..download(id)
        }
    }

    fn rows(list: Vec<DownloadSummary>) -> Rows {
        let mut rows = Rows::default();
        rows.replace(list);
        rows
    }

    /// Every kept figure equals a fresh count of the list.
    fn assert_in_step(rows: &Rows) {
        assert_eq!(*rows.tally(), rows.iter().collect::<Tally>());
        let queues: BTreeSet<QueueId> = rows.iter().map(|row| row.queue).collect();
        assert_eq!(rows.queue_tallies().count(), queues.len());
        for queue in queues {
            let fresh: Tally = rows.iter().filter(|row| row.queue == queue).collect();
            assert_eq!(*rows.tally_of(queue), fresh);
        }
        for (place, row) in rows.iter().enumerate() {
            assert_eq!(rows.places.get(&row.id), Some(&place));
        }
    }

    #[test]
    fn the_figures_stay_in_step_through_every_change() {
        use DownloadStatus::{Completed, Downloading, Failed, Paused, Processing, Queued};
        let mut rows = rows(vec![
            row(1, 1, Downloading, 500),
            row(2, 1, Queued, 0),
            row(3, 2, Completed, 0),
        ]);
        assert_in_step(&rows);
        assert_eq!(rows.tally().size, 200);
        assert_eq!(rows.tally().done, 20);
        assert_eq!(rows.tally().running, BTreeSet::from([DownloadId(1)]));
        rows.put(row(1, 1, Downloading, 900));
        assert_in_step(&rows);
        assert_eq!(rows.tally().speed, 900);
        rows.put(row(1, 2, Processing, 0));
        assert_in_step(&rows);
        assert_eq!(rows.tally_of(QueueId(1)).size, 100);
        assert_eq!(rows.tally_of(QueueId(2)).size, 100);
        rows.put(row(1, 2, Downloading, 900));
        assert_in_step(&rows);
        rows.put(row(2, 2, Processing, 0));
        assert_in_step(&rows);
        assert_eq!(rows.tally().joining, 1);
        rows.put(DownloadSummary {
            total: None,
            ..row(4, 3, Queued, 0)
        });
        assert_in_step(&rows);
        assert_eq!(rows.tally_of(QueueId(3)).unsized_rows, 1);
        rows.put(row(4, 3, Failed, 0));
        assert_in_step(&rows);
        assert_eq!(rows.tally_of(QueueId(3)).unsized_rows, 0);
        rows.reorder(&[DownloadId(3), DownloadId(1)]);
        assert_in_step(&rows);
        rows.remove(&[DownloadId(4), DownloadId(2)]);
        assert_in_step(&rows);
        assert_eq!(*rows.tally_of(QueueId(3)), Tally::default());
        rows.put(row(1, 2, Paused, 0));
        assert_in_step(&rows);
        assert!(rows.tally().running.is_empty());
    }

    #[test]
    fn a_row_is_found_by_its_id_after_its_place_changed() {
        let mut rows = rows(vec![
            row(1, 1, DownloadStatus::Queued, 0),
            row(2, 1, DownloadStatus::Queued, 0),
            row(4, 2, DownloadStatus::Queued, 0),
            row(3, 1, DownloadStatus::Queued, 0),
        ]);
        rows.remove(&[DownloadId(1), DownloadId(1)]);
        rows.reorder(&[DownloadId(1), DownloadId(3), DownloadId(2)]);
        let order: Vec<i64> = rows.iter().map(|row| row.id.0).collect();
        assert_eq!(order, [3, 4, 2]);
        assert_in_step(&rows);
        assert_eq!(rows.find(DownloadId(2)).map(|row| row.id.0), Some(2));
        assert!(rows.find(DownloadId(1)).is_none());
    }

    #[test]
    fn a_progress_tick_leaves_the_revision_and_a_change_of_place_moves_it() {
        let mut rows = rows(vec![row(1, 1, DownloadStatus::Downloading, 500)]);
        let start = rows.revision();
        rows.put(DownloadSummary {
            done: 60,
            eta_secs: Some(3),
            ..row(1, 1, DownloadStatus::Downloading, 900)
        });
        assert_eq!(rows.revision(), start);
        rows.put(row(1, 1, DownloadStatus::Paused, 0));
        assert_ne!(rows.revision(), start);
        let paused = rows.revision();
        rows.put(row(2, 1, DownloadStatus::Queued, 0));
        assert_ne!(rows.revision(), paused);
    }

    #[test]
    fn the_first_bytes_change_folder_availability_without_moving_the_list() {
        let downloading = DownloadSummary {
            done: 0,
            ..row(1, 1, DownloadStatus::Downloading, 0)
        };
        let mut rows = rows(vec![downloading.clone()]);
        let list = rows.revision();
        let folders = rows.folder_revision();
        rows.put(DownloadSummary {
            done: 1,
            ..downloading
        });
        assert_eq!(rows.revision(), list);
        assert_ne!(rows.folder_revision(), folders);
    }

    #[test]
    fn a_row_that_changes_queue_asks_for_the_managers_order() {
        let mut rows = rows(vec![
            row(1, 1, DownloadStatus::Queued, 0),
            row(2, 2, DownloadStatus::Queued, 0),
        ]);
        assert!(!rows.put(row(1, 1, DownloadStatus::Paused, 0)));
        assert!(rows.put(row(1, 2, DownloadStatus::Paused, 0)));
        assert_in_step(&rows);
        rows.remove(&[DownloadId(1), DownloadId(2)]);
        assert_in_step(&rows);
    }

    #[test]
    fn a_new_row_asks_for_the_order_only_behind_another_queue() {
        let mut rows = rows(Vec::new());
        assert!(!rows.put(row(1, 1, DownloadStatus::Queued, 0)));
        assert!(!rows.put(row(2, 1, DownloadStatus::Queued, 0)));
        assert!(rows.put(row(3, 2, DownloadStatus::Queued, 0)));
    }

    #[test]
    fn the_managers_order_moves_rows_and_keeps_unnamed_ones_last() {
        let mut rows = rows(vec![
            row(3, 2, DownloadStatus::Queued, 0),
            row(1, 1, DownloadStatus::Queued, 0),
            row(4, 2, DownloadStatus::Queued, 0),
            row(2, 1, DownloadStatus::Queued, 0),
        ]);
        let before = rows.revision();
        rows.take_order(&[DownloadId(2), DownloadId(1)]);
        let order: Vec<i64> = rows.iter().map(|row| row.id.0).collect();
        assert_eq!(order, [2, 1, 3, 4]);
        assert_ne!(rows.revision(), before);
        assert_in_step(&rows);
    }

    #[test]
    fn a_stream_moving_its_estimated_size_leaves_the_revision() {
        let mut rows = rows(vec![row(1, 1, DownloadStatus::Downloading, 500)]);
        let start = rows.revision();
        rows.put(DownloadSummary {
            total: Some(900),
            done: 50,
            ..row(1, 1, DownloadStatus::Downloading, 500)
        });
        assert_eq!(rows.revision(), start);
    }

    #[test]
    fn each_field_the_list_reads_moves_the_revision() {
        type Change = (&'static str, fn(&mut DownloadSummary));
        let changes: [Change; 7] = [
            ("status", |row| row.status = DownloadStatus::Failed),
            ("queue", |row| row.queue = QueueId(2)),
            ("file name", |row| row.file_name = "other.zip".to_owned()),
            ("link", |row| {
                row.url = "https://example.com/other".to_owned();
            }),
            ("size", |row| row.total = Some(999)),
            ("finished at", |row| {
                row.completed_at = Some(UnixMillis(row.added_at.0 + 1));
            }),
            ("done at rest", |row| row.done = 99),
        ];
        for (field, change) in changes {
            let start = row(1, 1, DownloadStatus::Paused, 0);
            let mut rows = rows(vec![start.clone()]);
            let before = rows.revision();
            let mut moved = start;
            change(&mut moved);
            rows.put(moved);
            assert_ne!(rows.revision(), before, "{field}");
        }
    }

    #[test]
    fn a_queue_without_downloads_has_an_empty_tally() {
        assert_eq!(*rows(Vec::new()).tally_of(QueueId(9)), Tally::default());
    }
}
