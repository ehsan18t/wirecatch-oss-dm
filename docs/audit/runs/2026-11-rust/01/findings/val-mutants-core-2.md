# val-mutants-core-2 [P3] Progress::file_name value and unset Progress::total are never asserted in wirecatch-engine tests

- Where: `crates/engine/src/progress.rs`, `Progress::file_name`, `Progress::total`, and `Progress::start`
- Scope: chunk
- Category: fake test
- Failure: Passing an empty or wrong `file_name` into `Progress::start` (or returning the wrong `String` from `Progress::file_name` whenever `target` is `Some`), or returning `Some(u64::MAX)` from `Progress::total` before `Progress::start` is called, passes every unit and integration test in `wirecatch-engine`.
- Evidence: Searching `crates/engine/src/` and `crates/engine/tests/` for `.file_name(` and `.total(` shows `crates/engine/tests/download.rs` only polls `while progress.file_name().is_none()` in `pause_once_answered` and asserts `progress.file_name() == None` on a 404 failure in `progress_path_stays_unset_when_the_first_request_fails`, never asserting the actual filename string once set; and `crates/engine/tests/ftp.rs` (`the_size_from_the_transfer_reply_is_used_without_size_support`) only asserts `progress.total()` after completion, never `None` before `Progress::start`.
- Confidence: certain
- Fix direction: Assert `progress.file_name()` equals the chosen filename (and `progress.total()` is `None` before `Progress::start` and `Some(...)` afterwards) in `crates/engine/src/progress.rs` unit tests or `crates/engine/tests/download.rs`.
- Gate check idea: none
