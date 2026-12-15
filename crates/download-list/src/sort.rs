//! The order of the downloads in each group. Up next always runs in queue order, and a queue's
//! line keeps the order it runs in. A sort by progress, speed or time left is taken when it is
//! chosen and whenever the list's downloads change, so rows never jump on a progress tick. A sort
//! by size places a running row by its size at the last layout, as a stream's size is an estimate.

use std::cmp::{Ordering, Reverse};
use std::collections::HashMap;

use wirecatch_protocol::DownloadId;
use wirecatch_protocol::app::DownloadSummary;

use super::Group;

/// What the list sorts by.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Key {
    /// Each download where its queue runs it; finished work newest first.
    #[default]
    QueueOrder,
    Name,
    Progress,
    Size,
    Speed,
    TimeLeft,
}

impl Key {
    pub const ALL: [Self; 6] = [
        Self::QueueOrder,
        Self::Name,
        Self::Progress,
        Self::Size,
        Self::Speed,
        Self::TimeLeft,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::QueueOrder => "Queue order",
            Self::Name => "Name",
            Self::Progress => "Progress",
            Self::Size => "Size",
            Self::Speed => "Speed",
            Self::TimeLeft => "Time left",
        }
    }

    /// Whether its values move on every progress tick.
    fn is_live(self) -> bool {
        matches!(self, Self::Progress | Self::Speed | Self::TimeLeft)
    }
}

/// The chosen sort.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Sort {
    pub key: Key,
    pub descending: bool,
}

/// A live sort's order, as it was when taken.
#[derive(Default)]
pub struct Frozen {
    sort: Option<Sort>,
    ranks: HashMap<DownloadId, usize>,
}

impl Sort {
    /// Choosing the same key reverses the order. Each choice takes fresh live values.
    pub fn choose(&mut self, key: Key, frozen: &mut Frozen) {
        self.descending = key == self.key && !self.descending;
        self.key = key;
        *frozen = Frozen::default();
    }

    /// Take live values over all downloads, even when the current view shows none of them.
    pub(super) fn apply(
        self,
        groups: &mut [Vec<usize>; Group::ALL.len()],
        downloads: &[DownloadSummary],
        frozen: &mut Frozen,
    ) {
        if self.key.is_live() {
            frozen.refresh(self, downloads);
        }
        for group in Group::ALL {
            let members = &mut groups[group.place()];
            if group == Group::UpNext || members.len() < 2 {
                continue;
            }
            match self.key {
                Key::QueueOrder => {
                    if group.is_over() {
                        members.sort_by_key(|index| Reverse(downloads[*index].completed_at));
                    }
                    if self.descending {
                        members.reverse();
                    }
                }
                Key::Name => {
                    let name = |index: &usize| downloads[*index].file_name.to_lowercase();
                    if self.descending {
                        members.sort_by_cached_key(|index| Reverse(name(index)));
                    } else {
                        members.sort_by_cached_key(name);
                    }
                }
                Key::Size => members.sort_by(|a, b| self.compare(&downloads[*a], &downloads[*b])),
                Key::Progress | Key::Speed | Key::TimeLeft => {
                    members.sort_by_key(|index| frozen.ranks.get(&downloads[*index].id).copied());
                }
            }
        }
    }

    fn compare(self, a: &DownloadSummary, b: &DownloadSummary) -> Ordering {
        match self.key {
            Key::QueueOrder | Key::Name => Ordering::Equal,
            Key::Progress => self.known(progress(a), progress(b)),
            Key::Size => self.known(a.total, b.total),
            Key::Speed => self.known(moving(a).map(|r| r.speed), moving(b).map(|r| r.speed)),
            Key::TimeLeft => self.known(
                moving(a).and_then(|r| r.eta_secs),
                moving(b).and_then(|r| r.eta_secs),
            ),
        }
    }

    /// Missing values go last in both directions.
    fn known<T: Ord>(self, a: Option<T>, b: Option<T>) -> Ordering {
        match (a, b) {
            (Some(a), Some(b)) if self.descending => b.cmp(&a),
            (Some(a), Some(b)) => a.cmp(&b),
            (a, b) => b.is_some().cmp(&a.is_some()),
        }
    }
}

/// How far a download is, as done over total, when its total is known.
fn progress(row: &DownloadSummary) -> Option<Fraction> {
    row.total
        .filter(|total| *total > 0)
        .map(|total| Fraction(row.done, total))
}

/// A download that moves data now.
fn moving(row: &DownloadSummary) -> Option<&DownloadSummary> {
    (row.speed > 0).then_some(row)
}

