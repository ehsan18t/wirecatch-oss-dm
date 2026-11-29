# size-1 [P2] look_at_name reads and can fail on .wcstate even when the target file already exists

- Where: `crates/engine/src/target.rs`, `look_at_name` and `look_past_lost_state`
- Scope: chunk
- Category: wrong implementation
- Failure: When `candidate.file` already exists on disk during `Destination::InFolder`, `look_at_name` still reads and parses `candidate.state` via `saved_state` before checking `finished`; if an unreadable `.wcstate` (such as a directory or locked file) sits beside an already-finished file, the download fails with `Error::Io` (`IoAction::ReadResume`) instead of treating the name as `Look::Occupied` and advancing to `name (1)`, and readable `.wcstate` files beside existing targets are read and parsed only to be discarded. What goes: checking `candidate.file.exists()` at the top of `look_at_name` removes `let finished = ...`, the `finished: bool` parameter and `if finished` check in `look_past_lost_state`, and `finished ||` in `look_at_name` (about 5 lines).
- Evidence: In `crates/engine/src/target.rs`, `look_at_name` computes `let finished = candidate.file.exists();`, calls `saved_state(&candidate.state)?` unconditionally, passes `finished` to `look_past_lost_state(candidate, finished)` which returns `Look::Occupied` when `finished` is true, and otherwise checks `if finished || !same_download(&saved.url, url) { return Ok(Look::Occupied); }`. Both `Some` and `None` branches return `Ok(Look::Occupied)` whenever `finished` is true, while any `LoadError::Read` from `saved_state` aborts `plan_in_folder`.
- Confidence: certain
- Fix direction: Return `Ok(Look::Occupied)` at the top of `look_at_name` when `candidate.file.exists()`, and remove the `finished` parameter and guard from `look_past_lost_state`.
- Gate check idea: none
