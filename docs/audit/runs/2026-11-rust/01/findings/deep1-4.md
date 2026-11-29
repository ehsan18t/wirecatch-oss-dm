# deep1-4 [P3] storage::place Finish::Refuse has no test for non-AlreadyExists rename errors

- Where: `crates/engine/src/storage.rs`, `place` and `tests::a_failed_finish_names_its_step_and_file`
- Scope: chunk
- Category: fake test
- Failure: In `storage::place`, mutating the `Finish::Refuse` match guard `Err(e) if e.kind() == io::ErrorKind::AlreadyExists` to `true` causes every rename failure under `ExistingFile::Refuse` (such as a missing destination folder or permission denied) to return `Error::TargetTaken` instead of `Error::Io` with `IoAction::Finish`, while every test in `wirecatch-engine` still passes.
- Evidence: `cargo-mutants` on `crates/engine/src/storage.rs` reports `replace match guard e.kind() == io::ErrorKind::AlreadyExists with true in place` (on the `Finish::Refuse` arm) as a missed mutant. `storage::tests::a_failed_finish_names_its_step_and_file` tests a missing destination folder (`elsewhere`) only with `Finish::Replace`, and `crates/engine/tests/download.rs` only tests `ExistingFile::Refuse` when the target file already exists (`AlreadyExists` -> `Error::TargetTaken`).
- Confidence: certain
- Fix direction: Extend `storage::tests::a_failed_finish_names_its_step_and_file` to call `finalize(&part, &elsewhere, &Finish::Refuse, 10, &live.flag())` and assert `Error::Io { action: IoAction::Finish, path, .. }`.
- Gate check idea: none
