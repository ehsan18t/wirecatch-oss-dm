# deep2-3 [P3] target::part_len NotFound and error arms have zero test coverage

- Where: `crates/engine/src/target.rs`, `part_len`
- Scope: chunk
- Category: fake test
- Failure: Replacing the `Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None)` guard in `target::part_len` with `true` turns non-`NotFound` `.wcpart` metadata failures (such as `PermissionDenied` or a broken path) into `Ok(None)` instead of returning `Error::Io` with `IoAction::OpenFile` as D154.1 requires, and replacing it with `false` (or `!=`) fails orphaned-`.wcstate` starts when `.wcpart` is absent with `IoAction::OpenFile`; both mutations pass every test in `wirecatch-engine`.
- Evidence: Running `cargo mutants -p wirecatch-engine --file crates/engine/src/target.rs -- --lib` reports `replace match guard e.kind() == io::ErrorKind::NotFound with true`, `with false`, and `replace == with !=` in `part_len` as missed mutants, and `docs/audit/runs/2026-11-rust/01/facts.md` (`cargo llvm-cov` across all `--tests`) reports zero hits on both the `NotFound` arm and the error arm of `part_len`.
- Confidence: certain
- Fix direction: Add `Destination::prepare` tests in `crates/engine/src/target.rs` (alongside `tests-4` / `01-15`) covering a missing `.wcpart` beside a `.wcstate` (`NotFound` path) and an unreadable `.wcpart` metadata failure returning `Error::Io` with `IoAction::OpenFile`.
- Gate check idea: none
