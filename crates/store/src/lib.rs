//! SQLite persistence (D17). One connection lives on a dedicated thread; async code
//! hands it writes through a channel and never waits on the disk.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::config::DbConfig;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tracing::{debug, error, warn};
use wirecatch_engine::numeric::saturating_cast;
use wirecatch_protocol::app::{
    AppSettings, DownloadStatus, DownloadSummary, MediaSummary, Queue, QueueStatus, UserError,
};
use wirecatch_protocol::extension::Header;
use wirecatch_protocol::extension::MediaKind;
use wirecatch_protocol::{DownloadId, QueueId, UnixMillis};

use wirecatch_files::{FileError, owner_only, with_suffix};
use wirecatch_records::activity::Activity;
use wirecatch_records::answers::Answers;
use wirecatch_records::batch::StoredBatch;
use wirecatch_records::files::{DownloadFiles, PendingDeletion};
use wirecatch_records::media::{MediaJob, StoredMedia, unreadable};
use wirecatch_records::origin::{Origin, without_sign_in};
use wirecatch_records::proxy::{Logins, SavedProxyServer};
use wirecatch_sites::local_network::ChosenBy;

mod error;

pub use error::{Result, StoreError};

/// File name of the database inside the data folder (`config/product.toml`).
pub use wirecatch_product::DATABASE_FILE;

/// Schema changes, applied in order. Entry `n` moves the schema to version `n + 1`.
/// Never edit a released entry; append a new one.
const MIGRATIONS: &[&str] = &[
    r"
    CREATE TABLE queues (
        id             INTEGER PRIMARY KEY,
        position       INTEGER NOT NULL,
        name           TEXT    NOT NULL,
        max_concurrent INTEGER NOT NULL,
        speed_limit    INTEGER,
        schedule       TEXT,
        is_default     INTEGER NOT NULL
    );
    CREATE TABLE downloads (
        id           INTEGER PRIMARY KEY,
        url          TEXT    NOT NULL,
        path         TEXT    NOT NULL,
        queue_id     INTEGER NOT NULL,
        position     INTEGER NOT NULL,
        category     TEXT    NOT NULL,
        status       TEXT    NOT NULL,
        total        INTEGER,
        done         INTEGER NOT NULL,
        error        TEXT,
        added_at     INTEGER NOT NULL,
        completed_at INTEGER,
        origin       TEXT    NOT NULL
    );
    CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
",
    r"
    ALTER TABLE queues ADD COLUMN paused INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE queues ADD COLUMN running_outside_schedule INTEGER NOT NULL DEFAULT 0;
",
    r"
    ALTER TABLE downloads ADD COLUMN settled INTEGER NOT NULL DEFAULT 1;
    ALTER TABLE downloads ADD COLUMN chosen_name TEXT;
    ALTER TABLE downloads ADD COLUMN chosen_folder TEXT;
",
    r"
    ALTER TABLE downloads ADD COLUMN media TEXT;
",
    // D23 (2026-10-11): every browser download now opens its own window before it starts, so
    // `ask_before_download` is on by default. That default changed before the first release,
    // while stored settings still held the old one (off) that nobody chose on purpose, so the
    // setting is switched on once, here. Turning it off afterwards is kept: this runs once.
    r"
    UPDATE settings
    SET value = json_set(value, '$.extension.ask_before_download', json('true'))
    WHERE key = 'app' AND json_valid(value);
",
    // Where a failed move left some of a download's files (`Entry::stranded`).
    r"
    ALTER TABLE downloads ADD COLUMN stranded TEXT;
",
    // Who chose a download's link (`ChosenBy`, D34.5). Downloads stored before
    // it was kept are taken to be a website's: the rule that fails closed.
    r"
    ALTER TABLE downloads ADD COLUMN chosen_by TEXT NOT NULL DEFAULT 'website';
",
    // D52: when each queue tells the person its downloads finished, and how they are told,
    // which replaces the notification switch: on became a notification, off nothing.
    r"
    ALTER TABLE queues ADD COLUMN notify TEXT NOT NULL DEFAULT 'each_download';
    UPDATE settings
    SET value = json_set(
        json_remove(value, '$.notify_on_complete'),
        '$.notify_on_finish',
        CASE json_extract(value, '$.notify_on_complete') WHEN 0 THEN 'nothing' ELSE 'notification' END
    )
    WHERE key = 'app' AND json_valid(value) AND json_type(value, '$.notify_on_complete') IS NOT NULL;
",
    // A negative speed limit or a schedule that is not JSON becomes none; a schedule of another
    // shape makes the queue unreadable, and its downloads join the default queue.
    r"
    ALTER TABLE queues RENAME TO queues_before_settings;
    CREATE TABLE queues (
        id                       INTEGER PRIMARY KEY,
        position                 INTEGER NOT NULL,
        is_default               INTEGER NOT NULL,
        paused                   INTEGER NOT NULL,
        running_outside_schedule INTEGER NOT NULL,
        settings                 TEXT    NOT NULL
    );
    INSERT INTO queues (id, position, is_default, paused, running_outside_schedule, settings)
    SELECT id, position, is_default, paused, running_outside_schedule,
           json_object(
               'name', name,
               'max_concurrent', max_concurrent,
               'speed_limit', CASE WHEN speed_limit >= 0 THEN speed_limit END,
               'schedule', CASE WHEN json_valid(schedule) THEN json(schedule) END,
               'notify', notify
           )
    FROM queues_before_settings;
    DROP TABLE queues_before_settings;
",
    // D72.11: every queue follows the app in downloads at once, speed limit and connections.
    r#"
    UPDATE queues
    SET settings = json_set(
        settings,
        '$.description', '',
        '$.max_concurrent', json('{"source":"global"}'),
        '$.speed_limit', json('{"source":"global"}'),
        '$.connections', json('{"source":"global"}')
    )
    WHERE json_valid(settings);
"#,
    // D72.8: why each stored download is in its queue; one stored before is read as in the default queue.
    r"
    ALTER TABLE downloads ADD COLUMN queue_reason TEXT;
",
    // D72.2: every stored queue is manual.
    r#"
    UPDATE queues
    SET settings = json_set(settings, '$.add_downloads', json('{"kind":"manual"}'))
    WHERE json_valid(settings);
"#,
    // D73.9: the proxy is profiles, so D71's manual proxies and their passwords go, and every
    // queue follows the app's proxy and exceptions.
    r#"
    DELETE FROM settings WHERE key = 'proxy_passwords';
    UPDATE settings SET value = json_remove(value, '$.proxy')
    WHERE key = 'app' AND json_valid(value);
    UPDATE queues
    SET settings = json_set(
        settings,
        '$.proxy', json('{"source":"global"}'),
        '$.exceptions', json('{"source":"global"}')
    )
    WHERE json_valid(settings);
"#,
    // D73.3: the proxy a download's last run started through, as text.
    r"
    ALTER TABLE downloads ADD COLUMN proxy_label TEXT;
",
    // Whether a run has begun writing to a download's path (`NameChoice::writing`). Downloads stored before it was kept count as not: at worst one is fetched again.
    r"
    ALTER TABLE downloads ADD COLUMN writing INTEGER NOT NULL DEFAULT 0;
",
    // What was decided about a download (`Answers`). Rows stored before it was kept have no answers.
    r"
    ALTER TABLE downloads ADD COLUMN answers TEXT NOT NULL DEFAULT '{}';
",
    // The files a download has besides its own path, and a move of them under way (`DownloadFiles`).
    r"
    ALTER TABLE downloads ADD COLUMN files TEXT NOT NULL DEFAULT '{}';
",
    // Whether a schedule without a stop time is in a run (`QueueStatus`, D155).
    r"
    ALTER TABLE queues ADD COLUMN running_until_empty INTEGER NOT NULL DEFAULT 0;
",
    // What happened to a download after it was added (`Activity`, D236). Rows stored before it was kept have none.
    r"
    ALTER TABLE downloads ADD COLUMN activity TEXT NOT NULL DEFAULT '[]';
",
    // D270: a type folder inside the download folder follows it once written as plain names. Builds
    // before it wrote the defaults as `{Downloads}/Video`; a folder picked by hand is a full path.
    // A scalar subquery returns text, so mark its array as JSON before json_set embeds it.
    r"
    UPDATE settings
    SET value = json_set(value, '$.categories', json((
        WITH rules AS (
            SELECT rule.key AS at, rule.value AS rule,
                json_extract(rule.value, '$.folder') AS folder,
                json_extract(settings.value, '$.default_folder') AS base
            FROM json_each(settings.value, '$.categories') AS rule
        ), tails AS (
            SELECT at, rule, CASE
                WHEN folder = base THEN ''
                WHEN substr(folder, 1, length(base) + 1) = base || '/'
                    THEN ltrim(substr(folder, length(base) + 2), '/\')
            END AS tail
            FROM rules
        )
        SELECT json_group_array(json(CASE
            WHEN tail IS NOT NULL AND substr(tail, 1, 1) <> '.'
                AND instr(tail, '/.') = 0 AND instr(tail, '\.') = 0
                THEN json_set(rule, '$.folder', tail)
            ELSE rule
        END) ORDER BY at)
        FROM tails
    )))
    WHERE key = 'app' AND json_valid(value)
        AND json_type(value, '$.categories') = 'array'
        AND json_extract(value, '$.default_folder') LIKE '{%';
",
];

const SETTINGS_KEY: &str = "app";
const LAST_IDS_KEY: &str = "last_ids";
const BATCHES_KEY: &str = "queue_batches";
const PENDING_DELETIONS_KEY: &str = "pending_deletions";
const PROXY_LOGINS_KEY: &str = "proxy_passwords";
const PROXY_SERVERS_KEY: &str = "proxy_servers";

/// The highest download, queue and proxy server ids ever handed out, so an id is not reused after
/// the newest one was deleted. When this value cannot be read, ids go on from the highest still in
/// the list, so a deleted one's can come back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastIds {
    pub download: i64,
    pub queue: i64,
    #[serde(default)]
    pub proxy_server: i64,
}

/// One download as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredDownload {
    pub summary: DownloadSummary,
    /// Order within its queue; lower runs first.
    pub position: i64,
    pub origin: Origin,
    pub chosen_by: ChosenBy,
    pub naming: NameChoice,
    /// For video and audio: what the row shows and, for streams and pages, what
    /// to download (kept so it continues after a restart).
    pub media: Option<StoredMedia>,
    /// Where a failed move left some of its files, if it did.
    pub stranded: Option<PathBuf>,
    pub answers: Answers,
    pub files: DownloadFiles,
    pub activity: Activity,
}

/// How a download's final name and folder get decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameChoice {
    /// The final path is fixed: the server has answered with the file. Until then
    /// the download's path is a provisional guess made when it was added.
    pub settled: bool,
    /// A run has begun writing to the path, so a file there with no partial files beside it is this download's own. Settled alone does not say so: a Replace or a video settles on a file that is someone else's.
    pub writing: bool,
    /// A name the user or the browser chose; it wins over the server's suggestion.
    pub name: Option<String>,
    /// A folder the user chose; otherwise the category rule decides.
    pub folder: Option<String>,
}

impl NameChoice {
    /// A download whose path is already final.
    #[must_use]
    pub fn settled() -> Self {
        Self {
            settled: true,
            writing: false,
            name: None,
            folder: None,
        }
    }
}

/// Everything loaded at startup.
#[derive(Debug, Default)]
pub struct Snapshot {
    pub settings: Option<AppSettings>,
    pub last_ids: LastIds,
    pub queues: Vec<Queue>,
    pub downloads: Vec<StoredDownload>,
    /// What each queue at work had finished or failed so far (D52).
    pub batches: Vec<StoredBatch>,
    pub pending_deletions: Vec<PendingDeletion>,
    /// The passwords of the proxy servers (D71.2).
    pub proxy_logins: Logins,
    pub proxy_servers: Vec<SavedProxyServer>,
    /// What had to be repaired to open the list, for the person to be told.
    pub recoveries: Vec<Recovery>,
    /// The data folder could not be made private to the current user: the list holds cookies
    /// (D17), so the person is told.
    pub not_private: bool,
}

/// A repair made while opening the download list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recovery {
    /// The database file was damaged. It was moved to `kept_at`, with its journal files next to it under the names SQLite pairs with it, and a new, empty list was started.
    Damaged {
        /// Where the damaged file now is.
        kept_at: PathBuf,
    },
    /// This many downloads could not be read (a newer version may have saved them, or the disk damaged them) and are kept, hidden, for a version that can, without their sign-in. Counted once: on the start that first found them.
    UnreadableKept(usize),
    /// Negative sizes or counts, each reset and written back, so counted once.
    ValuesReset {
        /// Downloads whose size or downloaded count was reset.
        downloads: usize,
    },
    /// A stored value could not be read and is read as absent. Its bytes are kept under a key of their own, so saving over it loses nothing (D148). Counted once.
    ValueKept(KeptValue),
}

/// What a kept value was ([`Recovery::ValueKept`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeptValue {
    Settings,
    Queue,
    ProxyServers,
    ProxyPasswords,
    QueueBatches,
    PendingDeletions,
}

/// Before the key of a value in the key-value table that could not be read, kept for a build or a person that can.
const KEPT_PREFIX: &str = "kept:";
/// Where a queue's settings are in the row [`load_queues`] selects.
const QUEUE_SETTINGS_COLUMN: usize = 4;
/// Suffix of a damaged database moved aside, followed by the Unix time in milliseconds.
const DAMAGED_SUFFIX: &str = ".damaged-";
/// Suffix of the copy taken before a schema upgrade, followed by the schema version it holds.
const BACKUP_SUFFIX: &str = ".bak-v";
/// The suffixes of SQLite's own files next to the database (`wirecatch.db-wal`), which belong to it and move with it.
pub const DATABASE_SIDE_FILES: [&str; 2] = ["-wal", "-shm"];
/// How long a damaged list set aside, or a copy taken before an upgrade, is kept. Both hold every download's cookies, which a live download forgets after a week (D17); a month leaves time to recover a list by hand.
const KEEP_COPIES_FOR: Duration = Duration::from_hours(720);

/// How saving is going, told on the database thread (D167).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveNews {
    /// Saving failed after every retry, and why. Told once per spell of failures, and again for each [`Store::retry_kept`] that still fails.
    Failed(String),
    /// Nothing waits to be saved any more. Also the answer to a [`Store::retry_kept`] with nothing to do.
    Recovered,
}

/// Told [`SaveNews`].
pub type SaveWatcher = Box<dyn Fn(SaveNews) + Send>;

/// One kind of write, as far as a spell of failures remembers it.
type WriteKind = std::mem::Discriminant<Op>;

/// A spell of failures: it lasts until nothing is kept and every kind of write that was dropped has since been saved, so a write that can never pass does not start a new spell each batch (D167).
struct SaveSpell<'a> {
    tell: &'a SaveWatcher,
    failing: Option<Failing>,
}

struct Failing {
    reason: String,
    lost: Vec<WriteKind>,
}

impl SaveSpell<'_> {
    fn failed(&mut self, reason: String, lost: Vec<WriteKind>) {
        if let Some(failing) = &mut self.failing {
            failing.reason = reason;
            failing.lost.extend(lost);
        } else {
            (self.tell)(SaveNews::Failed(reason.clone()));
            self.failing = Some(Failing { reason, lost });
        }
    }

    /// A batch of these kinds was saved whole, the kept writes with it.
    fn saved(&mut self, kinds: &[WriteKind]) {
        if let Some(failing) = &mut self.failing {
            failing.lost.retain(|kind| !kinds.contains(kind));
            if failing.lost.is_empty() {
                self.failing = None;
                (self.tell)(SaveNews::Recovered);
            }
        }
    }

    /// A dropped write cannot be tried again, so with nothing kept nothing is left to save.
    fn answer_retry(&mut self, nothing_kept: bool) {
        if nothing_kept {
            self.failing = None;
        }
        match &self.failing {
            Some(failing) => (self.tell)(SaveNews::Failed(failing.reason.clone())),
            None => (self.tell)(SaveNews::Recovered),
        }
    }
}

fn kinds_of(writes: &[Op]) -> Vec<WriteKind> {
    writes.iter().map(std::mem::discriminant).collect()
}

/// How long a write waits for a lock held by someone else (a backup tool, say).
#[cfg(not(test))]
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// Short in this crate's tests, which hold a lock to make a write fail as a busy database does.
#[cfg(test)]
const BUSY_TIMEOUT: Duration = Duration::from_millis(50);
/// Pauses before each retry of a failed batch of writes.
const RETRY_PAUSES: [Duration; 3] = [
    Duration::from_millis(50),
    Duration::from_millis(250),
    Duration::from_secs(1),
];
/// How long kept writes wait for a retry when no new writes arrive.
const RETRY_KEPT_AFTER: Duration = Duration::from_secs(5);
/// Most failed writes kept for a later try.
const MAX_KEPT: usize = 10_000;

