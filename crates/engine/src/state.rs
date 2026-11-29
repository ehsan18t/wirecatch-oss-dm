//! The resume file kept next to a part file.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::abandon::Abandoned;
use crate::error::{IoAction, IoContext, Result};
use crate::http::Validators;
use crate::segment::ByteRange;

const VERSION: u32 = 1;

/// The largest resume file read: 16 MiB. A resume file lists the ranges still
/// to fetch, at most a few per connection (some hundred bytes); anything near
/// this size was not written by the engine, and reading it whole could take a
/// lot of memory.
const MAX_STATE_BYTES: u64 = 16 * crate::units::MIB;

/// Why a resume file could not be used. The download then starts over.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LoadError {
    /// The file could not be read; [`io::ErrorKind::NotFound`] when there is none.
    #[error("it cannot be read")]
    Read(#[source] io::Error),
    /// The file is larger than any resume file the engine writes.
    #[error("it is larger than {MAX_STATE_BYTES} bytes")]
    TooLarge,
    /// The file is not a resume file, or is damaged.
    #[error("it is damaged")]
    Parse(#[source] serde_json::Error),
    /// The file was written by a version of the engine that keeps another format.
    #[error("it has format {0}, which this version does not read")]
    Version(u32),
}

/// The link the resume file at `path` was made for (the one asked for, before redirects), when it is a resume file this version of the engine reads. Lets a caller tell whose partial download a part file belongs to without knowing the file's format.
///
/// # Errors
///
/// The file is there and could not be read, which says nothing about whose it is.
pub fn resume_file_url(path: &Path) -> io::Result<Option<String>> {
    match ResumeState::load(path) {
        Ok(state) => Ok(Some(state.url)),
        Err(LoadError::Read(e)) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(LoadError::Read(e)) => Err(e),
        Err(_) => Ok(None),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResumeState {
    pub version: u32,
    /// The URL the user asked for (before redirects). Used to match a rerun.
    pub url: String,
    pub total: Option<u64>,
    /// Whether the server accepted byte ranges. Without them nothing can resume.
    pub ranged: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// Byte ranges not yet on disk.
    pub remaining: Vec<ByteRange>,
    /// With no `total`: the length the server's whole answer came to, once it has ended.
    #[serde(default)]
    pub ended_at: Option<u64>,
}

impl ResumeState {
    pub fn new(
        url: &str,
        total: Option<u64>,
        ranged: bool,
        validators: &Validators,
        remaining: Vec<ByteRange>,
    ) -> Self {
        Self {
            version: VERSION,
            url: url.to_string(),
            total,
            ranged,
            etag: validators.etag.clone(),
            last_modified: validators.last_modified.clone(),
            remaining,
            ended_at: None,
        }
    }

    /// Reads the resume file at `path`.
    pub fn load(path: &Path) -> Result<Self, LoadError> {
        let file = File::open(path).map_err(LoadError::Read)?;
        let mut raw = Vec::new();
        file.take(MAX_STATE_BYTES + 1)
            .read_to_end(&mut raw)
            .map_err(LoadError::Read)?;
        if raw.len() as u64 > MAX_STATE_BYTES {
            return Err(LoadError::TooLarge);
        }
        let state: Self = serde_json::from_slice(&raw).map_err(LoadError::Parse)?;
        if state.version != VERSION {
            return Err(LoadError::Version(state.version));
        }
        Ok(state)
    }

    /// Writes to a temporary file first and flushes it to the disk before it
    /// replaces the old one, so neither a crash nor a power cut leaves a torn
    /// or empty resume file: at worst the previous one stays, which lists more
    /// to fetch, never less. A download `abandoned` during that flush replaces
    /// nothing and removes its temporary file.
    pub fn save(&self, path: &Path, abandoned: &Abandoned) -> Result<()> {
        let tmp = crate::naming::resume_temp_path(path);
        let write = || -> io::Result<()> {
            let json = serde_json::to_vec(self).map_err(io::Error::other)?;
            {
                let mut file = crate::storage::created_hidden(
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create(true)
                        .truncate(true),
                )
                .open(&tmp)?;
                file.write_all(&json)?;
                file.sync_data()?;
            }
            #[cfg(test)]
            abandoned.slow_step_done();
            if abandoned.is_set() {
                return std::fs::remove_file(&tmp);
            }
            std::fs::rename(&tmp, path)
        };
        write().context(IoAction::SaveResume, path)
    }

    /// Whether this state can continue a download the server now describes as
    /// `ranged`, `total` and `current`. Any change in size or validators means
    /// the file on the server changed and the old bytes are useless; ranges
    /// that cannot belong to the file mean the resume file is damaged.
    pub fn can_resume(&self, ranged: bool, total: Option<u64>, current: &Validators) -> bool {
        let same_file = self.same_file(ranged, total, current);
        if same_file && !total.is_some_and(|total| self.ranges_fit(total)) {
            warn!("the resume file lists ranges that cannot belong to the file; starting over");
            return false;
        }
        same_file
    }

    /// Whether the saved ranges can belong to a file of `total` bytes: each one
    /// non-empty and inside the file, in order, none overlapping the next. The
    /// engine writes no other kind, so any other came from outside it (a hand
    /// edit, a torn write) and is not to be trusted.
    fn ranges_fit(&self, total: u64) -> bool {
        let mut floor = 0;
        self.remaining.iter().all(|range| {
            let fits = floor <= range.start && range.start < range.end && range.end <= total;
            floor = range.end;
            fits
        })
    }

    /// Whether the server describes the same file this state was saved for.
    fn same_file(&self, ranged: bool, total: Option<u64>, current: &Validators) -> bool {
        self.ranged && ranged && total.is_some() && self.describes(total, current)
    }

    /// Whether this state says all of a file the server still describes as `total` and `current` is on disk, which needs no ranges. Only with a known size: the finish sets the part file to the size it is given.
    pub fn holds_all_of(&self, total: Option<u64>, current: &Validators) -> bool {
        self.remaining.is_empty() && total.is_some() && self.describes(total, current)
    }

    /// Whether `total` and `current` are what this state was saved with.
    pub fn describes(&self, total: Option<u64>, current: &Validators) -> bool {
        let same = |saved: &Option<String>, now: &Option<String>| match (saved, now) {
            (Some(a), Some(b)) => a == b,
            (None, None) => true,
            // A validator that appeared or vanished counts as a change.
            _ => false,
        };
        self.total == total
            && same(&self.etag, &current.etag)
            && same(&self.last_modified, &current.last_modified)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abandon::Abandonment;

    fn validators(etag: Option<&str>) -> Validators {
        Validators {
            etag: etag.map(str::to_string),
            ..Validators::default()
        }
    }

    #[test]
    fn round_trip_and_resume_rules() {
        let dir = wirecatch_test_support::private_dir("state").unwrap();
        let path = dir.path().join("f.bin.wcstate");
        let v = validators(Some("\"abc\""));
        let remaining = vec![ByteRange {
            start: 10,
            end: 100,
        }];
        let abandonment = Abandonment::new();
        ResumeState::new("https://x/f", Some(100), true, &v, remaining.clone())
            .save(&path, &abandonment.flag())
            .unwrap();

        let loaded = ResumeState::load(&path).unwrap();
        assert_eq!(loaded.remaining, remaining);
        assert!(loaded.can_resume(true, Some(100), &v));
        assert!(!loaded.can_resume(false, Some(100), &v));
        assert!(!loaded.can_resume(true, Some(101), &v));
        assert!(!loaded.can_resume(true, Some(100), &validators(Some("\"def\""))));
        assert!(!loaded.can_resume(true, Some(100), &validators(None)));
        dir.remove().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_hidden_resume_file_and_a_hidden_leftover_are_saved_over() {
        let dir = wirecatch_test_support::private_dir("state-hidden").unwrap();
        let path = dir.path().join("f.bin.wcstate");
        let live = Abandonment::new();
        let state = ResumeState::new("https://a/f", Some(4), true, &validators(None), vec![]);
        state.save(&path, &live.flag()).unwrap();
        assert!(wirecatch_test_support::is_hidden(&path));
        let leftover = crate::naming::resume_temp_path(&path);
        std::fs::write(&leftover, b"cut short").unwrap();
        crate::naming::set_hidden(&leftover, true);
        state.save(&path, &live.flag()).unwrap();
        assert!(wirecatch_test_support::is_hidden(&path));
        assert!(!leftover.exists());
        dir.remove().unwrap();
    }

    #[test]
    fn a_resume_file_names_the_link_it_was_made_for() {
        let dir = wirecatch_test_support::private_dir("state-url").unwrap();
        let path = dir.path().join("f.bin.wcstate");
        assert_eq!(resume_file_url(&path).unwrap(), None, "no file");
        ResumeState::new(
            "https://x/f",
            Some(100),
            true,
            &validators(None),
            Vec::new(),
        )
        .save(&path, &Abandonment::new().flag())
        .unwrap();
        assert_eq!(
            resume_file_url(&path).unwrap().as_deref(),
            Some("https://x/f")
        );
        for other in [VERSION - 1, VERSION + 1] {
            let mut state = ResumeState::new(
                "https://x/f",
                Some(100),
                true,
                &validators(None),
                Vec::new(),
            );
            state.version = other;
            state.save(&path, &Abandonment::new().flag()).unwrap();
            assert!(
                matches!(ResumeState::load(&path), Err(LoadError::Version(v)) if v == other),
                "format {other}"
            );
            assert_eq!(
                resume_file_url(&path).unwrap(),
                None,
                "a resume file of format {other}"
            );
        }
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(
            resume_file_url(&path).is_err(),
            "a file that cannot be read"
        );
        dir.remove().unwrap();
    }

    /// The owner of a download dropped while its resume file is flushed may already have deleted its files.
    #[test]
    fn a_download_dropped_while_its_resume_file_is_flushed_leaves_none() {
        let dir = wirecatch_test_support::private_dir("state-dropped").unwrap();
        let path = dir.path().join("f.bin.wcstate");
        let abandonment = Abandonment::new();
        let abandoned = abandonment.flag();
        abandoned.drop_after_slow_step();
        ResumeState::new(
            "https://x/f",
            Some(100),
            true,
            &validators(None),
            Vec::new(),
        )
        .save(&path, &abandoned)
        .unwrap();
        assert_eq!(
            wirecatch_test_support::files_in(dir.path()),
            Vec::<String>::new(),
            "a dropped download wrote its resume file"
        );
        dir.remove().unwrap();
    }

    #[test]
    fn ranges_that_cannot_belong_to_the_file_are_not_resumed() {
        let v = validators(None);
        let state = |ranges: &[(u64, u64)]| {
            let remaining = ranges
                .iter()
                .map(|&(start, end)| ByteRange { start, end })
                .collect();
            ResumeState::new("https://x/f", Some(100), true, &v, remaining)
        };
        for fits in [&[][..], &[(0, 100)], &[(0, 10), (10, 20), (90, 100)]] {
            assert!(state(fits).can_resume(true, Some(100), &v), "{fits:?}");
        }
        for damaged in [
            &[(0, 101)][..],
            &[(5, 5)],
            &[(9, 5)],
            &[(0, 50), (40, 60)],
            &[(50, 60), (0, 10)],
            &[(u64::MAX - 1, u64::MAX)],
        ] {
            assert!(
                !state(damaged).can_resume(true, Some(100), &v),
                "{damaged:?}"
            );
        }
    }

    /// A download of unknown size cannot resume; its resume file is set aside
    /// without a warning that its ranges are damaged.
    #[test]
    fn an_unknown_size_is_not_taken_for_damaged_ranges() {
        let (logs, _capturing) = wirecatch_test_support::logs::Logs::capture();
        let v = validators(None);
        let unknown = ResumeState::new("https://x/f", None, true, &v, Vec::new());
        assert!(!unknown.can_resume(true, None, &v));
        let logged_info = logs
            .events()
            .iter()
            .any(|e| e.level <= tracing::Level::INFO);
        assert!(!logged_info, "{}", logs.text());

        // The capture works: damaged ranges of a known size are logged.
        let damaged = ResumeState::new(
            "https://x/f",
            Some(10),
            true,
            &v,
            vec![ByteRange { start: 5, end: 50 }],
        );
        assert!(!damaged.can_resume(true, Some(10), &v));
        assert!(
            logs.text().contains("cannot belong to the file"),
            "{}",
            logs.text()
        );
    }

    #[test]
    fn an_oversized_resume_file_is_not_read() {
        let dir = wirecatch_test_support::private_dir("state-size").unwrap();
        let path = dir.path().join("f.bin.wcstate");
        // Sparse: no 16 MiB is written.
        File::create(&path)
            .unwrap()
            .set_len(MAX_STATE_BYTES + 1)
            .unwrap();
        assert!(matches!(ResumeState::load(&path), Err(LoadError::TooLarge)));
        dir.remove().unwrap();
    }
}
