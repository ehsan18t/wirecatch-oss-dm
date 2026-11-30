# lead-6 [P3] Blocking frame::read and frame::write have no non-test callers

- Where: `crates/protocol/src/frame.rs`, `read`, `write`
- Scope: chunk
- Category: dead code
- Failure: `frame::read` and `frame::write` are public blocking whole-frame helpers with no callers outside `crates/protocol/src/frame.rs` tests (`bridge`, `server`, `shell`, and `e2e` use async helpers or `read_header` plus `encode` and `decode`).
- Evidence: noted by `verifier-3` while verifying `size-6`.
- Confidence: likely
- Fix direction: restrict `frame::read` and `frame::write` to `#[cfg(test)]` (or remove them if `read_body` becomes test-only too) unless an external crate needs them.
- Gate check idea: none