enum Op {
    SaveDownloads(Vec<StoredDownload>),
    SaveProgress(Vec<Progress>),
    DeleteDownloads(Vec<DownloadId>),
    SaveQueues(Vec<Queue>),
    SaveSettings(Box<AppSettings>),
    SaveLastIds(LastIds),
    SaveBatches(Vec<StoredBatch>),
    SavePendingDeletions(Vec<PendingDeletion>),
    SaveProxyLogins(Logins),
    SaveProxyServers(Vec<SavedProxyServer>),
    /// Tries the kept writes at once, and always answers with [`SaveNews`].
    RetryKept,
    /// Answers once every write sent before it has been tried.
    Flush(mpsc::Sender<()>),
    /// Saves everything sent before it, closes the database and stops the thread.
    Close(oneshot::Sender<()>),
}

/// Handle to the database thread. Writes are applied in the order they are sent.
#[derive(Debug, Clone)]
pub struct Store {
    ops: mpsc::Sender<Op>,
}

impl std::fmt::Debug for Op {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Op::SaveDownloads(_) => "SaveDownloads",
            Op::SaveProgress(_) => "SaveProgress",
            Op::DeleteDownloads(_) => "DeleteDownloads",
            Op::SaveQueues(_) => "SaveQueues",
            Op::SaveSettings(_) => "SaveSettings",
            Op::SaveLastIds(_) => "SaveLastIds",
            Op::SaveBatches(_) => "SaveBatches",
            Op::SavePendingDeletions(_) => "SavePendingDeletions",
            Op::SaveProxyLogins(_) => "SaveProxyLogins",
            Op::SaveProxyServers(_) => "SaveProxyServers",
            Op::RetryKept => "RetryKept",
            Op::Flush(_) => "Flush",
            Op::Close(_) => "Close",
        })
    }
}

impl Store {
    /// Opens (or creates) the database in `dir`, brings its schema up to date and
    /// loads everything. Blocks on the disk, so call it from a blocking thread.
    ///
    /// `watcher` is told (on the database thread) when writes could not be saved even after retrying, and when saving recovers.
    ///
    /// A database file SQLite reports as damaged is moved aside and a new list is started, and a single stored value that cannot be read costs only its row or value, so a power cut or a bad sync tool never stops Wirecatch from opening; [`Snapshot::recoveries`] says so.
    pub fn open(dir: &Path, watcher: SaveWatcher) -> Result<(Store, Snapshot)> {
        Self::open_with(
            dir,
            watcher,
            #[cfg(test)]
            None,
        )
    }

    /// [`open`](Self::open), with `backing_off` called on the database thread each time a
    /// failed batch starts waiting to be tried again, before the wait begins.
    #[cfg(test)]
    fn open_watched(
        dir: &Path,
        watcher: SaveWatcher,
        backing_off: BackOffHook,
    ) -> Result<(Store, Snapshot)> {
        Self::open_with(dir, watcher, Some(backing_off))
    }

    fn open_with(
        dir: &Path,
        watcher: SaveWatcher,
        #[cfg(test)] backing_off: Option<BackOffHook>,
    ) -> Result<(Store, Snapshot)> {
        std::fs::create_dir_all(dir)
            .map_err(|source| StoreError::File(FileError::new(dir, source)))?;
        // The folder first, so the database and its journal files inherit its access. It is
        // what keeps other accounts out of every file in it, so the person is told when it
        // stays open.
        let not_private = owner_only::restrict(dir)
            .inspect_err(|e| {
                warn!(path = %dir.display(), error = %e, "could not restrict access to the current user");
            })
            .is_err();
        let path = dir.join(DATABASE_FILE);
        // Before anything touches the files: a second manager would set the first one's
        // live list aside, or write over its rows.
        let lock = lock_list(dir, &path)?;
        remove_old_copies(&path);
        // Damage can also show while reading the rows, after the file opened.
        let opened = open_database(&path).and_then(|conn| Ok((load(&conn)?, conn)));
        let (mut snapshot, conn, damaged) = match opened {
            Ok((snapshot, conn)) => (snapshot, conn, None),
            Err(StoreError::Database(e)) if is_damage(&e) => {
                error!(error = %e, "the download list is damaged; setting it aside and starting a new one");
                let kept_at = set_aside(&path)?;
                tracing::warn!(kept_at = %kept_at.display(), "the damaged download list is kept here");
                let conn = open_database(&path)?;
                (load(&conn)?, conn, Some(Recovery::Damaged { kept_at }))
            }
            Err(e) => return Err(e),
        };
        if let Some(damaged) = damaged {
            snapshot.recoveries.insert(0, damaged);
        }
        snapshot.not_private = not_private;

        let (ops, rx) = mpsc::channel();
        thread::Builder::new()
            .name("wirecatch-db".into())
            .spawn(move || {
                let mut inbox = Inbox {
                    ops: &rx,
                    arrived: Vec::new(),
                    #[cfg(test)]
                    backing_off,
                };
                run(conn, lock, &mut inbox, &watcher);
            })
            .map_err(|source| StoreError::File(FileError::new(&path, source)))?;
        Ok((Store { ops }, snapshot))
    }

    /// Inserts or replaces these downloads.
    pub fn save_downloads(&self, downloads: Vec<StoredDownload>) {
        if !downloads.is_empty() {
            self.send(Op::SaveDownloads(downloads));
        }
    }

    /// Saves how far these downloads are, and nothing else of them: a running download's
    /// progress changes every few seconds, its other fields (cookies among them) only when they
    /// are saved whole (CORE-7). A download not saved yet is left to its first whole save.
    pub fn save_progress(&self, progress: Vec<Progress>) {
        if !progress.is_empty() {
            self.send(Op::SaveProgress(progress));
        }
    }

    /// Deletes these downloads.
    pub fn delete_downloads(&self, ids: Vec<DownloadId>) {
        if !ids.is_empty() {
            self.send(Op::DeleteDownloads(ids));
        }
    }

    /// Replaces every queue with `queues`, keeping their order.
    pub fn save_queues(&self, queues: Vec<Queue>) {
        self.send(Op::SaveQueues(queues));
    }

    /// Replaces the stored settings.
    pub fn save_settings(&self, settings: AppSettings) {
        self.send(Op::SaveSettings(Box::new(settings)));
    }

    /// Records the highest ids handed out.
    pub fn save_last_ids(&self, ids: LastIds) {
        self.send(Op::SaveLastIds(ids));
    }

    /// Replaces the saved batches of the queues at work.
    pub fn save_batches(&self, batches: Vec<StoredBatch>) {
        self.send(Op::SaveBatches(batches));
    }

    /// Replaces the partial files on record for deletion.
    pub fn save_pending_deletions(&self, deletions: Vec<PendingDeletion>) {
        self.send(Op::SavePendingDeletions(deletions));
    }

    /// Replaces the saved proxy passwords.
    pub fn save_proxy_logins(&self, logins: Logins) {
        self.send(Op::SaveProxyLogins(logins));
    }

    /// Replaces the saved proxy servers.
    pub fn save_proxy_servers(&self, profiles: Vec<SavedProxyServer>) {
        self.send(Op::SaveProxyServers(profiles));
    }

    /// Tries the kept writes now rather than at their next turn. The answer comes as [`SaveNews`], whatever it is.
    pub fn retry_kept(&self) {
        self.send(Op::RetryKept);
    }

    /// Blocks until every write sent so far has been tried, for at most `timeout`, and says whether that happened. A write that failed is kept for a later try and goes to the watcher. Call it without holding anything the watcher needs.
    #[must_use]
    pub fn wait_for_writes(&self, timeout: Duration) -> bool {
        let (done, wait) = mpsc::channel();
        self.send(Op::Flush(done));
        wait.recv_timeout(timeout).is_ok()
    }

    /// Waits until every write sent so far has been tried.
    #[cfg(test)]
    pub fn flush(&self) {
        assert!(
            self.wait_for_writes(wirecatch_test_support::PATIENCE),
            "the database thread stopped before saving every write"
        );
    }

    /// Saves every write sent so far, closes the database file and stops the
    /// database thread, waiting at most `timeout` for it. Afterwards the data folder
    /// can be deleted or moved at once (Windows refuses while a file in it is open),
    /// and later writes are dropped.
    pub async fn close(&self, timeout: Duration) {
        let (done, wait) = oneshot::channel();
        self.send(Op::Close(done));
        if tokio::time::timeout(timeout, wait).await.is_err() {
            warn!(?timeout, "the database did not close in time");
        }
    }

    fn send(&self, op: Op) {
        if let Err(mpsc::SendError(op)) = self.ops.send(op) {
            // After `close` this is expected: the app is shutting down.
            warn!(?op, "the database is closed; change not saved");
        }
    }
}

/// Applies writes until every [`Store`] handle is gone. Writes that queued up while
/// the disk was busy are committed together in one transaction. A batch that fails
/// is retried after a short pause; if it still fails, its writes are tried one by
/// one, so one bad write cannot take the others down with it, and `watcher` is
/// told why. Writes that may pass later are kept, in order, and tried again before
/// the next writes (or after a while if none come): a lost delete would bring back a
/// removed download. A write that never can is dropped, the oldest go past [`MAX_KEPT`],
/// and what still fails at closing is lost.
fn run(conn: Connection, lock: File, inbox: &mut Inbox<'_>, watcher: &SaveWatcher) {
    let (conn, closed) = write_until_closed(conn, inbox, watcher);
    // Closing the connection checkpoints the journal and releases the files.
    if let Err((_, e)) = conn.close() {
        warn!(error = %e, "the database did not close cleanly");
    }
    // Released only once the connection has closed, so the next manager finds the list complete, and before the close is answered, so the folder can then be moved at once.
    drop(lock);
    if let Some(closed) = closed {
        wake(closed);
    }
}

/// Tells a caller waiting for the database thread that it is done.
fn wake(waiting: oneshot::Sender<()>) {
    if waiting.send(()).is_err() {
        debug!("the database finished after its caller stopped waiting");
    }
}

/// The body of [`run`]: applies writes until a `Close` arrives or every handle is
/// gone, and returns the connection with the waiting `Close`, if any.
fn write_until_closed(
    mut conn: Connection,
    inbox: &mut Inbox<'_>,
    watcher: &SaveWatcher,
) -> (Connection, Option<oneshot::Sender<()>>) {
    let ops = inbox.ops;
    let mut kept: Vec<Op> = Vec::new();
    let mut spell = SaveSpell {
        tell: watcher,
        failing: None,
    };
    loop {
        let first = if !inbox.arrived.is_empty() {
            None
        } else if kept.is_empty() {
            match ops.recv() {
                Ok(op) => Some(op),
                Err(mpsc::RecvError) => return (conn, None),
            }
        } else {
            match ops.recv_timeout(RETRY_KEPT_AFTER) {
                Ok(op) => Some(op),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    last_try(&mut conn, kept);
                    return (conn, None);
                }
            }
        };
        let mut writes = std::mem::take(&mut kept);
        let mut retry_asked = false;
        let mut flushed = Vec::new();
        let mut closing = None;
        let early = std::mem::take(&mut inbox.arrived);
        for op in early.into_iter().chain(first).chain(ops.try_iter()) {
            match op {
                Op::RetryKept => retry_asked = true,
                Op::Flush(done) => flushed.push(done),
                Op::Close(done) => {
                    // Writes sent after the close are not taken.
                    closing = Some(done);
                    break;
                }
                write => writes.push(write),
            }
        }
        // When the close is already here, a failing batch gets one more try, not the back-off.
        let pauses: &[Duration] = if closing.is_some() {
            &[]
        } else {
            &RETRY_PAUSES
        };
        if !writes.is_empty() {
            kept = try_writes(&mut conn, writes, pauses, inbox, &mut spell);
        }
        if retry_asked {
            spell.answer_retry(kept.is_empty());
        }
        for done in flushed {
            if done.send(()).is_err() {
                debug!("the writes were tried after their caller stopped waiting");
            }
        }
        if let Some(done) = closing {
            last_try(&mut conn, kept);
            return (conn, Some(done));
        }
    }
}

/// Applies `writes` and returns the ones to keep, telling `spell` how it went.
fn try_writes(
    conn: &mut Connection,
    writes: Vec<Op>,
    pauses: &[Duration],
    inbox: &mut Inbox<'_>,
    spell: &mut SaveSpell<'_>,
) -> Vec<Op> {
    let kinds = kinds_of(&writes);
    let Err(e) = apply_with_retries(conn, &writes, pauses, inbox) else {
        spell.saved(&kinds);
        return Vec::new();
    };
    error!(error = %e, "could not save changes to the database");
    let tried = apply_one_by_one(conn, writes);
    if tried.kept.is_empty() && tried.lost.is_empty() {
        spell.saved(&kinds);
    } else {
        spell.failed(e.to_string(), tried.lost);
    }
    trim_kept(tried.kept)
}

/// Closing: one last try of the `kept` writes, then whatever still fails is lost.
fn last_try(conn: &mut Connection, kept: Vec<Op>) {
    if kept.is_empty() {
        return;
    }
    let lost = apply_one_by_one(conn, kept).kept;
    if !lost.is_empty() {
        error!(
            writes = lost.len(),
            "changes could not be saved before closing"
        );
    }
}

/// What became of writes tried one by one.
struct TriedAlone {
    /// The ones that may pass later, in order.
    kept: Vec<Op>,
    /// The kinds of the ones dropped because they never can.
    lost: Vec<WriteKind>,
}

/// Applies each write on its own. A write is also held back when an earlier write to the same
/// row or setting failed, so that writes to one thing never land out of order.
fn apply_one_by_one(conn: &mut Connection, writes: Vec<Op>) -> TriedAlone {
    let mut failed = Vec::new();
    let mut lost = Vec::new();
    let mut blocked: Vec<Target> = Vec::new();
    for write in writes.into_iter().flat_map(split) {
        let target = target_of(&write);
        if blocked.contains(&target) {
            failed.push(write);
            continue;
        }
        match apply(conn, std::slice::from_ref(&write)) {
            Ok(()) => {}
            Err(e) if may_pass_later(&e) => {
                warn!(error = %e, ?write, "a change could not be saved; keeping it to try again");
                blocked.push(target);
                failed.push(write);
            }
            // Kept, it would fail every batch again and hold up the writes after it.
            Err(e) => {
                error!(error = %e, ?write, "a change could not be saved and never will be; dropping it");
                lost.push(std::mem::discriminant(&write));
            }
        }
    }
    TriedAlone { kept: failed, lost }
}

/// At most [`MAX_KEPT`] of the kept writes, each one split by [`split`]. Past the limit only each
/// row's latest write stays, and then, if still too many, the newest.
fn trim_kept(mut kept: Vec<Op>) -> Vec<Op> {
    if kept.len() > MAX_KEPT {
        kept = latest_per_target(kept);
    }
    if kept.len() > MAX_KEPT {
        error!(
            dropped = kept.len() - MAX_KEPT,
            "too many changes could not be saved; dropping the oldest"
        );
        kept.drain(..kept.len() - MAX_KEPT);
    }
    kept
}

/// `kept` without the writes a later one replaces, in order. A download's progress replaces only
/// its earlier progress: the row it updates may not be saved yet.
fn latest_per_target(kept: Vec<Op>) -> Vec<Op> {
    let mut whole: Vec<Target> = Vec::new();
    let mut progressed: Vec<DownloadId> = Vec::new();
    let mut latest: Vec<Op> = kept
        .into_iter()
        .rev()
        .filter(|op| {
            let target = target_of(op);
            if whole.contains(&target) {
                return false;
            }
            match op {
                Op::SaveProgress(rows) => {
                    let id = rows.first().map(|r| r.id);
                    if id.is_some_and(|id| progressed.contains(&id)) {
                        return false;
                    }
                    progressed.extend(id);
                }
                _ => whole.push(target),
            }
            true
        })
        .collect();
    latest.reverse();
    latest
}

/// How far a running download is, saved without the rest of its row ([`Store::save_progress`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub id: DownloadId,
    /// Bytes downloaded so far.
    pub done: u64,
    /// Size in bytes, once the server said.
    pub total: Option<u64>,
}

/// Splits a write about several downloads into one write per download.
fn split(op: Op) -> Vec<Op> {
    match op {
        Op::SaveDownloads(rows) => rows
            .into_iter()
            .map(|row| Op::SaveDownloads(vec![row]))
            .collect(),
        Op::SaveProgress(rows) => rows
            .into_iter()
            .map(|row| Op::SaveProgress(vec![row]))
            .collect(),
        Op::DeleteDownloads(ids) => ids
            .into_iter()
            .map(|id| Op::DeleteDownloads(vec![id]))
            .collect(),
        other => vec![other],
    }
}

