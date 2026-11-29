# tests-4 [P3] Destination::InFolder recovery for missing or damaged resume files (look_past_lost_state) has no test

- Where: `crates/engine/src/target.rs`, `look_past_lost_state` and `tests::a_damaged_resume_file_is_logged_and_starts_over`
- Scope: chunk
- Category: fake test
- Failure: The `InFolder` recovery path in `look_past_lost_state` (handling a candidate whose `.wcstate` file is missing, unreadable, wrong-version, or corrupt JSON, whether `.wcpart` exists on disk or not) has zero test coverage across the entire `wirecatch-engine` unit and integration suite. Any bug in `look_past_lost_state` (such as misclassifying a damaged `.wcstate` with no `.wcpart`, failing to lock or reclaim an orphaned `.wcpart`, or clobbering an active download on a lockless filesystem) passes every test.
- Evidence: `tests::a_damaged_resume_file_is_logged_and_starts_over` in `crates/engine/src/target.rs` only calls the private helper `saved_state(&state)` directly and never invokes `Destination::prepare` or `look_past_lost_state`. Searching `crates/` for `look_past_lost_state` and `"a part file without a usable resume file"` finds no test references, and `cargo llvm-cov -p wirecatch-engine` across `--lib` plus `--test download --test expired_target --test short_retry --test request_limit --test ftp` reports zero hits on the body of `look_past_lost_state` (every branch: missing `.wcpart` with damaged `.wcstate`, unheld `.wcpart` with missing/damaged `.wcstate`, and `symlink_metadata` error).
- Confidence: certain
- Fix direction: Add unit tests in `crates/engine/src/target.rs` driving `Destination::InFolder::prepare` through every `look_past_lost_state` case (orphaned `.wcpart` without `.wcstate`, damaged `.wcstate` with `.wcpart` present or absent, held `.wcpart` without `.wcstate`, and finished target present alongside damaged `.wcstate`).
- Gate check idea: none
