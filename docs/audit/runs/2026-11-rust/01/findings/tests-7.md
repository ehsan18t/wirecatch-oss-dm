# tests-7 [P3] Public storage::is_hidden (naming::is_hidden) is never called or tested in wirecatch-engine because tests call test-support's copy instead

- Where: `crates/engine/src/storage.rs`, `is_hidden` and `storage::tests`, `target::tests`, `state::tests`
- Scope: chunk
- Category: fake test
- Failure: Breaking `wirecatch_engine::storage::is_hidden` (re-exported publicly as `wirecatch_engine::naming::is_hidden` and used by `wirecatch-core`), such as always returning `false` or inverting the attribute check, causes zero failures in the `wirecatch-engine` test suite because every hidden-file test in `wirecatch-engine` asserts `wirecatch_test_support::is_hidden` instead of the engine's own function.
- Evidence: `facts.md` (`cargo llvm-cov -p wirecatch-engine --tests --show-missing-lines`) reports `storage::is_hidden` as completely uncovered (0 hits across all unit and integration tests). Searching `crates/` for `is_hidden(` confirms `storage::tests`, `target::tests`, and `state::tests` all call `wirecatch_test_support::is_hidden` (`crates/test-support/src/lib.rs`) while `wirecatch_engine::storage::is_hidden` has zero callers inside `wirecatch-engine`.
- Confidence: certain
- Fix direction: Have `storage::tests`, `target::tests`, and `state::tests` test `crate::storage::is_hidden` (or have `wirecatch_test_support::is_hidden` delegate / share one implementation if dependency direction permits, and cover `storage::is_hidden` directly in `storage::tests`).
- Gate check idea: none