/// What a single write changes.
#[derive(Debug, PartialEq, Eq)]
enum Target {
    Download(Option<DownloadId>),
    Queues,
    Settings,
    LastIds,
    Batches,
    PendingDeletions,
    ProxyLogins,
    ProxyServers,
    Nothing,
}

fn target_of(op: &Op) -> Target {
    match op {
        Op::SaveDownloads(rows) => Target::Download(rows.first().map(|r| r.summary.id)),
        Op::SaveProgress(rows) => Target::Download(rows.first().map(|r| r.id)),
        Op::DeleteDownloads(ids) => Target::Download(ids.first().copied()),
        Op::SaveQueues(_) => Target::Queues,
        Op::SaveSettings(_) => Target::Settings,
        Op::SaveLastIds(_) => Target::LastIds,
        Op::SaveBatches(_) => Target::Batches,
        Op::SavePendingDeletions(_) => Target::PendingDeletions,
        Op::SaveProxyLogins(_) => Target::ProxyLogins,
        Op::SaveProxyServers(_) => Target::ProxyServers,
        Op::RetryKept | Op::Flush(_) | Op::Close(_) => Target::Nothing,
    }
}

/// Applies `writes`, trying again after each of `pauses` while they fail. The pauses are spent
/// waiting on the operations channel (see [`Inbox::back_off`]), so a close cuts them short.
fn apply_with_retries(
    conn: &mut Connection,
    writes: &[Op],
    pauses: &[Duration],
    inbox: &mut Inbox<'_>,
) -> rusqlite::Result<()> {
    let mut pauses = pauses.iter();
    loop {
        let Err(e) = apply(conn, writes) else {
            return Ok(());
        };
        if !may_pass_later(&e) {
            return Err(e);
        }
        let Some(pause) = pauses.next() else {
            return Err(e);
        };
        warn!(error = %e, retry_in = ?pause, "saving failed; trying again");
        if inbox.back_off(*pause) == Pause::Closing {
            // One more try at once, then whatever still fails is kept or reported.
            pauses = [].iter();
        }
    }
}

/// How a pause between retries ended.
#[derive(Debug, PartialEq, Eq)]
enum Pause {
    /// The whole pause went by.
    Elapsed,
    /// A `Close` arrived, or every handle is gone: the store is closing.
    Closing,
}

/// Called on the database thread each time a failed batch starts waiting to be tried again.
#[cfg(test)]
type BackOffHook = Box<dyn Fn() + Send>;

/// The database thread's end of the operations channel.
struct Inbox<'a> {
    ops: &'a mpsc::Receiver<Op>,
    /// Operations that arrived while a failed batch waited to be tried again; they come
    /// before anything still in the channel.
    arrived: Vec<Op>,
    /// Told when a back-off begins, so a test can act while the writer waits.
    #[cfg(test)]
    backing_off: Option<BackOffHook>,
}

impl Inbox<'_> {
    /// Waits `pause` before the next try of a failed batch by waiting on the operations
    /// channel rather than sleeping: an operation that arrives meanwhile is kept in
    /// `arrived`, in order, for the next batch, and a `Close` (or every handle gone) ends the
    /// wait at once, so closing is never held up by the back-off.
    fn back_off(&mut self, pause: Duration) -> Pause {
        #[cfg(test)]
        if let Some(backing_off) = &self.backing_off {
            backing_off();
        }
        let deadline = Instant::now() + pause;
        loop {
            match self
                .ops
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(op) => {
                    let close = matches!(op, Op::Close(_));
                    self.arrived.push(op);
                    if close {
                        return Pause::Closing;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => return Pause::Elapsed,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Pause::Closing,
            }
        }
    }
}

fn apply(conn: &mut Connection, writes: &[Op]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for op in writes {
        match op {
            Op::SaveDownloads(rows) => save_downloads(&tx, rows)?,
            Op::SaveProgress(rows) => {
                let mut stmt =
                    tx.prepare_cached("UPDATE downloads SET done = ?2, total = ?3 WHERE id = ?1")?;
                for row in rows {
                    stmt.execute(params![
                        row.id.0,
                        saturating_cast::<i64, _>(row.done),
                        row.total.map(saturating_cast::<i64, u64>),
                    ])?;
                }
            }
            Op::DeleteDownloads(ids) => {
                let mut stmt = tx.prepare_cached("DELETE FROM downloads WHERE id = ?1")?;
                for id in ids {
                    stmt.execute([id.0])?;
                }
            }
            Op::SaveQueues(queues) => save_queues(&tx, queues)?,
            Op::SaveSettings(settings) => write_value(&tx, SETTINGS_KEY, &**settings)?,
            Op::SaveLastIds(ids) => write_value(&tx, LAST_IDS_KEY, ids)?,
            Op::SaveBatches(batches) => write_value(&tx, BATCHES_KEY, batches)?,
            Op::SavePendingDeletions(deletions) => {
                write_value(&tx, PENDING_DELETIONS_KEY, deletions)?;
            }
            Op::SaveProxyLogins(logins) => write_value(&tx, PROXY_LOGINS_KEY, logins)?,
            Op::SaveProxyServers(profiles) => write_value(&tx, PROXY_SERVERS_KEY, profiles)?,
            Op::RetryKept | Op::Flush(_) | Op::Close(_) => {}
        }
    }
    tx.commit()
}

/// Connection settings. Deleted rows (which may have held cookies) are overwritten
/// with zeros rather than left in free pages.
fn configure(conn: &Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "secure_delete", "ON")?;
    Ok(())
}

/// How long opening the list waits for a manager that has it to close: long enough for one
/// that is closing, as the previous manager of this process may be, and short enough that a
/// second copy of the app says so at once.
const LOCK_WAIT: Duration = Duration::from_secs(2);

/// The lock file of the list at `database`: its path with `.lock` after it.
fn lock_path(database: &Path) -> PathBuf {
    with_suffix(database, ".lock")
}

/// Takes the list's lock, which makes this the one manager of the list in `dir` for as long
/// as the returned file stays open, or refuses when another manager keeps it. The
/// operating system releases it when the process ends, however it ends, so a crash leaves
/// nothing to clean up. It holds across processes running with different rights, which the
/// browser endpoint does not.
fn lock_list(dir: &Path, database: &Path) -> Result<File> {
    let path = lock_path(database);
    let file_error = |source| StoreError::File(FileError::new(&path, source));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(file_error)?;
    restrict_to_owner(&path);
    match file.try_lock() {
        Ok(()) => return Ok(file),
        Err(TryLockError::WouldBlock) => {}
        Err(TryLockError::Error(source)) => return Err(file_error(source)),
    }
    // Held already: by another copy of the app, or by a manager of this process whose
    // database thread is still closing. Wait in the system's own lock call, for a while.
    let (locked, waiting) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("wirecatch-db-lock".into())
        .spawn(move || {
            let outcome = file.lock().map(|()| file);
            // Nobody is waiting any more once the wait has timed out: the lock, if it
            // came, is released again as the file drops here.
            if locked.send(outcome).is_err() {
                debug!("the download list's lock came after opening stopped waiting");
            }
        })
        .map_err(file_error)?;
    match waiting.recv_timeout(LOCK_WAIT) {
        Ok(Ok(file)) => Ok(file),
        Ok(Err(source)) => Err(file_error(source)),
        Err(_) => Err(StoreError::AlreadyOpen {
            path: dir.display().to_string(),
        }),
    }
}

/// Opens the database at `path`, checks it is intact and brings its schema up to date.
fn open_database(path: &Path) -> Result<Connection> {
    let mut conn = Connection::open(path)?;
    restrict_to_owner(path);
    conn.busy_timeout(BUSY_TIMEOUT)?;
    // Until the file is known to be intact, closing the connection must not fold the journal into it: a damaged list is set aside with its journal as it was found. The check also comes before `configure`, which writes to the file to switch its journal mode.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    check_integrity(&conn)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)?;
    configure(&conn)?;
    migrate(&mut conn, path)?;
    Ok(conn)
}

/// SQLite's full check, stopping at the first problem. A damaged file can open and answer the first queries, then fail later, so this runs before anything is read; unlike `quick_check` it also compares the indexes with the rows. The list is small, so it costs little.
fn check_integrity(conn: &Connection) -> rusqlite::Result<()> {
    let verdict: String = conn.query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))?;
    if verdict == "ok" {
        Ok(())
    } else {
        Err(damage(verdict))
    }
}

/// The error for a file found damaged, which [`is_damage`] recognises.
fn damage(detail: String) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
        Some(detail),
    )
}

/// Whether a write that failed with `error` may pass when tried again: the database was busy or locked, or the disk failed, filled up or refused the file for now. A refused row or a missing table fails the same way every time.
fn may_pass_later(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(
            rusqlite::ErrorCode::DatabaseBusy
                | rusqlite::ErrorCode::DatabaseLocked
                | rusqlite::ErrorCode::SystemIoFailure
                | rusqlite::ErrorCode::DiskFull
                | rusqlite::ErrorCode::ReadOnly
                | rusqlite::ErrorCode::CannotOpen
        )
    )
}

/// Whether an error means the file itself is damaged, as opposed to a full disk or a locked file, which a later start can get past.
fn is_damage(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt)
    )
}

/// Whether reading a stored value failed on what the value is: bad text, the wrong type or an out-of-range number. `integrity_check` looks at none of these, and SQLite reports no error code for them.
fn cannot_convert(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::Utf8Error(..)
            | rusqlite::Error::InvalidColumnType(..)
            | rusqlite::Error::IntegralValueOutOfRange(..)
            | rusqlite::Error::FromSqlConversionFailure(..)
    )
}

/// Moves a damaged database to `<name>.damaged-<unix ms>` and its side files next to it as `<that name>-wal` and `-shm`, the names SQLite pairs with it, so the kept list opens with what was still in its journal. Either everything moves or nothing does: when one move fails (a sync tool holding a file, say), the ones before it are undone, and the next start tries again. Returns where the database went.
fn set_aside(path: &Path) -> Result<PathBuf> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    let kept_at = with_suffix(path, &format!("{DAMAGED_SUFFIX}{stamp}"));
    let mut moves = vec![(path.to_path_buf(), kept_at.clone())];
    for side in DATABASE_SIDE_FILES {
        let from = with_suffix(path, side);
        if from.exists() {
            moves.push((from, with_suffix(&kept_at, side)));
        }
    }
    for (done, (from, to)) in moves.iter().enumerate() {
        if let Err(source) = std::fs::rename(from, to) {
            for (back_from, back_to) in moves[..done].iter().rev() {
                if let Err(e) = std::fs::rename(back_to, back_from) {
                    error!(error = %e, file = %back_to.display(), "could not move a file of the damaged list back");
                }
            }
            return Err(StoreError::File(FileError::new(from, source)));
        }
    }
    Ok(kept_at)
}

/// How long ago the Unix time in milliseconds that `text` starts with was, as [`set_aside`] writes it.
fn age_of_stamp(text: &str) -> Option<Duration> {
    let digits = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let stamp = Duration::from_millis(text.get(..digits)?.parse().ok()?);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some(now.saturating_sub(stamp))
}

/// Deletes damaged lists set aside and copies taken before an upgrade once they are older than [`KEEP_COPIES_FOR`], with their side files. Failures are only logged: an old copy left behind never stops a start.
fn remove_old_copies(path: &Path) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let copy_prefixes = [
        format!("{name}{DAMAGED_SUFFIX}"),
        format!("{name}{BACKUP_SUFFIX}"),
    ];
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if !copy_prefixes
            .iter()
            .any(|prefix| file_name.starts_with(prefix))
        {
            continue;
        }
        // The stamp, not the modified time: moving a list aside keeps when it was last written.
        let age = file_name
            .strip_prefix(&copy_prefixes[0])
            .and_then(age_of_stamp)
            .or_else(|| {
                let modified = entry.metadata().and_then(|m| m.modified()).ok()?;
                modified.elapsed().ok()
            });
        let old = age.is_some_and(|age| age > KEEP_COPIES_FOR);
        if old && let Err(e) = std::fs::remove_file(entry.path()) {
            warn!(error = %e, file = file_name, "could not delete an old copy of the download list");
        }
    }
}

/// Copies the database to `<name>.bak-v<version>` before its schema changes, so a faulty upgrade can be undone by hand. `VACUUM INTO` writes a consistent copy, including what is still in the write-ahead log.
///
/// Best effort: when the copy cannot be made (a nearly full disk has no room for a second list, say), the upgrade goes ahead without it, logged, and what was partly written is removed. Each upgrade step runs in a transaction, so a failing one leaves the list as it was; the copy only guards against a step that succeeds but is wrong, and refusing to start would cost the person more than that.
fn back_up_before_upgrade(conn: &Connection, path: &Path, version: u32) {
    let backup = with_suffix(path, &format!("{BACKUP_SUFFIX}{version}"));
    let remove = |what: &str| match std::fs::remove_file(&backup) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(e) => {
            warn!(error = %e, file = %backup.display(), "could not remove {what}");
            false
        }
    };
    if !remove("an earlier copy of the download list") {
        warn!("upgrading the download list without a copy");
        return;
    }
    match conn.execute("VACUUM INTO ?1", [backup.to_string_lossy()]) {
        Ok(_) => restrict_to_owner(&backup),
        Err(e) => {
            warn!(error = %e, "could not copy the download list before upgrading it; upgrading without a copy");
            remove("a partial copy of the download list");
        }
    }
}

/// The schema version every migration together leads to, as SQLite's
/// `user_version` stores it. A list of 2^32 migrations does not compile, so the
/// conversion below never falls back.
fn schema_version() -> u32 {
    const { assert!(MIGRATIONS.len() <= u32::MAX as usize) };
    saturating_cast(MIGRATIONS.len())
}

fn migrate(conn: &mut Connection, path: &Path) -> Result<()> {
    let supported = schema_version();
    let stored: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    // No build writes a negative version, so nothing says which tables the file holds.
    let found = u32::try_from(stored).map_err(|_| damage(format!("user_version {stored}")))?;
    if found > supported {
        return Err(StoreError::TooNew { found, supported });
    }
    // A new, empty database has nothing worth a copy.
    if found > 0 && found < supported {
        back_up_before_upgrade(conn, path, found);
    }
    // Migration n (from 1) leads to version n.
    for (version, sql) in (1u32..).zip(MIGRATIONS).filter(|&(v, _)| v > found) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}

/// A stored cell as it is on disk, whatever it holds. `Value` is not used: it panics on text that is not UTF-8.
fn cell_bytes(cell: ValueRef<'_>) -> Vec<u8> {
    match cell {
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => bytes.to_vec(),
        ValueRef::Null => Vec::new(),
        ValueRef::Integer(number) => number.to_string().into_bytes(),
        ValueRef::Real(number) => number.to_string().into_bytes(),
    }
}

/// The bytes stored under `key` in the key-value table.
fn stored_bytes(conn: &Connection, key: &str) -> rusqlite::Result<Option<Vec<u8>>> {
    conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
        Ok(cell_bytes(row.get_ref(0)?))
    })
    .optional()
}

fn parsed_bytes<T: DeserializeOwned>(bytes: &[u8], what: &str) -> Option<T> {
    let text = std::str::from_utf8(bytes)
        .inspect_err(|e| warn!(error = %e, "stored {what} is unreadable"))
        .ok()?;
    from_json(text, what)
}

/// What could not be read while loading, each to be told once.
#[derive(Default)]
struct Kept(Vec<KeptValue>);

impl Kept {
    /// Keeps `bytes` under `kept:<key>`, the old value's key, telling of `which` only when they are new there.
    fn keep(
        &mut self,
        conn: &Connection,
        key: &str,
        bytes: &[u8],
        which: KeptValue,
    ) -> rusqlite::Result<()> {
        let kept_key = format!("{KEPT_PREFIX}{key}");
        if stored_bytes(conn, &kept_key)?.as_deref() != Some(bytes) {
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
                params![kept_key, bytes],
            )?;
            if !self.0.contains(&which) {
                self.0.push(which);
            }
        }
        Ok(())
    }

    /// A JSON value from the key-value table, or `None` if it is missing or unreadable, in which case its bytes are kept.
    fn read<T: DeserializeOwned>(
        &mut self,
        conn: &Connection,
        key: &str,
        what: &str,
        which: KeptValue,
    ) -> rusqlite::Result<Option<T>> {
        let Some(bytes) = stored_bytes(conn, key)? else {
            return Ok(None);
        };
        let parsed = parsed_bytes(&bytes, what);
        if parsed.is_none() {
            self.keep(conn, key, &bytes, which)?;
        }
        Ok(parsed)
    }
}

fn write_value<T: Serialize>(tx: &Transaction<'_>, key: &str, value: &T) -> rusqlite::Result<()> {
    tx.prepare_cached("INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)")?
        .execute(params![key, to_json(value)])?;
    Ok(())
}

