# tests-5 [P3] Checkpoints::drop has no test, allowing a leaked checkpoint task after completion to pass every test

- Where: `crates/engine/src/checkpoint.rs`, `impl Drop for Checkpoints`
- Scope: chunk
- Category: fake test
- Failure: Replacing `<impl Drop for Checkpoints>::drop` with a no-op `()` leaves the spawned `Checkpoints` task alive and ticking every `checkpoint_interval` for the lifetime of the Tokio runtime after a completed download (whose `CancellationToken` is never cancelled), leaking a background task and holding `Arc<ResumeSaver>` and `Arc<Shared>`, yet every test in `wirecatch-engine` still passes.
- Evidence: `facts.md` (`cargo-mutants` on `crates/engine/src/checkpoint.rs`) reports `<impl Drop for Checkpoints>::drop -> ()` as a missed mutant across the entire `wirecatch-engine` test suite. Reading `crates/engine/src/checkpoint.rs` (`checkpoint::tests`) confirms no test spawns `Checkpoints::spawn`, drops it without cancelling the `CancellationToken`, and verifies the task aborts or stops polling.
- Confidence: certain
- Fix direction: Add a unit test in `crates/engine/src/checkpoint.rs` that spawns `Checkpoints::spawn`, drops the `Checkpoints` guard without cancelling `cancel`, and verifies that no further checkpoint saves run (or that the underlying task finishes via `is_finished` / a probe).
- Gate check idea: none
