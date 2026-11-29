# lead-6 [P3] storage::place Finish::FreeName has no test for non-AlreadyExists rename errors

- Where: `crates/engine/src/storage.rs`, `place`, and `storage::tests::a_failed_finish_names_its_step_and_file`
- Scope: chunk
- Category: fake test
- Failure: In `storage::place`, mutating the `Finish::FreeName` match guard `Err(e) if e.kind() == io::ErrorKind::AlreadyExists` to `true` causes non-`AlreadyExists` rename failures (such as a missing destination folder or permission error) to call `naming::move_to_free_name` and fail there instead of returning `Error::Io` directly from `place`, while every test in `wirecatch-engine` still passes.
- Evidence: Reported under `Also here` in `docs/audit/runs/2026-11-rust/01/verdicts/deep1-4.md` from `docs/audit/runs/2026-11-rust/01/facts-mutants-storage.md`.
- Confidence: likely
- Fix direction: Extend `storage::tests::a_failed_finish_names_its_step_and_file` (or add a test case) calling `finalize` with `Finish::FreeName` to a missing destination folder and verifying it returns `Error::Io` (`IoAction::Finish`) without calling `move_to_free_name`.
- Gate check idea: none