/// One by one, so a profile that cannot be read loses only itself here. The stored list is kept whole.
fn load_proxy_servers(
    conn: &Connection,
    kept: &mut Kept,
) -> rusqlite::Result<Vec<SavedProxyServer>> {
    let which = KeptValue::ProxyServers;
    let stored: Vec<serde_json::Value> = kept
        .read(conn, PROXY_SERVERS_KEY, "proxy servers", which)?
        .unwrap_or_default();
    let count = stored.len();
    let profiles: Vec<SavedProxyServer> = stored
        .into_iter()
        .filter_map(|profile| {
            serde_json::from_value(profile)
                .inspect_err(|e| warn!(error = %e, "a stored proxy server is unreadable"))
                .ok()
        })
        .collect();
    if profiles.len() != count
        && let Some(bytes) = stored_bytes(conn, PROXY_SERVERS_KEY)?
    {
        kept.keep(conn, PROXY_SERVERS_KEY, &bytes, which)?;
    }
    Ok(profiles)
}

/// In sidebar order, without queues that cannot be read, whose settings are kept.
fn load_queues(conn: &Connection, kept: &mut Kept) -> Result<Vec<Queue>> {
    let mut stmt = conn.prepare(
        "SELECT id, is_default, paused, running_outside_schedule, settings, running_until_empty
         FROM queues ORDER BY position",
    )?;
    let mut queues = Vec::new();
    let read = stmt.query_map([], |row| match read_queue(row) {
        Ok(Some(queue)) => Ok(Ok(queue)),
        Ok(None) => unreadable_queue(row),
        Err(e) if cannot_convert(&e) => {
            warn!(error = %e, "a stored queue cannot be read");
            unreadable_queue(row)
        }
        Err(e) => Err(e),
    })?;
    for row in read {
        match row? {
            Ok(queue) => queues.push(queue),
            Err((id, bytes)) => {
                kept.keep(conn, &format!("queue:{id}"), &bytes, KeptValue::Queue)?;
            }
        }
    }
    Ok(queues)
}

/// The id of a stored queue that cannot be read, and its settings as they are.
fn unreadable_queue(row: &Row<'_>) -> rusqlite::Result<std::result::Result<Queue, (i64, Vec<u8>)>> {
    Ok(Err((
        row.get(0)?,
        cell_bytes(row.get_ref(QUEUE_SETTINGS_COLUMN)?),
    )))
}

/// The counters, never below an id still in the list: hidden rows and unreadable queues hold theirs too, and a reused id would replace a hidden row.
fn load_last_ids(conn: &Connection) -> rusqlite::Result<LastIds> {
    let stored = stored_bytes(conn, LAST_IDS_KEY)?;
    let mut ids: LastIds = stored
        .and_then(|bytes| parsed_bytes(&bytes, "id counters"))
        .unwrap_or_default();
    let highest = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, Option<i64>>(0));
    ids.download = ids
        .download
        .max(highest("SELECT MAX(id) FROM downloads")?.unwrap_or(0));
    ids.queue = ids
        .queue
        .max(highest("SELECT MAX(id) FROM queues")?.unwrap_or(0));
    Ok(ids)
}

/// The rows this build can read, repaired as they are read, and how many rows were newly found unreadable and how many had values reset.
fn load_downloads(conn: &Connection) -> Result<(Vec<StoredDownload>, usize, usize)> {
    let mut downloads_reset = 0;

    let mut stmt = conn.prepare(
        "SELECT id, url, path, queue_id, position, category, status, total, done, error,
                added_at, completed_at, origin, settled, chosen_name, chosen_folder, media,
                stranded, chosen_by, queue_reason, proxy_label, writing, answers, files, activity
         FROM downloads ORDER BY position",
    )?;
    let mut downloads = Vec::new();
    let mut newly_unreadable = 0;
    for row in stmt.query_map([], read_stored_row)? {
        match row? {
            StoredRow::Readable {
                download,
                origin_damaged,
                counts_damaged,
            } => {
                if counts_damaged {
                    let summary = &download.summary;
                    conn.execute(
                        "UPDATE downloads SET total = ?2, done = ?3 WHERE id = ?1",
                        params![
                            summary.id.0,
                            summary.total.map(saturating_cast::<i64, u64>),
                            saturating_cast::<i64, _>(summary.done)
                        ],
                    )?;
                    downloads_reset += 1;
                }
                if origin_damaged {
                    // Rewritten at once, so the damaged text, which may hold cookies, is gone.
                    conn.execute(
                        "UPDATE downloads SET origin = ?2 WHERE id = ?1",
                        params![download.summary.id.0, to_json(&download.origin)],
                    )?;
                }
                downloads.push(*download);
            }
            StoredRow::Unreadable { id, origin } => {
                let (kept, first_seen) = stored_without_sign_in(&origin);
                conn.execute(
                    "UPDATE downloads SET origin = ?2 WHERE id = ?1",
                    params![id.0, kept],
                )?;
                if first_seen {
                    newly_unreadable += 1;
                }
            }
        }
    }
    Ok((downloads, newly_unreadable, downloads_reset))
}

fn load(conn: &Connection) -> Result<Snapshot> {
    let mut kept = Kept::default();
    let settings = kept.read(conn, SETTINGS_KEY, "settings", KeptValue::Settings)?;
    let last_ids = load_last_ids(conn)?;
    let batches = kept
        .read(conn, BATCHES_KEY, "queue batches", KeptValue::QueueBatches)?
        .unwrap_or_default();
    let proxy_logins = kept
        .read(
            conn,
            PROXY_LOGINS_KEY,
            "proxy passwords",
            KeptValue::ProxyPasswords,
        )?
        .unwrap_or_default();
    let pending_deletions = kept
        .read(
            conn,
            PENDING_DELETIONS_KEY,
            "deletions on record",
            KeptValue::PendingDeletions,
        )?
        .unwrap_or_default();
    let proxy_servers = load_proxy_servers(conn, &mut kept)?;

    let queues = load_queues(conn, &mut kept)?;
    let (downloads, newly_unreadable, downloads_reset) = load_downloads(conn)?;

    Ok(Snapshot {
        settings,
        last_ids,
        queues,
        downloads,
        batches,
        pending_deletions,
        proxy_logins,
        proxy_servers,
        recoveries: [
            (newly_unreadable > 0).then_some(Recovery::UnreadableKept(newly_unreadable)),
            (downloads_reset > 0).then_some(Recovery::ValuesReset {
                downloads: downloads_reset,
            }),
        ]
        .into_iter()
        .flatten()
        .chain(kept.0.into_iter().map(Recovery::ValueKept))
        .collect(),
        not_private: false,
    })
}

/// The stored origin of a row this build cannot read, without its sign-in, and whether this is the first start that found the row. Such a row is kept for a version that can read it (after going back to an older version, say), but nothing here can resume it or forget its sign-in after a week (D17), so it must not keep one. It is marked as having forgotten its sign-in, which also tells a later start it was already counted.
fn stored_without_sign_in(origin: &str) -> (String, bool) {
    let Ok(mut value @ serde_json::Value::Object(_)) =
        serde_json::from_str::<serde_json::Value>(origin)
    else {
        return (to_json(&forgotten_origin()), true);
    };
    let first_seen = value.get("forgot_sign_in") != Some(&serde_json::Value::Bool(true));
    let headers = value
        .get("headers")
        .and_then(|h| serde_json::from_value::<Vec<Header>>(h.clone()).ok())
        .map_or_default(|h| without_sign_in(&h).unwrap_or(h));
    value["headers"] = serde_json::to_value(headers).unwrap_or_default();
    value["forgot_sign_in"] = serde_json::Value::Bool(true);
    (value.to_string(), first_seen)
}

/// An origin that holds nothing, for a row whose stored origin was damaged.
fn forgotten_origin() -> Origin {
    Origin {
        forgot_sign_in: true,
        ..Origin::default()
    }
}

fn save_queues(tx: &Transaction<'_>, queues: &[Queue]) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM queues", [])?;
    let mut stmt = tx.prepare_cached(
        "INSERT INTO queues (id, position, is_default, paused, running_outside_schedule, settings, running_until_empty)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for (position, q) in (0i64..).zip(queues) {
        stmt.execute(params![
            q.id.0,
            position,
            q.is_default,
            q.status.paused,
            q.status.running_outside_schedule,
            to_json(&q.settings),
            q.status.running_until_empty,
        ])?;
    }
    Ok(())
}

/// A size, count or limit as SQLite stores it (signed). Wirecatch never saves a
/// negative one, so that is damage: `None`, for the caller to repair and report.
fn stored_count(value: i64) -> Option<u64> {
    u64::try_from(value).ok()
}

fn read_queue(row: &Row<'_>) -> rusqlite::Result<Option<Queue>> {
    let id = QueueId(row.get(0)?);
    let Some(settings) = from_json(
        &row.get::<_, String>(QUEUE_SETTINGS_COLUMN)?,
        "queue settings",
    ) else {
        return Ok(None);
    };
    Ok(Some(Queue {
        id,
        is_default: row.get(1)?,
        settings,
        status: QueueStatus {
            paused: row.get(2)?,
            running_outside_schedule: row.get(3)?,
            running_until_empty: row.get(5)?,
        },
    }))
}

fn save_downloads(tx: &Transaction<'_>, rows: &[StoredDownload]) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare_cached(
        "INSERT OR REPLACE INTO downloads
            (id, url, path, queue_id, position, category, status, total, done, error,
             added_at, completed_at, origin, settled, chosen_name, chosen_folder, media,
             stranded, chosen_by, queue_reason, proxy_label, writing, answers, files, activity)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                 ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
    )?;
    for row in rows {
        let d = &row.summary;
        stmt.execute(params![
            d.id.0,
            d.url,
            d.path,
            d.queue.0,
            row.position,
            enum_text(&d.category),
            enum_text(&d.status),
            d.total.map(saturating_cast::<i64, u64>),
            saturating_cast::<i64, _>(d.done),
            d.error.as_ref().map(to_json),
            d.added_at.0,
            d.completed_at.map(|t| t.0),
            to_json(&row.origin),
            row.naming.settled,
            row.naming.name,
            row.naming.folder,
            row.media.as_ref().map(to_json),
            row.stranded
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            enum_text(&row.chosen_by),
            to_json(&d.queue_reason),
            d.proxy,
            row.naming.writing,
            to_json(&row.answers),
            to_json(&row.files),
            to_json(&row.activity),
        ])?;
    }
    Ok(())
}

/// A stored value, or the default when it cannot be read: a run then asks or checks less, and a move or a deletion leaves a subtitle file behind, all of which a person can see and correct.
fn from_json_or_default<T: DeserializeOwned + Default>(json: &str) -> T {
    serde_json::from_str(json).unwrap_or_else(|error| {
        warn!(%error, "could not read a value saved with a download");
        T::default()
    })
}

/// One stored download row, or a row that cannot be understood.
enum StoredRow {
    Readable {
        download: Box<StoredDownload>,
        /// Its stored origin could not be read and was replaced by [`forgotten_origin`].
        origin_damaged: bool,
        /// Its stored size or downloaded count was negative and was reset.
        counts_damaged: bool,
    },
    Unreadable {
        id: DownloadId,
        /// The stored origin, as it is.
        origin: String,
    },
}

/// A download's size and downloaded count, and whether either was damaged (and
/// repaired).
fn read_counts(
    row: &Row<'_>,
    status: DownloadStatus,
    path: &str,
) -> rusqlite::Result<(Option<u64>, u64, bool)> {
    let stored_total = row.get::<_, Option<i64>>(7)?;
    let total = stored_total.and_then(stored_count);
    let done = stored_count(row.get(8)?);
    let damaged = (stored_total.is_some() && total.is_none()) || done.is_none();
    if damaged && status == DownloadStatus::Completed {
        // A finished download is whole: what is damaged is its file's size.
        let total = total.or_else(|| std::fs::metadata(path).ok().map(|m| m.len()));
        return Ok((total, done.or(total).unwrap_or(0), true));
    }
    Ok((total, done.unwrap_or(0), damaged))
}

/// A row that cannot be understood is reported rather than failing the whole start.
fn read_stored_row(row: &Row<'_>) -> rusqlite::Result<StoredRow> {
    match read_download(row) {
        Err(e) if cannot_convert(&e) => {
            warn!(error = %e, "a stored download cannot be read");
            Ok(StoredRow::Unreadable {
                id: DownloadId(row.get(0)?),
                origin: row.get(ORIGIN_COLUMN).unwrap_or_default(),
            })
        }
        other => other,
    }
}

/// Where the stored origin is in the row [`load`] selects.
const ORIGIN_COLUMN: usize = 12;

/// One row as this build reads it. A damaged origin costs only the sign-in it held.
fn read_download(row: &Row<'_>) -> rusqlite::Result<StoredRow> {
    let id = DownloadId(row.get(0)?);
    let path: String = row.get(2)?;
    let category = from_text(row.get(5)?);
    let status = from_text(row.get(6)?);
    let stored_origin: String = row.get(ORIGIN_COLUMN)?;
    let (Some(category), Some(status)) = (category, status) else {
        warn!(id = id.0, "a stored download cannot be read");
        return Ok(StoredRow::Unreadable {
            id,
            origin: stored_origin,
        });
    };
    let parsed: Option<Origin> = from_json(&stored_origin, "download origin");
    let origin_damaged = parsed.is_none();
    let origin = parsed.unwrap_or_else(forgotten_origin);
    let mut status = status;
    let mut error = row
        .get::<_, Option<String>>(9)?
        .and_then(|json| from_json(&json, "download error"));
    let media = row
        .get::<_, Option<String>>(16)?
        .map(|json| stored_media(&json, &mut status, &mut error));
    let file_name = Path::new(&path)
        .file_name()
        .map_or_default(|n| n.to_string_lossy().into_owned());
    let (total, done, counts_damaged) = read_counts(row, status, &path)?;
    Ok(StoredRow::Readable {
        origin_damaged,
        counts_damaged,
        download: Box::new(StoredDownload {
            summary: DownloadSummary {
                id,
                url: row.get(1)?,
                file_name,
                path,
                queue: QueueId(row.get(3)?),
                // A reason this build cannot read says only that the download is in its queue.
                queue_reason: row
                    .get::<_, Option<String>>(19)?
                    .and_then(|json| from_json(&json, "queue reason"))
                    .unwrap_or_default(),
                category,
                status,
                total,
                done,
                speed: 0,
                connections: 0,
                eta_secs: None,
                error,
                added_at: UnixMillis(row.get(10)?),
                completed_at: row.get::<_, Option<i64>>(11)?.map(UnixMillis),
                waiting: None,
                media: media.as_ref().map(|m| m.summary.clone()),
                processing: None,
                proxy: row.get(20)?,
                private: false,
            },
            position: row.get(4)?,
            origin,
            // A value this build does not know is read as the rule that
            // fails closed.
            chosen_by: from_text(row.get(18)?).unwrap_or(ChosenBy::Website),
            naming: NameChoice {
                settled: row.get(13)?,
                writing: row.get(21)?,
                name: row.get(14)?,
                folder: row.get(15)?,
            },
            media,
            stranded: row.get::<_, Option<String>>(17)?.map(PathBuf::from),
            answers: from_json_or_default(&row.get::<_, String>(22)?),
            files: from_json_or_default(&row.get::<_, String>(23)?),
            activity: from_json_or_default(&row.get::<_, String>(24)?),
        }),
    })
}

/// A stored download's media. Media whose details are damaged must never run as a plain download of its link (a page or a playlist), so an unfinished one fails.
fn stored_media(
    json: &str,
    status: &mut DownloadStatus,
    error: &mut Option<UserError>,
) -> StoredMedia {
    from_json(json, "download media").unwrap_or_else(|| {
        if !matches!(
            *status,
            DownloadStatus::Completed | DownloadStatus::Cancelled
        ) {
            *status = DownloadStatus::Failed;
            *error = Some(unreadable());
        }
        StoredMedia {
            summary: MediaSummary {
                quality: "Unknown".into(),
                source: MediaKind::Page,
                video_key: None,
                instead_of: None,
            },
            job: Some(MediaJob::Unreadable),
        }
    })
}

/// Unit-like enums are stored as their `snake_case` serde name.
fn enum_text<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(s)) => s,
        other => {
            error!(?other, "enum did not serialize to a string");
            String::new()
        }
    }
}

fn from_text<T: DeserializeOwned>(text: String) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(text)).ok()
}

fn to_json<T: Serialize>(value: &T) -> String {
    // Serializing these plain data types cannot fail.
    serde_json::to_string(value).unwrap_or_default()
}

fn from_json<T: DeserializeOwned>(json: &str, what: &str) -> Option<T> {
    serde_json::from_str(json)
        .inspect_err(|e| warn!(error = %e, "stored {what} is unreadable"))
        .ok()
}

