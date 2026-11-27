# lead-5 [P3] wirecatch-test-support duplicates storage::is_hidden and external crate tests call it instead of naming::is_hidden

- Where: `crates/test-support/src/lib.rs`, `is_hidden`; `crates/core/src/manager/relocate.rs`, `tests::a_partial_files_copy_is_hidden_and_a_finished_ones_is_not`; `crates/core/src/manager/media_run/tests.rs`, `a_work_folder_is_hidden`; `crates/streams/src/workdir.rs`, `tests::the_folder_is_hidden_also_when_an_older_build_left_it_on_show`
- Scope: outside (`wirecatch-test-support` / step 04)
- Category: duplicate
- Failure: `wirecatch-test-support` defines its own `is_hidden` helper duplicating `wirecatch_engine::naming::is_hidden`, and tests in `crates/engine`, `crates/core`, and `crates/streams` assert `wirecatch_test_support::is_hidden` rather than `wirecatch_engine::naming::is_hidden`.
- Evidence: Reported under `Also here` in `docs/audit/runs/2026-11-rust/01/verdicts/tests-7.md`.
- Confidence: likely
- Fix direction: Evaluate in step 04 (`test-support`) whether `wirecatch_test_support::is_hidden` should be kept as an independent test oracle or consolidated, while `wirecatch-engine`'s own `storage::tests` directly tests `storage::is_hidden`.
- Gate check idea: none
