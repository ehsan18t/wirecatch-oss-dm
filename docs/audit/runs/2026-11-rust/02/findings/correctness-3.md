# correctness-3 [P2] SavedOutputDefaults::format omits known_or_default, causing an unrecognized future OutputFormat to discard all saved AppSettings

- Where: `crates/protocol/src/app.rs`, `SavedOutputDefaults::format` and `impl Deserialize for OutputDefaults`
- Scope: chunk
- Category: bug
- Failure: Loading `AppSettings` (from SQLite via `crates/store/src/lib.rs::load` or from `SettingsFile`) where `media.video.format` or `media.audio.format` names an `OutputFormat` added by a newer build (for example `"aac"` or `"ogg"`) fails deserialization of the entire `AppSettings` instead of falling back to `OutputFormat::Original`, causing `Store::load` to drop `Snapshot::settings` to `None` and reset all user settings to defaults.
- Evidence: Every other persisted enum setting in `AppSettings`, `MediaDefaults`, `SavedOutputDefaults`, and `QueueSettings` (`theme`, `accent`, `clock`, `notify_on_finish`, `finish_notice_time`, `notify_on_start`, `start_notice_time`, `when_file_exists`, `quality`, `fallback`, `subtitles`, `unembedded_subtitles`, `notify`) uses `#[serde(default, with = "known_or_default")]` specifically to preserve the rest of `AppSettings` when a newer build saved an unknown variant (documented on `known_or_default`). Inside `SavedOutputDefaults`, `subtitles` and `unembedded_subtitles` both use `#[serde(default, with = "known_or_default")]`, while `SavedOutputDefaults::format` uses only `#[serde(default)]`.
- Confidence: certain
- Fix direction: Annotate `SavedOutputDefaults::format` with `#[serde(default, with = "known_or_default")]` (or a string-only unknown-to-default helper) so an unrecognized future format name falls back to `OutputFormat::Original` without failing `AppSettings` deserialization.
- Gate check idea: Add a test or gate check verifying every enum field on persisted `AppSettings` and `OutputDefaults` tolerates an unknown future variant string without failing `AppSettings` deserialization.