/// The database holds cookies, so only its owner may read it (D17). A failure is
/// logged rather than fatal: the app still works, with the folder's default access. The
/// data folder's own outcome is reported in [`Snapshot::not_private`] instead.
fn restrict_to_owner(path: &Path) {
    if let Err(e) = owner_only::restrict(path) {
        warn!(path = %path.display(), error = %e, "could not restrict access to the current user");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use std::sync::{Arc, Mutex};

    use wirecatch_protocol::DEFAULT_QUEUE_ID;
    use wirecatch_protocol::ProxyServerId;
    use wirecatch_protocol::proxy::{ProxySettings, ProxyUse, QueueExceptions};
    use wirecatch_protocol::rules::{AddDownloads, QueueRules};
    use wirecatch_test_support::PATIENCE;

    use super::*;
    use wirecatch_protocol::app::{
        Accent, Category, DownloadStatus, FixAction, NotifyOnFinish, PortablePath, QueueNotify,
        QueueSettings, Schedule, Setting, Theme, TimeOfDay, UserError,
    };

    /// Past the limit, a row's older writes go before any other row's only write.
    #[test]
    fn kept_writes_past_the_limit_keep_each_rows_latest() {
        let ids = |download| LastIds {
            download,
            queue: 1,
            proxy_server: 0,
        };
        let progress = |done| {
            Op::SaveProgress(vec![Progress {
                id: DownloadId(7),
                done,
                total: None,
            }])
        };
        let mut kept = vec![
            Op::SaveLastIds(ids(1)),
            Op::DeleteDownloads(vec![DownloadId(3)]),
        ];
        kept.extend((0..=u64::try_from(MAX_KEPT).unwrap()).map(progress));
        let kept = trim_kept(kept);
        assert!(kept.len() <= MAX_KEPT);
        assert!(
            matches!(&kept[0], Op::SaveLastIds(i) if *i == ids(1)),
            "{kept:?}"
        );
        assert!(matches!(&kept[1], Op::DeleteDownloads(d) if d == &[DownloadId(3)]));
        let last = u64::try_from(MAX_KEPT).unwrap();
        assert!(
            matches!(&kept[2], Op::SaveProgress(p) if p[0].done == last),
            "{:?}",
            kept.get(2)
        );
        assert_eq!(kept.len(), 3);
    }

    fn sample_settings() -> AppSettings {
        serde_json::from_str(include_str!("../samples/settings/defaults.json")).unwrap()
    }

    fn sample_queue() -> Queue {
        Queue {
            id: DEFAULT_QUEUE_ID,
            is_default: true,
            settings: serde_json::from_str(include_str!("../samples/queue_settings/main.json"))
                .unwrap(),
            status: QueueStatus::default(),
        }
    }

    fn download(id: i64) -> StoredDownload {
        StoredDownload {
            summary: DownloadSummary {
                url: "https://example.com/a.zip".into(),
                file_name: "a.zip".into(),
                path: std::env::temp_dir()
                    .join("a.zip")
                    .to_string_lossy()
                    .into_owned(),
                status: DownloadStatus::Failed,
                total: Some(100),
                done: 40,
                error: Some(UserError {
                    message: "expired".into(),
                    fix: Some(FixAction::RefreshLink),
                }),
                added_at: UnixMillis(1),
                proxy: Some("Office (10.0.0.5:1080)".into()),
                ..wirecatch_test_support::downloads::download(id)
            },
            position: 3,
            origin: Origin {
                user_agent: Some("UA".into()),
                headers: vec![Header {
                    name: "Cookie".into(),
                    value: "a=b".into(),
                }],
                forgot_sign_in: false,
                sign_in_refreshed_at: None,
                browser_source: None,
            },
            chosen_by: ChosenBy::Person,
            naming: NameChoice {
                settled: false,
                writing: false,
                name: Some("chosen.zip".into()),
                folder: None,
            },
            media: None,
            stranded: None,
            answers: Answers::default(),
            files: DownloadFiles::default(),
            activity: {
                let mut activity = Activity::default();
                activity.record(
                    UnixMillis(2),
                    wirecatch_records::activity::Event::Failed {
                        message: "expired".into(),
                    },
                );
                activity
            },
        }
    }

    /// Waits, at most [`PATIENCE`], for the store to say it has closed.
    fn wait_closed(closed: oneshot::Receiver<()>) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime
            .block_on(async { tokio::time::timeout(PATIENCE, closed).await })
            .expect("the store closed in time")
            .expect("the store closed");
    }

    /// Closes `store` and waits, at most [`PATIENCE`], until its list can be opened again.
    fn close(store: &Store) {
        let (done, closed) = oneshot::channel();
        store.send(Op::Close(done));
        wait_closed(closed);
    }

    fn ignore_failures() -> SaveWatcher {
        Box::new(|_| {})
    }

    type Told = Arc<Mutex<Vec<SaveNews>>>;

    fn watching() -> (Told, SaveWatcher) {
        let told = Told::default();
        let sink = told.clone();
        (told, Box::new(move |news| sink.lock().unwrap().push(news)))
    }

    fn failures(told: &Told) -> Vec<String> {
        told.lock()
            .unwrap()
            .iter()
            .filter_map(|news| match news {
                SaveNews::Failed(reason) => Some(reason.clone()),
                SaveNews::Recovered => None,
            })
            .collect()
    }

    fn recovered(told: &Told) -> bool {
        told.lock().unwrap().contains(&SaveNews::Recovered)
    }

    #[test]
    fn a_write_that_can_never_pass_is_told_once_however_many_batches_fail() {
        let dir = tempfile::tempdir().unwrap();
        let (told, watcher) = watching();
        let (store, _) = Store::open(dir.path(), watcher).unwrap();
        let other = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        other.execute("DROP TABLE downloads", []).unwrap();

        for id in 1..=3 {
            store.save_downloads(vec![download(id)]);
            store.flush();
        }

        assert_eq!(failures(&told).len(), 1, "{told:?}");
        assert!(!recovered(&told));
    }

    #[test]
    fn another_kind_of_write_passing_does_not_end_a_spell() {
        let dir = tempfile::tempdir().unwrap();
        let (told, watcher) = watching();
        let (store, _) = Store::open(dir.path(), watcher).unwrap();
        let other = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        other.execute("DROP TABLE downloads", []).unwrap();
        store.save_downloads(vec![download(1)]);
        store.flush();

        let counters = LastIds {
            download: 17,
            queue: 5,
            proxy_server: 0,
        };
        store.save_last_ids(counters);
        store.flush();
        let bytes = stored_bytes(&other, LAST_IDS_KEY).unwrap().unwrap();
        assert_eq!(serde_json::from_slice::<LastIds>(&bytes).unwrap(), counters);

        store.save_downloads(vec![download(2)]);
        store.flush();

        assert_eq!(failures(&told).len(), 1, "{told:?}");
        assert!(!recovered(&told));
    }

    #[test]
    fn the_same_kind_of_write_passing_again_ends_a_spell() {
        let dir = tempfile::tempdir().unwrap();
        let (told, watcher) = watching();
        let (store, _) = Store::open(dir.path(), watcher).unwrap();
        store.save_downloads(vec![download(3)]);
        store.flush();
        let other = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        other
            .execute_batch(
                "CREATE TRIGGER refuse_two BEFORE INSERT ON downloads WHEN NEW.id = 2
                 BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
            )
            .unwrap();
        store.save_downloads(vec![download(2)]);
        store.flush();
        let mut expected = told.lock().unwrap().clone();
        assert!(
            matches!(
                expected.as_slice(),
                [SaveNews::Failed(reason)] if reason.contains("injected failure")
            ),
            "{expected:?}"
        );

        store.save_downloads(vec![download(1)]);
        store.flush();

        expected.push(SaveNews::Recovered);
        assert_eq!(*told.lock().unwrap(), expected);
        assert_eq!(stored_ids(&other), vec![1, 3]);
    }

    #[test]
    fn kept_writes_landing_tell_that_saving_recovered() {
        let dir = tempfile::tempdir().unwrap();
        let (told, watcher) = watching();
        let (store, _) = Store::open(dir.path(), watcher).unwrap();
        let other = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        other.execute_batch("BEGIN EXCLUSIVE").unwrap();
        store.save_downloads(vec![download(1)]);
        store.flush();
        assert_eq!(failures(&told).len(), 1, "{told:?}");
        assert!(!recovered(&told));

        other.execute_batch("COMMIT").unwrap();
        store.flush();

        assert!(recovered(&told));
        assert_eq!(stored_ids(&other), vec![1]);
    }

    #[test]
    fn a_retry_that_still_fails_tells_the_failure_again() {
        let dir = tempfile::tempdir().unwrap();
        let (told, watcher) = watching();
        let (store, _) = Store::open(dir.path(), watcher).unwrap();
        let other = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        other.execute_batch("BEGIN EXCLUSIVE").unwrap();
        store.save_downloads(vec![download(1)]);
        store.flush();
        assert!(matches!(
            told.lock().unwrap().as_slice(),
            [SaveNews::Failed(_)]
        ));

        store.retry_kept();
        store.flush();

        assert!(
            matches!(
                told.lock().unwrap().as_slice(),
                [SaveNews::Failed(_), SaveNews::Failed(_)]
            ),
            "{told:?}"
        );
        other.execute_batch("COMMIT").unwrap();
    }

    #[test]
    fn a_retry_with_nothing_kept_ends_a_spell() {
        let dir = tempfile::tempdir().unwrap();
        let (told, watcher) = watching();
        let (store, _) = Store::open(dir.path(), watcher).unwrap();
        let other = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        other.execute("DROP TABLE downloads", []).unwrap();
        store.save_downloads(vec![download(1)]);
        store.flush();

        let initial = told.lock().unwrap().clone();
        assert!(
            matches!(
                initial.as_slice(),
                [SaveNews::Failed(reason)] if reason.contains("downloads")
            ),
            "{initial:?}"
        );

        store.retry_kept();
        store.flush();

        let mut expected = initial;
        expected.push(SaveNews::Recovered);
        assert_eq!(*told.lock().unwrap(), expected);

        // A new permanent failure must start a new spell, not be suppressed as the old one.
        store.save_downloads(vec![download(2)]);
        store.flush();
        let after = told.lock().unwrap();
        assert!(
            matches!(
                after.strip_prefix(expected.as_slice()),
                Some([SaveNews::Failed(reason)]) if reason.contains("downloads")
            ),
            "{after:?}"
        );
    }

    #[tokio::test]
    async fn a_write_that_keeps_failing_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let reports = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = reports.clone();
        let (store, _) = Store::open(
            dir.path(),
            Box::new(move |news| {
                if let SaveNews::Failed(reason) = news {
                    sink.lock().unwrap().push(reason);
                }
            }),
        )
        .unwrap();
        store.save_downloads(vec![download(1)]);
        store.flush();
        assert!(reports.lock().unwrap().is_empty());

        // Something outside the app breaks the database.
        let other = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        other.execute("DROP TABLE downloads", []).unwrap();
        store.save_downloads(vec![download(2)]);
        store.flush();
        let reports = reports.lock().unwrap();
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert!(reports[0].contains("downloads"), "{reports:?}");
    }

    /// Closing waits for one more try of a failing write, not for every pause between its
    /// retries: an app that quits while the disk is busy quits at once.
    #[test]
    fn closing_does_not_wait_out_the_pauses_between_retries() {
        let dir = tempfile::tempdir().unwrap();
        // The writer stops at the start of its first back-off until the close is queued, so
        // the close always arrives during that wait. Every back-off is counted: a writer that
        // waited out its pauses would back off once per pause.
        let back_offs = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let hook: BackOffHook = Box::new({
            let back_offs = back_offs.clone();
            move || {
                if back_offs.fetch_add(1, Ordering::SeqCst) == 0 {
                    entered_tx
                        .send(())
                        .expect("the test waits for the back-off");
                    released.recv().expect("the test lets the writer go on");
                }
            }
        });
        let (store, _) = Store::open_watched(dir.path(), ignore_failures(), hook).unwrap();

        // Something outside the app holds the database, so every try of the next write fails as busy.
        let other = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        other.execute_batch("BEGIN EXCLUSIVE").unwrap();
        store.save_downloads(vec![download(2)]);
        entered
            .recv_timeout(PATIENCE)
            .expect("the failed write backs off");
        let (done, closed) = oneshot::channel();
        store.send(Op::Close(done));
        release.send(()).unwrap();
        wait_closed(closed);
        assert_eq!(
            back_offs.load(Ordering::SeqCst),
            1,
            "closing waited out the pauses between retries"
        );
    }

    /// Writes that arrive while a failed batch waits to be tried again are kept, in order,
    /// and a close that arrives then ends the wait: the failed write gets one more try, and
    /// everything sent before the close is saved.
    #[test]
    fn writes_and_a_close_during_the_back_off_are_kept_in_order() {
        let dir = tempfile::tempdir().unwrap();
        // The writer stops at the start of its back-off until the test has queued its work,
        // so everything below arrives during the wait, whatever the timing.
        let (entered_tx, entered) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let hook: BackOffHook = Box::new(move || {
            entered_tx
                .send(())
                .expect("the test waits for the back-off");
            released.recv().expect("the test lets the writer go on");
        });
        let (store, _) = Store::open_watched(dir.path(), ignore_failures(), hook).unwrap();
        let other = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        other.execute_batch("BEGIN EXCLUSIVE").unwrap();

        store.save_downloads(vec![download(2)]);
        entered
            .recv_timeout(PATIENCE)
            .expect("the failed write backs off");
        store.save_downloads(vec![download(3)]);
        store.delete_downloads(vec![DownloadId(3)]);
        store.save_downloads(vec![download(1)]);
        store.delete_downloads(vec![DownloadId(5)]);
        other.execute_batch("COMMIT").unwrap();
        let (done, closed) = oneshot::channel();
        store.send(Op::Close(done));
        release.send(()).unwrap();
        // A second back-off would find nobody to let it go on, and the close would fail.
        drop(release);
        wait_closed(closed);
        assert_eq!(stored_ids(&other), vec![1, 2]);
    }

    fn stored_ids(conn: &Connection) -> Vec<i64> {
        let mut stmt = conn
            .prepare("SELECT id FROM downloads ORDER BY id")
            .unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<i64>>>()
            .unwrap()
    }

    /// One write that can never pass must not take the others in its batch down with it.
    #[tokio::test]
    async fn a_write_that_can_never_pass_is_dropped_and_the_others_are_saved() {
        let dir = tempfile::tempdir().unwrap();
        let reports = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = reports.clone();
        let (store, _) = Store::open(
            dir.path(),
            Box::new(move |news| {
                if let SaveNews::Failed(reason) = news {
                    sink.lock().unwrap().push(reason);
                }
            }),
        )
        .unwrap();
        store.save_downloads(vec![download(3)]);
        store.flush();

        // Something outside the app makes saving download 2 fail, the same way every time.
        let other = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        other
            .execute_batch(
                "CREATE TRIGGER refuse_two BEFORE INSERT ON downloads WHEN NEW.id = 2
                 BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
            )
            .unwrap();
        store.save_downloads(vec![download(1), download(2)]);
        store.delete_downloads(vec![DownloadId(3)]);
        store.flush();
        assert_eq!(stored_ids(&other), vec![1], "the other writes were lost");
        assert!(
            reports.lock().unwrap()[0].contains("injected failure"),
            "{reports:?}"
        );

        // It is not kept to fail every later batch: gone, it is not tried again.
        other.execute_batch("DROP TRIGGER refuse_two").unwrap();
        store.save_last_ids(LastIds::default());
        store.flush();
        assert_eq!(stored_ids(&other), vec![1]);
    }

    #[tokio::test]
    async fn writes_that_fail_while_the_database_is_busy_are_kept_until_they_pass() {
        let dir = tempfile::tempdir().unwrap();
        let (told, watcher) = watching();
        let (store, _) = Store::open(dir.path(), watcher).unwrap();
        store.save_downloads(vec![download(3)]);
        store.flush();

        let other = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        assert_eq!(stored_ids(&other), vec![3]);
        other.execute_batch("BEGIN EXCLUSIVE").unwrap();
        store.save_downloads(vec![download(1), download(2), download(4)]);
        store.flush();
        let mut expected = told.lock().unwrap().clone();
        assert!(matches!(expected.as_slice(), [SaveNews::Failed(_)]));
        // A second batch failing in the same spell is not reported again. It must
        // delete both the previously saved row and one from the first kept batch.
        store.delete_downloads(vec![DownloadId(3), DownloadId(4)]);
        store.flush();
        assert_eq!(*told.lock().unwrap(), expected);

        // Once the database is free, the kept writes land, in their order.
        other.execute_batch("COMMIT").unwrap();
        store.save_last_ids(LastIds::default());
        store.flush();
        assert_eq!(stored_ids(&other), vec![1, 2]);
        expected.push(SaveNews::Recovered);
        assert_eq!(*told.lock().unwrap(), expected);
    }

    #[tokio::test]
    async fn a_media_download_keeps_what_it_downloads() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        let mut row = download(1);
        let media = StoredMedia {
            summary: wirecatch_protocol::app::MediaSummary {
                quality: "1080p".into(),
                source: wirecatch_protocol::extension::MediaKind::Page,
                video_key: None,
                instead_of: None,
            },
            job: Some(MediaJob::Page {
                video: "137".to_string().try_into().ok(),
                audio: "140".to_string().try_into().ok(),
                output: None,
                keep_ext: None,
                conversion_failed: false,
            }),
        };
        row.summary.media = Some(media.summary.clone());
        row.media = Some(media);
        store.save_downloads(vec![row.clone()]);
        store.close(PATIENCE).await;
        let (_store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(snapshot.downloads, vec![row]);
    }

    /// CORE-7: a running download's progress is saved alone, leaving the rest of its row as it
    /// was saved; progress for a download not saved yet makes no row.
    #[tokio::test]
    async fn progress_is_saved_without_the_rest_of_the_row() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        let row = download(1);
        store.save_downloads(vec![row.clone()]);
        store.save_progress(vec![
            Progress {
                id: DownloadId(1),
                done: 500,
                total: Some(1000),
            },
            Progress {
                id: DownloadId(9),
                done: 1,
                total: None,
            },
        ]);
        store.close(PATIENCE).await;
        let (_store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        let mut expected = row;
        expected.summary.done = 500;
        expected.summary.total = Some(1000);
        assert_eq!(snapshot.downloads, vec![expected]);
    }

    // The list holds cookies (D17), yet a data folder that could not be made private was
    // only logged, so the person never learned other accounts might read it (CORE-22).
    #[test]
    fn a_data_folder_that_cannot_be_made_private_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let (store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert!(!snapshot.not_private, "{snapshot:?}");
        close(&store);
        wirecatch_files::owner_only::refuse_on_this_thread();
        let (_store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert!(snapshot.not_private, "{snapshot:?}");
    }

    /// A media download whose stored details are damaged must not run as a
    /// plain download of its page.
    #[tokio::test]
    async fn damaged_media_details_become_a_failed_download() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        let mut row = download(1);
        row.summary.status = DownloadStatus::Queued;
        row.summary.error = None;
        row.media = Some(StoredMedia {
            summary: MediaSummary {
                quality: "1080p".into(),
                source: MediaKind::Page,
                video_key: None,
                instead_of: None,
            },
            job: None,
        });
        store.save_downloads(vec![row]);
        store.close(PATIENCE).await;
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        conn.execute("UPDATE downloads SET media = '{\"broken'", [])
            .unwrap();
        drop(conn);
        let (_store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        let loaded = &snapshot.downloads[0];
        assert_eq!(loaded.summary.status, DownloadStatus::Failed);
        assert_eq!(loaded.summary.error, Some(unreadable()));
        assert_eq!(
            loaded.media.as_ref().and_then(|m| m.job.clone()),
            Some(MediaJob::Unreadable)
        );
    }

    /// A page download stored by a build that passed any format id to yt-dlp, with an id this build refuses (D31): it fails as unreadable rather than run with a selection yt-dlp would read as something else.
    #[tokio::test]
    async fn a_stored_format_id_this_build_refuses_reads_as_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        let id = |id: &str| wirecatch_records::media::FormatId::try_from(id.to_string()).unwrap();
        let mut row = download(1);
        row.summary.status = DownloadStatus::Paused;
        row.summary.error = None;
        row.media = Some(StoredMedia {
            summary: MediaSummary {
                quality: "1080p".into(),
                source: MediaKind::Page,
                video_key: None,
                instead_of: None,
            },
            job: Some(MediaJob::Page {
                video: Some(id("137")),
                audio: Some(id("140")),
                output: None,
                keep_ext: None,
                conversion_failed: false,
            }),
        });
        store.save_downloads(vec![row]);
        store.close(PATIENCE).await;
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        let changed = conn
            .execute(
                "UPDATE downloads SET media = replace(media, '\"137\"', '\"bestvideo[height<=720]\"')",
                [],
            )
            .unwrap();
        assert_eq!(changed, 1);
        drop(conn);
        let (_store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        let loaded = &snapshot.downloads[0];
        assert_eq!(loaded.summary.status, DownloadStatus::Failed);
        assert_eq!(loaded.summary.error, Some(unreadable()));
        assert_eq!(
            loaded.media.as_ref().and_then(|m| m.job.clone()),
            Some(MediaJob::Unreadable)
        );
    }

    #[tokio::test]
    async fn everything_written_is_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let (store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert!(snapshot.settings.is_none() && snapshot.queues.is_empty());

        let queue = Queue {
            id: QueueId(4),
            is_default: false,
            settings: QueueSettings {
                name: "Night".into(),
                description: "Large files overnight".into(),
                max_concurrent: Setting::Own(2),
                speed_limit: Setting::Own(1000),
                connections: Setting::Own(4),
                proxy: Setting::Own(ProxyUse::Server(ProxyServerId(2))),
                exceptions: Setting::Own(QueueExceptions {
                    app_hosts: true,
                    use_hosts: true,
                    hosts: vec!["intranet.example".into()],
                    ..QueueExceptions::default()
                }),
                add_downloads: AddDownloads::Auto(QueueRules {
                    enabled: true,
                    sites: vec!["example.com".into()],
                    categories: vec![Category::Archive],
                    ..QueueRules::default()
                }),
                schedule: Some(Schedule {
                    start: TimeOfDay {
                        hour: 1,
                        minute: 30,
                    },
                    stop: None,
                    days: vec![],
                }),
                notify: QueueNotify::WhenDone,
                folder: Setting::Own(PortablePath("{Downloads}/Night".into())),
                icon: Some("moon".into()),
            },
            status: QueueStatus {
                paused: true,
                running_outside_schedule: false,
                running_until_empty: true,
            },
        };
        let settings = sample_settings();
        let profiles: Vec<SavedProxyServer> =
            serde_json::from_str(include_str!("../samples/proxy_servers/example.json")).unwrap();
        let logins: Logins =
            serde_json::from_str(include_str!("../samples/proxy_logins/example.json")).unwrap();
        store.save_queues(vec![queue.clone()]);
        store.save_settings(settings.clone());
        store.save_proxy_servers(profiles.clone());
        store.save_proxy_logins(logins.clone());
        store.save_downloads(vec![download(1), download(2)]);
        store.delete_downloads(vec![DownloadId(2)]);
        store.close(PATIENCE).await;

        let (_store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(snapshot.settings, Some(settings));
        assert_eq!(snapshot.queues, vec![queue]);
        assert_eq!(snapshot.downloads, vec![download(1)]);
        assert_eq!(snapshot.proxy_servers, profiles);
        assert_eq!(snapshot.proxy_logins, logins);
    }

    /// Files in `dir` whose names start with `prefix`.
    fn files_starting(dir: &Path, prefix: &str) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(prefix)
            })
            .collect()
    }

    fn assert_set_aside(dir: &Path, snapshot: &Snapshot, original: &[u8]) {
        let [Recovery::Damaged { kept_at }] = snapshot.recoveries.as_slice() else {
            panic!(
                "expected a damaged list to be set aside, got {:?}",
                snapshot.recoveries
            );
        };
        assert_eq!(
            std::fs::read(kept_at).unwrap(),
            original,
            "the damaged file is kept as it was"
        );
        assert!(snapshot.downloads.is_empty() && snapshot.queues.is_empty());
        let damaged = format!("{DATABASE_FILE}{DAMAGED_SUFFIX}");
        assert_eq!(files_starting(dir, &damaged).len(), 1);
    }

    // A damaged file used to stop the app from opening on every start, with advice to restart that could never help.
    // Two managers on one download list overwrite each other's rows, and the second one's
    // start can even set the first one's live file aside as damaged. The endpoint was the
    // only guard, and a copy that could not claim it (an unelevated copy beside an elevated
    // one, or a name another account squats) went on and opened the list anyway.
    #[test]
    fn a_second_store_on_the_same_list_is_refused_while_the_first_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        store.save_downloads(vec![download(1)]);
        let second = Store::open(dir.path(), ignore_failures());
        assert!(
            matches!(second, Err(StoreError::AlreadyOpen { .. })),
            "a second store opened the same list"
        );
        close(&store);
        let (_, reopened) = Store::open(dir.path(), ignore_failures())
            .expect("the list opens again once the first store has closed");
        assert_eq!(reopened.downloads.len(), 1);
    }

    #[test]
    fn a_closed_store_has_let_go_of_its_list() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        close(&store);
        let lock = File::open(lock_path(&dir.path().join(DATABASE_FILE))).unwrap();
        assert!(
            lock.try_lock().is_ok(),
            "the lock was still held after the close"
        );
    }

    /// Set in a copy of this test binary that holds a list open for the test below.
    const HOLD_LIST_VAR: &str = "WIRECATCH_TEST_HOLD_LIST";

    /// What the holding copy prints once it has the list, at the end of the line the test
    /// harness starts with the test's name.
    const HELD: &str = "list-held";

    // The case the endpoint missed: another process of the app (an elevated copy, say, whose
    // endpoint an unelevated one cannot even inspect) has the list. Elevation itself cannot
    // be set up without a prompt, so the other copy is a separate process with the same rights;
    // the lock is the system's and ignores them.
    #[test]
    fn a_list_another_process_has_open_is_refused_until_it_closes() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};

        const NAME: &str = "tests::a_list_another_process_has_open_is_refused_until_it_closes";
        if let Some(dir) = std::env::var_os(HOLD_LIST_VAR) {
            let (_store, _) = Store::open(Path::new(&dir), ignore_failures()).unwrap();
            println!("{HELD}");
            // Holds the list until the test closes this copy's input.
            std::io::stdin().lines().for_each(drop);
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut holder = Command::new(std::env::current_exe().unwrap())
            .args([NAME, "--exact", "--nocapture", "--test-threads=1"])
            .env(HOLD_LIST_VAR, dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(holder.stdout.take().unwrap()).lines();
        let held = output
            .by_ref()
            .map_while(std::result::Result::ok)
            .any(|line| line.ends_with(HELD));
        assert!(held, "the other copy never opened the list");

        let refused = Store::open(dir.path(), ignore_failures());
        assert!(
            matches!(refused, Err(StoreError::AlreadyOpen { .. })),
            "opened a list another process has open"
        );
        drop(holder.stdin.take());
        // Read the rest, so the other copy can finish writing its report and exit.
        output.for_each(drop);
        assert!(holder.wait().unwrap().success());
        Store::open(dir.path(), ignore_failures()).expect("free once the other copy exits");
    }

    #[test]
    fn a_file_that_is_not_a_database_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let garbage =
            b"this is not a database, just some bytes a sync tool left behind".repeat(100);
        std::fs::write(dir.path().join(DATABASE_FILE), &garbage).unwrap();

        let (store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();

        assert_set_aside(dir.path(), &snapshot, &garbage);
        store.save_downloads(vec![download(1)]);
        close(&store);
        let (_, reopened) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(reopened.recoveries, vec![], "the new list opens normally");
    }

    #[test]
    fn a_truncated_database_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DATABASE_FILE);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE filler (data BLOB);")
                .unwrap();
            for _ in 0..64 {
                conn.execute("INSERT INTO filler VALUES (zeroblob(4096))", [])
                    .unwrap();
            }
        }
        let whole = std::fs::read(&path).unwrap();
        let cut = &whole[..whole.len() / 2];
        std::fs::write(&path, cut).unwrap();

        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();

        assert_set_aside(dir.path(), &snapshot, cut);
    }

    // The kept journal was renamed to `wirecatch.db-wal.damaged-<t>`, a name SQLite never pairs with
    // `wirecatch.db.damaged-<t>`, and closing the connection that found the damage folded the journal
    // into the damaged file first: whatever was still in it was lost to anyone recovering the list.
    #[test]
    fn a_damaged_list_keeps_its_journal_under_the_name_sqlite_pairs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DATABASE_FILE);
        // A list in WAL mode: older pages in the file, the newest still in its journal.
        let source = tempfile::tempdir().unwrap();
        let source_path = source.path().join(DATABASE_FILE);
        let conn = Connection::open(&source_path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        conn.execute_batch("CREATE TABLE filler (data BLOB); CREATE TABLE recent (n INTEGER);")
            .unwrap();
        for _ in 0..16 {
            conn.execute("INSERT INTO filler VALUES (zeroblob(4096))", [])
                .unwrap();
        }
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        conn.execute("INSERT INTO recent VALUES (1)", []).unwrap();
        let journal = std::fs::read(with_suffix(&source_path, "-wal")).unwrap();
        assert_ne!(journal, [] as [u8; 0]);
        // Damage to pages in the file itself, past its header.
        let mut damaged = std::fs::read(&source_path).unwrap();
        let page = 4096;
        for start in (2 * page..damaged.len()).step_by(page) {
            damaged[start..start + 16].fill(0xFF);
        }
        std::fs::write(&path, &damaged).unwrap();
        std::fs::write(with_suffix(&path, "-wal"), &journal).unwrap();
        drop(conn);

        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();

        let [Recovery::Damaged { kept_at }] = snapshot.recoveries.as_slice() else {
            panic!(
                "expected the list to be set aside, got {:?}",
                snapshot.recoveries
            );
        };
        let kept = std::fs::read(with_suffix(kept_at, "-wal")).unwrap();
        assert!(
            kept == journal,
            "the journal is kept as it was, next to the list"
        );
    }

    // When renaming the journal failed after the list itself had moved, the start failed, and the
    // list and its journal were left apart.
    #[cfg(windows)]
    #[test]
    fn a_damaged_list_that_cannot_move_whole_stays_where_it_is() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DATABASE_FILE);
        let garbage = b"not a database".repeat(100);
        std::fs::write(&path, &garbage).unwrap();
        let journal = with_suffix(&path, "-wal");
        std::fs::write(&journal, b"journal").unwrap();
        // Held open without sharing, like a sync tool can, so it cannot be renamed.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&journal)
            .unwrap();

        assert!(Store::open(dir.path(), ignore_failures()).is_err());

        drop(held);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            garbage,
            "the list moved back"
        );
        assert!(journal.exists());
    }

    // A failed migration leaves the logical schema and data intact, not a damaged list.
    #[test]
    fn a_failed_upgrade_leaves_the_list_as_it_was() {
        for (conflict, absent) in [
            ("paused", "running_outside_schedule"),
            ("running_outside_schedule", "paused"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(DATABASE_FILE);
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            // The second case fails only after the first ALTER TABLE has succeeded.
            conn.execute_batch(&format!(
                "ALTER TABLE queues ADD COLUMN {conflict} INTEGER NOT NULL DEFAULT 0;
                 INSERT INTO queues
                   (id, position, name, max_concurrent, is_default, {conflict})
                 VALUES (1, 0, 'Original queue', 3, 1, 7);"
            ))
            .unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            drop(conn);

            let Err(StoreError::Database(rusqlite::Error::SqliteFailure(_, Some(reason)))) =
                Store::open(dir.path(), ignore_failures())
            else {
                panic!("expected the migration to fail on {conflict}");
            };
            assert!(
                reason.contains(&format!("duplicate column name: {conflict}")),
                "{reason}"
            );

            let conn = Connection::open(&path).unwrap();
            let version: u32 = conn
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .unwrap();
            assert_eq!(version, 1);
            let columns: i64 = conn
                .query_row(
                    "SELECT count(*) FROM pragma_table_info('queues') WHERE name = ?1",
                    [absent],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(columns, 0, "{absent} must not survive the failed migration");
            let saved: (String, i64) = conn
                .query_row(
                    &format!("SELECT name, {conflict} FROM queues WHERE id = 1"),
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(saved, ("Original queue".to_owned(), 7));
        }
    }

    // The copy before an upgrade was required: when it could not be made (no room for a second
    // list on a nearly full disk), the app did not start.
    #[test]
    fn an_upgrade_goes_ahead_when_no_copy_can_be_made() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        drop(conn);
        // A folder where the copy goes: neither removing nor writing it can work.
        let backup = dir.path().join(format!("{DATABASE_FILE}{BACKUP_SUFFIX}1"));
        std::fs::create_dir(&backup).unwrap();
        std::fs::write(backup.join("keep"), b"").unwrap();

        Store::open(dir.path(), ignore_failures()).unwrap();

        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version as usize, MIGRATIONS.len());
    }

    // Copies set aside or taken before an upgrade hold every download's cookies and were kept for
    // good.
    #[test]
    fn old_copies_of_the_list_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let old = std::time::SystemTime::now() - KEEP_COPIES_FOR - Duration::from_secs(60);
        let copy = |suffix: &str, modified: Option<std::time::SystemTime>| {
            let path = dir.path().join(format!("{DATABASE_FILE}{suffix}"));
            let file = std::fs::File::create(&path).unwrap();
            if let Some(modified) = modified {
                file.set_modified(modified).unwrap();
            }
            path
        };
        let old_damaged = copy(&format!("{DAMAGED_SUFFIX}1"), Some(old));
        let old_journal = copy(&format!("{DAMAGED_SUFFIX}1-wal"), Some(old));
        let old_backup = copy(&format!("{BACKUP_SUFFIX}1"), Some(old));
        let stamp_now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis();
        let recent = copy(&format!("{DAMAGED_SUFFIX}{stamp_now}"), None);
        // The stamp says when it was set aside, whatever a later touch of the file says.
        let old_touched = copy(&format!("{DAMAGED_SUFFIX}1-shm"), None);
        let unrelated = dir.path().join("notes.txt");
        std::fs::File::create(&unrelated)
            .unwrap()
            .set_modified(old)
            .unwrap();

        Store::open(dir.path(), ignore_failures()).unwrap();

        for gone in [old_damaged, old_journal, old_backup, old_touched] {
            assert!(!gone.exists(), "{}", gone.display());
        }
        assert!(recent.exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn a_database_is_copied_before_its_schema_is_upgraded() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        insert_old_download(&conn);
        drop(conn);

        Store::open(dir.path(), ignore_failures()).unwrap();

        let backup = dir.path().join(format!("{DATABASE_FILE}{BACKUP_SUFFIX}1"));
        let copy = Connection::open(&backup).unwrap();
        let version: u32 = copy
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        let rows: i64 = copy
            .query_row("SELECT count(*) FROM downloads", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            (version, rows),
            (1, 1),
            "the copy is the list as it was before the upgrade"
        );
    }

    #[tokio::test]
    async fn negative_counts_are_repaired_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        let mut finished = download(3);
        finished.summary.status = DownloadStatus::Completed;
        finished.summary.done = 100;
        store.save_downloads(vec![download(1), download(2), finished.clone()]);
        store.close(PATIENCE).await;
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        conn.execute(
            "UPDATE downloads SET total = -1, done = -5 WHERE id = 2",
            [],
        )
        .unwrap();
        // A finished download is whole: its count comes back as its size.
        conn.execute("UPDATE downloads SET done = -1 WHERE id = 3", [])
            .unwrap();
        drop(conn);

        let (store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(
            snapshot.recoveries,
            vec![Recovery::ValuesReset { downloads: 2 }]
        );
        let mut repaired = download(2);
        repaired.summary.total = None;
        repaired.summary.done = 0;
        let expected = vec![download(1), repaired, finished];
        assert_eq!(snapshot.downloads, expected);
        store.close(PATIENCE).await;

        let (_, again) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(again.recoveries, vec![], "told once");
        assert_eq!(again.downloads, expected);
    }

    /// Repairs found on the same start are all reported, since each is written
    /// back at once and would not be found again.
    #[tokio::test]
    async fn every_repair_of_one_start_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        store.save_downloads(vec![download(1), download(2)]);
        store.close(PATIENCE).await;
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        conn.execute("UPDATE downloads SET done = -5 WHERE id = 1", [])
            .unwrap();
        conn.execute(
            "UPDATE downloads SET status = 'from_a_newer_version' WHERE id = 2",
            [],
        )
        .unwrap();
        drop(conn);

        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(
            snapshot.recoveries,
            vec![
                Recovery::UnreadableKept(1),
                Recovery::ValuesReset { downloads: 1 }
            ]
        );
    }

    // Rows this build could not read were deleted for good, including rows a newer version wrote
    // with a status this one does not know, which going back to an older version then lost.
    #[tokio::test]
    async fn unreadable_downloads_are_kept_without_their_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        let mut signed_in = download(2);
        signed_in.origin.headers = vec![
            Header {
                name: "Cookie".into(),
                value: "session=secret".into(),
            },
            Header {
                name: "Referer".into(),
                value: "https://example.com/".into(),
            },
        ];
        store.save_downloads(vec![download(1), signed_in]);
        store.close(PATIENCE).await;
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        conn.execute(
            "UPDATE downloads SET status = 'from_a_newer_version' WHERE id = 2",
            [],
        )
        .unwrap();
        drop(conn);

        let (store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(snapshot.recoveries, vec![Recovery::UnreadableKept(1)]);
        assert_eq!(snapshot.downloads, vec![download(1)]);
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        let origin: String = conn
            .query_row("SELECT origin FROM downloads WHERE id = 2", [], |row| {
                row.get(0)
            })
            .unwrap();
        drop(conn);
        assert!(!origin.contains("secret"), "{origin}");
        assert!(origin.contains("Referer"), "{origin}");
        store.close(PATIENCE).await;

        let (_, again) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(again.recoveries, vec![], "told once");
        assert_eq!(again.downloads, vec![download(1)]);
    }

    #[tokio::test]
    async fn a_damaged_origin_costs_only_the_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        store.save_downloads(vec![download(1), download(2)]);
        store.close(PATIENCE).await;
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        conn.execute(
            "UPDATE downloads SET origin = 'Cookie: session=secret' WHERE id = 2",
            [],
        )
        .unwrap();
        drop(conn);

        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(snapshot.recoveries, vec![]);
        let mut recovered = download(2);
        recovered.origin = forgotten_origin();
        assert_eq!(snapshot.downloads, vec![download(1), recovered]);
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        let origin: String = conn
            .query_row("SELECT origin FROM downloads WHERE id = 2", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(!origin.contains("secret"), "{origin}");
    }

    #[test]
    fn a_newer_database_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        drop(conn);
        let err = Store::open(dir.path(), ignore_failures()).unwrap_err();
        assert!(matches!(err, StoreError::TooNew { found: 99, .. }));
        assert!(err.to_string().contains("Update Wirecatch"));
    }

    #[test]
    fn a_database_from_the_first_version_is_upgraded_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute(
            "INSERT INTO queues (id, position, name, max_concurrent, is_default)
             VALUES (1, 0, 'Main', 3, 1)",
            [],
        )
        .unwrap();
        insert_old_download(&conn);
        drop(conn);

        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        let main = &snapshot.queues[0];
        assert_eq!(main.settings, QueueSettings::new("Main"));
        assert_eq!(main.status, QueueStatus::default());
        assert_old_download_upgraded(&snapshot);
    }

    #[tokio::test]
    async fn a_proxy_server_that_cannot_be_read_loses_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        let profiles: Vec<SavedProxyServer> =
            serde_json::from_str(include_str!("../samples/proxy_servers/example.json")).unwrap();
        store.save_proxy_servers(profiles.clone());
        store.close(PATIENCE).await;
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        conn.execute(
            r"UPDATE settings SET value = json_set(value, '$[1].last_test.result.outcome', 'from_a_later_build')
               WHERE key = 'proxy_servers'",
            [],
        )
        .unwrap();
        drop(conn);

        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        let ids: Vec<_> = snapshot.proxy_servers.iter().map(|p| p.id).collect();
        assert_eq!(ids, [profiles[0].id, profiles[2].id]);
    }

    /// A proxy server of a kind this build does not know, or of none, is set aside rather than used as an HTTP proxy.
    #[tokio::test]
    async fn a_proxy_server_of_an_unknown_kind_is_set_aside() {
        for change in [
            r"json_set(value, '$[1].settings.kind', 'from_a_later_build')",
            r"json_remove(value, '$[1].settings.kind')",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
            let profiles: Vec<SavedProxyServer> =
                serde_json::from_str(include_str!("../samples/proxy_servers/example.json"))
                    .unwrap();
            store.save_proxy_servers(profiles.clone());
            store.close(PATIENCE).await;
            let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
            conn.execute(
                &format!("UPDATE settings SET value = {change} WHERE key = 'proxy_servers'"),
                [],
            )
            .unwrap();
            drop(conn);

            let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
            let ids: Vec<_> = snapshot.proxy_servers.iter().map(|p| p.id).collect();
            assert_eq!(ids, [profiles[0].id, profiles[2].id], "{change}");
        }
    }

    #[test]
    fn the_manual_proxies_go_and_queues_follow_the_apps_proxy() {
        let dir = tempfile::tempdir().unwrap();
        let before = MIGRATIONS
            .iter()
            .position(|step| step.contains("proxy_passwords"))
            .unwrap();
        database_with_settings(dir.path(), before, true);
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        conn.execute(
            r#"UPDATE settings SET value = json_set(value, '$.proxy',
                 json('{"mode":"manual","per_protocol":false,"all":{"host":"proxy.example","port":8080}}'))
               WHERE key = 'app'"#,
            [],
        )
        .unwrap();
        conn.execute(
            r#"INSERT INTO settings (key, value) VALUES ('proxy_passwords', '{"all":"secret"}')"#,
            [],
        )
        .unwrap();
        let mut main = serde_json::to_value(QueueSettings::new("Main")).unwrap();
        let fields = main.as_object_mut().unwrap();
        fields.remove("proxy");
        fields.remove("exceptions");
        conn.execute(
            "INSERT INTO queues (id, position, is_default, paused, running_outside_schedule, settings)
             VALUES (1, 0, 1, 0, 0, ?1)",
            [main.to_string()],
        )
        .unwrap();
        drop(conn);

        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        let settings = snapshot.settings.expect("the settings survive");
        assert_eq!(settings.proxy, ProxySettings::default());
        assert!(
            settings.extension.ask_before_download,
            "nothing else changes"
        );
        assert!(snapshot.proxy_logins.is_empty());
        assert_eq!(snapshot.queues[0].settings, QueueSettings::new("Main"));
    }

    #[test]
    fn queues_are_carried_over_when_their_settings_become_one_value() {
        let dir = tempfile::tempdir().unwrap();
        let before = MIGRATIONS
            .iter()
            .position(|step| step.contains("queues_before_settings"))
            .unwrap();
        database_with_settings(dir.path(), before, true);
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        let night = Schedule {
            start: TimeOfDay { hour: 1, minute: 0 },
            stop: None,
            days: vec![],
        };
        conn.execute(
            "INSERT INTO queues (id, position, name, max_concurrent, speed_limit, schedule,
                                 is_default, paused, running_outside_schedule, notify)
             VALUES (1, 0, 'Main', 3, NULL, NULL, 1, 0, 0, 'each_download'),
                    (5, 2, 'Broken', 1, -1, 'not json', 0, 0, 0, 'each_download'),
                    (4, 1, 'Night', 2, 1000, ?1, 0, 1, 1, 'when_done')",
            [to_json(&night)],
        )
        .unwrap();
        drop(conn);

        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        let queue = |id, is_default, settings, status| Queue {
            id: QueueId(id),
            is_default,
            settings,
            status,
        };
        let running = QueueStatus::default();
        assert_eq!(
            snapshot.queues,
            vec![
                queue(1, true, QueueSettings::new("Main"), running),
                queue(
                    4,
                    false,
                    QueueSettings {
                        schedule: Some(night),
                        notify: QueueNotify::WhenDone,
                        ..QueueSettings::new("Night")
                    },
                    QueueStatus {
                        paused: true,
                        running_outside_schedule: true,
                        running_until_empty: false,
                    }
                ),
                queue(5, false, QueueSettings::new("Broken"), running),
            ]
        );
    }

    #[test]
    fn a_database_from_the_second_version_is_upgraded_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.execute_batch(MIGRATIONS[1]).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        conn.execute(
            "INSERT INTO queues (id, position, name, max_concurrent, is_default, paused,
                                 running_outside_schedule)
             VALUES (1, 0, 'Main', 3, 1, 1, 0)",
            [],
        )
        .unwrap();
        insert_old_download(&conn);
        drop(conn);

        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert!(
            snapshot.queues[0].status.paused,
            "the queue's pause was lost"
        );
        assert_old_download_upgraded(&snapshot);
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        let version: u32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, schema_version());
    }

    /// A download as versions before 3 stored it, whose path was always final.
    fn insert_old_download(conn: &Connection) {
        conn.execute(
            "INSERT INTO downloads (id, url, path, queue_id, position, category, status,
                                    total, done, error, added_at, completed_at, origin)
             VALUES (7, 'https://example.com/a.zip', ?1, 1, 4, 'archive', 'paused',
                     100, 40, NULL, 1, NULL, '{\"user_agent\":null,\"headers\":[]}')",
            [download(7).summary.path],
        )
        .unwrap();
    }

    fn assert_old_download_upgraded(snapshot: &Snapshot) {
        let [old] = snapshot.downloads.as_slice() else {
            panic!("expected one download, got {:?}", snapshot.downloads);
        };
        assert_eq!(old.summary.id, DownloadId(7));
        assert_eq!(old.summary.status, DownloadStatus::Paused);
        assert_eq!((old.summary.done, old.summary.total), (40, Some(100)));
        assert_eq!(old.summary.file_name, "a.zip");
        // Its path was chosen before paths waited for the server: it is final.
        assert_eq!(old.naming, NameChoice::settled());
        // Who chose its link was not kept, so it gets the rule that fails closed.
        assert_eq!(old.chosen_by, ChosenBy::Website);
    }

    /// Stored settings as a database at `version` holds them, with `ask` for the window setting.
    fn database_with_settings(dir: &Path, version: usize, ask: bool) {
        let conn = Connection::open(dir.join(DATABASE_FILE)).unwrap();
        for sql in &MIGRATIONS[..version] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", u32::try_from(version).unwrap())
            .unwrap();
        let mut settings = sample_settings();
        settings.extension.ask_before_download = ask;
        settings.notify_on_finish = NotifyOnFinish::Window;
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)",
            params![SETTINGS_KEY, to_json(&settings)],
        )
        .unwrap();
    }

    #[tokio::test]
    async fn the_window_before_each_download_is_switched_on_once() {
        let dir = tempfile::tempdir().unwrap();
        // Saved by a version from before D23, with the old default.
        database_with_settings(dir.path(), 4, false);
        let (store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        let settings = snapshot.settings.expect("the settings survive");
        assert!(settings.extension.ask_before_download, "switched on");
        assert_eq!(
            settings.notify_on_finish,
            NotifyOnFinish::Window,
            "nothing else changes"
        );
        assert!(
            settings.show_progress_windows,
            "a new setting takes its default"
        );

        // Turned off afterwards: that choice is kept from then on.
        let mut chosen = settings;
        chosen.extension.ask_before_download = false;
        store.save_settings(chosen);
        store.close(PATIENCE).await;
        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert!(!snapshot.settings.unwrap().extension.ask_before_download);
    }

    #[test]
    fn type_folders_stored_in_the_download_folder_follow_it_from_then_on() {
        let dir = tempfile::tempdir().unwrap();
        database_with_settings(dir.path(), MIGRATIONS.len() - 1, true);
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        for (at, folder) in [
            (1, "{Downloads}"),
            (2, "{Downloads}/.hidden"),
            (3, "C:/Docs"),
            (4, "{Downloads}//Programs"),
            (5, r"{Downloads}/Images\.hidden"),
        ] {
            conn.execute(
                "UPDATE settings SET value = json_set(value, ?1, ?2) WHERE key = 'app'",
                params![format!("$.categories[{at}].folder"), folder],
            )
            .unwrap();
        }
        drop(conn);
        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        let settings = snapshot.settings.expect("the settings survive");
        let folders: Vec<&str> = settings
            .categories
            .iter()
            .map(|rule| rule.folder.0.as_str())
            .collect();
        assert_eq!(
            folders,
            [
                "Video",
                "",
                "{Downloads}/.hidden",
                "C:/Docs",
                "Programs",
                r"{Downloads}/Images\.hidden"
            ]
        );
        let categories: Vec<_> = settings.categories.iter().map(|r| r.category).collect();
        let before: Vec<_> = sample_settings()
            .categories
            .iter()
            .map(|r| r.category)
            .collect();
        assert_eq!(categories, before, "the rules keep their order");
    }

    /// Writes `settings` as the stored settings of a database with every migration.
    fn database_with_stored_settings(dir: &Path, settings: &serde_json::Value) {
        database_with_settings(dir, MIGRATIONS.len(), true);
        let conn = Connection::open(dir.join(DATABASE_FILE)).unwrap();
        conn.execute(
            "UPDATE settings SET value = ?2 WHERE key = ?1",
            params![SETTINGS_KEY, settings.to_string()],
        )
        .unwrap();
    }

    fn stored_defaults() -> serde_json::Value {
        let mut settings = sample_settings();
        settings.notify_on_finish = NotifyOnFinish::Window;
        serde_json::to_value(settings).unwrap()
    }

    #[test]
    fn settings_saved_before_the_accent_existed_take_the_appearance_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let mut older = stored_defaults();
        let fields = older.as_object_mut().unwrap();
        fields.remove("theme");
        fields.remove("accent");
        database_with_stored_settings(dir.path(), &older);
        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        let settings = snapshot.settings.expect("the settings survive");
        assert_eq!(
            (settings.theme, settings.accent),
            (Theme::System, Accent::Cyan)
        );
        assert_eq!(
            settings.notify_on_finish,
            NotifyOnFinish::Window,
            "nothing else changes"
        );
    }

    #[test]
    fn an_appearance_a_newer_build_saved_reads_as_the_default_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let mut newer = stored_defaults();
        newer["theme"] = "sepia".into();
        newer["accent"] = "chartreuse".into();
        database_with_stored_settings(dir.path(), &newer);
        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        let settings = snapshot.settings.expect("the settings survive");
        assert_eq!(
            (settings.theme, settings.accent),
            (Theme::System, Accent::Cyan)
        );
        assert_eq!(
            settings.notify_on_finish,
            NotifyOnFinish::Window,
            "nothing else changes"
        );
    }

    #[tokio::test]
    async fn the_theme_and_accent_are_saved() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        let mut settings = sample_settings();
        settings.theme = Theme::Dark;
        settings.accent = Accent::System;
        store.save_settings(settings.clone());
        store.close(PATIENCE).await;
        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(snapshot.settings, Some(settings));
    }

    /// A database just before D52, with the notification switch stored as `notify`.
    fn database_before_finish_notices(dir: &Path, notify: bool) {
        let before = MIGRATIONS
            .iter()
            .position(|step| step.contains("notify_on_complete"))
            .unwrap();
        database_with_settings(dir, before, true);
        let conn = Connection::open(dir.join(DATABASE_FILE)).unwrap();
        let mut stored = stored_defaults();
        let fields = stored.as_object_mut().unwrap();
        fields.remove("notify_on_finish");
        fields.insert("notify_on_complete".into(), notify.into());
        conn.execute(
            "UPDATE settings SET value = ?2 WHERE key = ?1",
            params![SETTINGS_KEY, stored.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO queues (id, position, name, max_concurrent, is_default, paused,
                                 running_outside_schedule)
             VALUES (1, 0, 'Main', 3, 1, 0, 0)",
            [],
        )
        .unwrap();
    }

    #[test]
    fn the_notification_switch_becomes_how_finished_downloads_are_told() {
        for (notify, told) in [
            (true, NotifyOnFinish::Notification),
            (false, NotifyOnFinish::Nothing),
        ] {
            let dir = tempfile::tempdir().unwrap();
            database_before_finish_notices(dir.path(), notify);
            let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
            let settings = snapshot.settings.expect("the settings survive");
            assert_eq!(settings.notify_on_finish, told, "switch {notify}");
            assert_eq!(
                snapshot.queues[0].settings.notify,
                QueueNotify::EachDownload
            );
            let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
            let stored: String = conn
                .query_row(
                    "SELECT value FROM settings WHERE key = ?1",
                    [SETTINGS_KEY],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(!stored.contains("notify_on_complete"), "{stored}");
        }
    }

    #[tokio::test]
    async fn when_a_queue_tells_and_its_batch_are_saved() {
        let dir = tempfile::tempdir().unwrap();
        let (store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(snapshot.batches, Vec::new());
        let mut queue = sample_queue();
        queue.settings.notify = QueueNotify::WhenDone;
        store.save_queues(vec![queue.clone()]);
        let batches = vec![StoredBatch {
            queue: queue.id,
            outcomes: wirecatch_records::batch::Outcomes {
                completed: vec![DownloadId(3), DownloadId(1)],
                failed: vec![DownloadId(2)],
            },
        }];
        store.save_batches(batches.clone());
        store.close(PATIENCE).await;
        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(snapshot.queues, vec![queue]);
        assert_eq!(snapshot.batches, batches);
    }

    #[test]
    fn a_fresh_database_has_no_settings_for_the_migration_to_change() {
        let dir = tempfile::tempdir().unwrap();
        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert!(snapshot.settings.is_none());
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        assert_eq!(stored_bytes(&conn, SETTINGS_KEY).unwrap(), None);
        assert!(sample_settings().extension.ask_before_download);
    }

    #[test]
    fn configuring_the_database_enables_secure_delete() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "secure_delete", "OFF").unwrap();
        let off: i64 = conn
            .pragma_query_value(None, "secure_delete", |r| r.get(0))
            .unwrap();
        assert_eq!(off, 0);
        configure(&conn).unwrap();
        let on: i64 = conn
            .pragma_query_value(None, "secure_delete", |r| r.get(0))
            .unwrap();
        assert_eq!(on, 1);
    }

    #[test]
    fn migrations_run_once() {
        let dir = tempfile::tempdir().unwrap();
        for _ in 0..2 {
            let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
            close(&store);
        }
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        let version: u32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, schema_version());
    }

    #[tokio::test]
    async fn unreadable_rows_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        store.save_downloads(vec![download(1), download(2)]);
        store.flush();
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        let changed = conn
            .execute("UPDATE downloads SET status = 'exploded' WHERE id = 2", [])
            .unwrap();
        assert_eq!(changed, 1);
        // One store at a time has the list.
        store.close(PATIENCE).await;
        let (_, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(snapshot.downloads, vec![download(1)]);
    }

    /// One flipped bit in one stored value, which no page checksum or integrity check sees.
    #[tokio::test]
    async fn a_flipped_bit_in_a_link_costs_that_row_and_not_every_start() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        store.save_downloads(vec![download(1), download(2)]);
        store.close(PATIENCE).await;
        let db = dir.path().join(DATABASE_FILE);
        let mut bytes = std::fs::read(&db).unwrap();
        let url = download(1).summary.url;
        let at = bytes
            .windows(url.len())
            .position(|cell| cell == url.as_bytes())
            .expect("the link is on disk");
        bytes[at] ^= 0x80;
        std::fs::write(&db, &bytes).unwrap();
        let verdict: String = Connection::open(&db)
            .unwrap()
            .query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))
            .unwrap();
        assert_eq!(verdict, "ok", "SQLite sees nothing wrong with the file");

        let (store, first) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(first.downloads.len(), 1);
        assert_eq!(first.recoveries, vec![Recovery::UnreadableKept(1)]);
        store.close(PATIENCE).await;
        let (store, second) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(second.downloads.len(), 1);
        assert_eq!(second.recoveries, Vec::new(), "told once");
        store.close(PATIENCE).await;
    }

    /// Each form of a stored value that cannot be converted to what is asked of it.
    #[tokio::test]
    async fn a_value_that_cannot_be_converted_never_stops_a_start() {
        for damage in [
            "UPDATE downloads SET url = CAST(x'FF' AS TEXT) WHERE id = 1",
            "UPDATE downloads SET path = x'00' WHERE id = 1",
            "UPDATE downloads SET origin = x'00' WHERE id = 1",
            "UPDATE downloads SET done = 'x' WHERE id = 1",
            "UPDATE downloads SET added_at = 'x' WHERE id = 1",
            "UPDATE downloads SET chosen_by = x'00' WHERE id = 1",
            "UPDATE settings SET value = CAST(x'FF' AS TEXT) WHERE key = 'app'",
            "UPDATE queues SET settings = CAST(x'FF' AS TEXT)",
            "UPDATE queues SET paused = 'x'",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
            store.save_downloads(vec![download(1), download(2)]);
            store.save_settings(sample_settings());
            store.save_queues(vec![sample_queue()]);
            store.close(PATIENCE).await;
            Connection::open(dir.path().join(DATABASE_FILE))
                .unwrap()
                .execute_batch(damage)
                .unwrap();
            let (store, snapshot) = Store::open(dir.path(), ignore_failures())
                .unwrap_or_else(|e| panic!("{damage}: {e}"));
            assert!(
                snapshot
                    .downloads
                    .iter()
                    .any(|d| d.summary.id == DownloadId(2)),
                "{damage}"
            );
            store.close(PATIENCE).await;
        }
    }

    #[tokio::test]
    async fn a_schema_version_no_build_wrote_sets_the_list_aside() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        store.close(PATIENCE).await;
        Connection::open(dir.path().join(DATABASE_FILE))
            .unwrap()
            .execute_batch("PRAGMA user_version = -1")
            .unwrap();
        let (store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert!(matches!(
            snapshot.recoveries.as_slice(),
            [Recovery::Damaged { .. }]
        ));
        store.close(PATIENCE).await;
    }

    /// Last written over a month ago and found damaged today: a month counts from today.
    #[tokio::test]
    async fn a_list_set_aside_survives_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        std::fs::write(&db, vec![b'x'; 8192]).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&db)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - KEEP_COPIES_FOR - Duration::from_secs(60))
            .unwrap();
        let (store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        let Some(Recovery::Damaged { kept_at }) = snapshot.recoveries.first() else {
            panic!("not set aside: {:?}", snapshot.recoveries);
        };
        assert!(kept_at.exists(), "kept at the first start");
        store.close(PATIENCE).await;
        let (store, _) = Store::open(dir.path(), ignore_failures()).unwrap();
        store.close(PATIENCE).await;
        assert!(kept_at.exists(), "deleted at the very next start");
    }

    /// What the oldest stored settings still in `samples` read as, after every migration.
    #[tokio::test]
    async fn the_oldest_settings_survive_every_migration() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open(dir.path().join(DATABASE_FILE)).unwrap();
        for sql in &MIGRATIONS[..4] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 4).unwrap();
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)",
            params![
                SETTINGS_KEY,
                include_str!("../samples/settings/oldest.json")
            ],
        )
        .unwrap();
        drop(conn);
        let (store, snapshot) = Store::open(dir.path(), ignore_failures()).unwrap();
        let settings = snapshot.settings.expect("the settings survive");
        assert_eq!(settings.connections_per_download, 3, "as stored");
        assert!(settings.extension.ask_before_download, "switched on once");
        assert!(settings.show_progress_windows, "a new setting's default");
        assert!(settings.media.remember_choices, "a new setting's default");
        store.close(PATIENCE).await;
    }

    /// Opens the list in `dir` with `damage` done to it after everything was saved once.
    async fn opened_after(dir: &Path, damage: &str) -> (Store, Snapshot) {
        let (store, _) = Store::open(dir, ignore_failures()).unwrap();
        store.save_downloads(vec![download(1)]);
        store.save_settings(sample_settings());
        store.save_queues(vec![sample_queue()]);
        store.close(PATIENCE).await;
        Connection::open(dir.join(DATABASE_FILE))
            .unwrap()
            .execute_batch(damage)
            .unwrap();
        Store::open(dir, ignore_failures()).unwrap()
    }

    fn kept_bytes(dir: &Path, key: &str) -> Vec<u8> {
        Connection::open(dir.join(DATABASE_FILE))
            .unwrap()
            .query_row(
                "SELECT CAST(value AS BLOB) FROM settings WHERE key = ?1",
                [key],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[tokio::test]
    async fn settings_that_cannot_be_read_survive_being_saved_over_and_are_told_once() {
        let dir = tempfile::tempdir().unwrap();
        let (store, first) = opened_after(
            dir.path(),
            "UPDATE settings SET value = '{\"from\":\"a newer build\"}' WHERE key = 'app'",
        )
        .await;
        assert_eq!(first.settings, None);
        assert_eq!(
            first.recoveries,
            vec![Recovery::ValueKept(KeptValue::Settings)]
        );
        store.save_settings(sample_settings());
        store.close(PATIENCE).await;
        assert_eq!(
            kept_bytes(dir.path(), "kept:app"),
            b"{\"from\":\"a newer build\"}"
        );

        let (store, second) = Store::open(dir.path(), ignore_failures()).unwrap();
        assert_eq!(second.settings, Some(sample_settings()));
        assert_eq!(second.recoveries, Vec::new());
        store.close(PATIENCE).await;
    }

    #[tokio::test]
    async fn settings_with_invalid_utf8_are_kept_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let (store, first) = opened_after(
            dir.path(),
            "UPDATE settings SET value = CAST(x'FF00' AS TEXT) WHERE key = 'app'",
        )
        .await;
        assert_eq!(first.settings, None);
        store.close(PATIENCE).await;
        assert_eq!(kept_bytes(dir.path(), "kept:app"), [0xFF, 0x00]);
    }

    #[tokio::test]
    async fn a_queue_that_cannot_be_read_is_kept_when_the_queues_are_saved() {
        let dir = tempfile::tempdir().unwrap();
        let id = sample_queue().id.0;
        let (store, first) =
            opened_after(dir.path(), "UPDATE queues SET settings = '{\"new\":1}'").await;
        assert_eq!(first.queues, Vec::new());
        assert_eq!(
            first.recoveries,
            vec![Recovery::ValueKept(KeptValue::Queue)]
        );
        store.save_queues(Vec::new());
        store.close(PATIENCE).await;
        assert_eq!(
            kept_bytes(dir.path(), &format!("kept:queue:{id}")),
            b"{\"new\":1}"
        );
    }

    #[tokio::test]
    async fn one_proxy_server_that_cannot_be_read_keeps_them_all() {
        let dir = tempfile::tempdir().unwrap();
        let stored = "[{\"from\":\"a newer build\"}]";
        let (store, first) = opened_after(
            dir.path(),
            &format!("INSERT OR REPLACE INTO settings (key, value) VALUES ('{PROXY_SERVERS_KEY}', '{stored}')"),
        )
        .await;
        assert_eq!(first.proxy_servers, Vec::new());
        assert_eq!(
            first.recoveries,
            vec![Recovery::ValueKept(KeptValue::ProxyServers)]
        );
        store.close(PATIENCE).await;
        assert_eq!(
            kept_bytes(dir.path(), &format!("kept:{PROXY_SERVERS_KEY}")),
            stored.as_bytes()
        );
    }

    #[tokio::test]
    async fn unreadable_passwords_and_batches_are_kept_and_told() {
        let dir = tempfile::tempdir().unwrap();
        let (store, first) = opened_after(
            dir.path(),
            &format!(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('{PROXY_LOGINS_KEY}', 'x'), ('{BATCHES_KEY}', 'x')"
            ),
        )
        .await;
        assert_eq!(
            first.recoveries,
            vec![
                Recovery::ValueKept(KeptValue::QueueBatches),
                Recovery::ValueKept(KeptValue::ProxyPasswords),
            ]
        );
        store.close(PATIENCE).await;
    }

    /// Reusing a hidden row's id would replace the row when the new download is saved.
    #[tokio::test]
    async fn unreadable_id_counters_never_reuse_an_id_still_in_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let queue = sample_queue().id.0;
        let (store, first) = opened_after(
            dir.path(),
            &format!(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('{LAST_IDS_KEY}', 'x');
                 UPDATE downloads SET status = 'from_a_newer_build', id = 9 WHERE id = 1;"
            ),
        )
        .await;
        assert_eq!(first.downloads, Vec::new());
        assert_eq!(first.last_ids.download, 9);
        assert_eq!(first.last_ids.queue, queue);
        store.close(PATIENCE).await;
    }

    #[tokio::test]
    async fn a_rule_with_a_bad_folder_is_kept_with_the_settings() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = serde_json::to_value(sample_settings()).unwrap();
        settings["categories"] =
            serde_json::json!([{ "category": "video", "extensions": [], "folder": 5 }]);
        let (store, first) = opened_after(
            dir.path(),
            &format!("UPDATE settings SET value = '{settings}' WHERE key = 'app'"),
        )
        .await;
        assert_eq!(first.settings, None);
        assert_eq!(
            first.recoveries,
            vec![Recovery::ValueKept(KeptValue::Settings)]
        );
        store.close(PATIENCE).await;
        assert_eq!(
            kept_bytes(dir.path(), "kept:app"),
            settings.to_string().as_bytes()
        );
    }

    #[tokio::test]
    async fn several_unreadable_queues_are_told_once() {
        let dir = tempfile::tempdir().unwrap();
        let (store, first) = opened_after(
            dir.path(),
            "UPDATE queues SET settings = '{\"new\":1}';
             INSERT INTO queues (id, position, is_default, paused, running_outside_schedule, settings)
             VALUES (77, 9, 0, 0, 0, '{\"new\":2}');",
        )
        .await;
        assert_eq!(
            first.recoveries,
            vec![Recovery::ValueKept(KeptValue::Queue)]
        );
        store.close(PATIENCE).await;
        assert_eq!(kept_bytes(dir.path(), "kept:queue:77"), b"{\"new\":2}");
    }

    #[tokio::test]
    async fn a_category_this_build_does_not_know_costs_only_its_rule() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = serde_json::to_value(sample_settings()).unwrap();
        let rule = |category: &str| serde_json::json!({ "category": category, "extensions": [], "folder": "x" });
        settings["categories"] = serde_json::json!([rule("video"), rule("from_a_newer_build")]);
        let (store, first) = opened_after(
            dir.path(),
            &format!("UPDATE settings SET value = '{settings}' WHERE key = 'app'"),
        )
        .await;
        let read = first.settings.expect("the rest of the settings still read");
        assert_eq!(read.categories.len(), 1);
        assert_eq!(first.recoveries, Vec::new());
        store.close(PATIENCE).await;
    }
}
