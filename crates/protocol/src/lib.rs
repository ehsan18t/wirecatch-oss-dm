//! Types shared by every Wirecatch component.
//!
//! These Rust types are the single source of truth. `pnpm protocol:generate` generates the TypeScript definitions the browser extension reads from them with `ts-rs` into `packages/protocol/src/generated`, together with the limits and defaults it needs as values (see `exported.rs`); a plain `cargo test` writes them into `target/ts-rs` instead. Types only the Rust crates use have no TypeScript (D295).
//!
//! - [`wire`]: messages exchanged between the extension, the bridge and the app.
//! - [`extension`]: what the extension sends and the settings it can change.
//! - [`app`]: downloads, queues and settings as the desktop app and core share them.
//! - [`rules`]: what an auto queue takes of the new downloads.
//! - [`media_start`]: where a video's quality window starts, and whether it opens at all.
//! - [`page_read`]: requests of yt-dlp's the browser makes for the app (D282).
//! - [`desktop`]: what the desktop app keeps for itself: files that open without asking, what the main window brings up, and what the download complete window lists.
//! - [`frame`]: length-prefixed JSON framing used on every local connection.
//! - [`launch`]: the flag and variables a program starts the bridge or the app with.
//! - [`hosts`]: whether a host is covered by a site.
//! - [`version`]: the protocol versions each end speaks, and the one a connection agrees on.
//! - [`secret`]: values that grant access, which cross the wire but never print.
//! - [`secrets`]: what a secret is, for the log's redaction and the extension's.

mod exported;

pub mod app;
pub mod desktop;
pub mod extension;
pub mod frame;
pub mod hosts;
pub mod languages;
pub mod launch;
pub mod media_start;
pub mod page_read;
pub mod proxy;
pub mod rules;
pub mod secret;
pub mod secrets;
pub mod shell;
pub mod version;
pub mod wire;

pub use secret::{Link, Secret};
pub use version::{MIN_PROTOCOL_VERSION, PROTOCOL_VERSION};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The default queue, which always exists and cannot be deleted: downloads go to it when
/// nothing names another queue.
pub const DEFAULT_QUEUE_ID: QueueId = QueueId(1);

/// Identifies one download for its whole life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DownloadId(#[ts(type = "number & { readonly __brand: \"DownloadId\" }")] pub i64);

/// Identifies one queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct QueueId(#[ts(type = "number & { readonly __brand: \"QueueId\" }")] pub i64);

/// Identifies one proxy server (D73).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProxyServerId(pub i64);

/// Identifies one question the app asks the person about a browser download: a file to
/// confirm ([`app::PendingCapture`]), media being read ([`app::MediaReading`]), a quality to pick
/// ([`app::MediaChoice`]) or a page waiting for the media add-on ([`app::AddonRequestItem`]).
/// They share one id space, and a question keeps its id from one step to the next. Never a
/// download id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct QuestionId(pub u64);

/// A moment, as milliseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct UnixMillis(pub i64);

impl UnixMillis {
    /// `by` later, or the last moment there is.
    #[must_use]
    pub fn saturating_add(self, by: std::time::Duration) -> Self {
        Self(
            self.0
                .saturating_add(i64::try_from(by.as_millis()).unwrap_or(i64::MAX)),
        )
    }

    /// How long after `earlier` this is; zero when it is not later.
    #[must_use]
    pub fn since(self, earlier: Self) -> std::time::Duration {
        std::time::Duration::from_millis(
            u64::try_from(self.0.saturating_sub(earlier.0)).unwrap_or(0),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::UnixMillis;

    #[test]
    fn moments_add_and_subtract_without_overflowing() {
        let start = UnixMillis(1_000);
        assert_eq!(
            start.saturating_add(Duration::from_millis(500)),
            UnixMillis(1_500)
        );
        assert_eq!(start.saturating_add(Duration::MAX), UnixMillis(i64::MAX));
        assert_eq!(UnixMillis(1_500).since(start), Duration::from_millis(500));
        assert_eq!(start.since(UnixMillis(1_500)), Duration::ZERO, "not later");
        assert_eq!(
            UnixMillis(i64::MAX).since(UnixMillis(i64::MIN)),
            Duration::from_millis(u64::try_from(i64::MAX).unwrap())
        );
    }
}