/// `done` over `total`, compared exactly.
#[derive(PartialEq, Eq)]
struct Fraction(u64, u64);

impl Ord for Fraction {
    fn cmp(&self, other: &Self) -> Ordering {
        (u128::from(self.0) * u128::from(other.1)).cmp(&(u128::from(other.0) * u128::from(self.1)))
    }
}

impl PartialOrd for Fraction {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Frozen {
    fn refresh(&mut self, sort: Sort, downloads: &[DownloadSummary]) {
        if self.sort != Some(sort)
            || self.ranks.len() != downloads.len()
            || downloads
                .iter()
                .any(|row| !self.ranks.contains_key(&row.id))
        {
            let mut order: Vec<&DownloadSummary> = downloads.iter().collect();
            order.sort_by(|a, b| sort.compare(a, b));
            self.ranks = order
                .iter()
                .enumerate()
                .map(|(rank, row)| (row.id, rank))
                .collect();
            self.sort = Some(sort);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wirecatch_protocol::app::DownloadStatus;

    fn row(id: i64, name: &str, total: Option<u64>, done: u64) -> DownloadSummary {
        let mut row = wirecatch_test_support::downloads::download(id);
        row.file_name = name.to_owned();
        row.total = total;
        row.done = done;
        row.status = DownloadStatus::Paused;
        row
    }

    fn sorted(sort: Sort, downloads: &[DownloadSummary]) -> Vec<i64> {
        let mut groups: [Vec<usize>; Group::ALL.len()] = Default::default();
        let mut frozen = Frozen::default();
        let place = Group::Paused.place();
        groups[place] = (0..downloads.len()).collect();
        sort.apply(&mut groups, downloads, &mut frozen);
        groups[place]
            .iter()
            .map(|index| downloads[*index].id.0)
            .collect()
    }

    #[test]
    fn a_download_without_a_value_goes_last_either_way() {
        let downloads = [
            row(1, "b", None, 0),
            row(2, "a", Some(100), 50),
            row(3, "c", Some(100), 10),
        ];
        let ascending = Sort {
            key: Key::Progress,
            descending: false,
        };
        let descending = Sort {
            key: Key::Progress,
            descending: true,
        };
        assert_eq!(sorted(ascending, &downloads), [3, 2, 1]);
        assert_eq!(sorted(descending, &downloads), [2, 3, 1]);
        let by_name = Sort {
            key: Key::Name,
            descending: false,
        };
        assert_eq!(sorted(by_name, &downloads), [2, 1, 3]);
    }

    #[test]
    fn names_keep_the_order_of_ties_in_both_directions() {
        let downloads = [
            row(1, "Été", None, 0),
            row(2, "Note", None, 0),
            row(3, "été", None, 0),
            row(4, "NOTE", None, 0),
        ];
        let mut sort = Sort {
            key: Key::Name,
            descending: false,
        };
        assert_eq!(sorted(sort, &downloads), [2, 4, 1, 3]);
        sort.descending = true;
        assert_eq!(sorted(sort, &downloads), [1, 3, 2, 4]);
    }

    #[test]
    fn choosing_speed_again_takes_a_fresh_order() {
        let mut downloads = [row(1, "a", None, 0), row(2, "b", None, 0)];
        for download in &mut downloads {
            download.status = DownloadStatus::Downloading;
        }
        downloads[0].speed = 10;
        downloads[1].speed = 50;
        let mut sort = Sort::default();
        let mut frozen = Frozen::default();
        let mut groups: [Vec<usize>; Group::ALL.len()] = Default::default();
        let place = Group::Downloading.place();
        groups[place] = vec![0, 1];
        sort.choose(Key::Speed, &mut frozen);
        sort.apply(&mut groups, &downloads, &mut frozen);
        downloads[0].speed = 90;
        sort.apply(&mut groups, &downloads, &mut frozen);
        assert_eq!(groups[place], [0, 1], "a tick leaves the rows still");

        sort.choose(Key::Speed, &mut frozen);
        sort.apply(&mut groups, &downloads, &mut frozen);
        assert!(sort.descending);
        assert_eq!(
            groups[place],
            [0, 1],
            "descending uses the new speeds, not the reverse of stale ranks"
        );

        sort.choose(Key::Name, &mut frozen);
        sort.apply(&mut groups, &downloads, &mut frozen);
        sort.choose(Key::Speed, &mut frozen);
        sort.apply(&mut groups, &downloads, &mut frozen);
        assert_eq!(groups[place], [1, 0]);
    }
}
