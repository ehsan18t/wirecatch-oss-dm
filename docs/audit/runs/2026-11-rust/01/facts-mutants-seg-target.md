# Mutants scan: segment.rs and target.rs

Note: tool outputs below are leads only, not findings. All checks ran on Windows (`x86_64-pc-windows-msvc`).

## Summary counts

| File                           | Filter               | Total | Caught | Missed | Unviable | Timeout |
| ------------------------------ | -------------------- | ----- | ------ | ------ | -------- | ------- |
| `crates/engine/src/segment.rs` | `-- --lib segment::` | 85    | 64     | 6      | 13       | 2       |
| `crates/engine/src/target.rs`  | `-- --lib`           | 70    | 26     | 24     | 11       | 9       |

## [crates/engine/src/segment.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/segment.rs)

Command: `cargo mutants -p wirecatch-engine --file crates/engine/src/segment.rs --timeout 20 --jobs 2 --output "$env:TEMP\mutants-segment-full" -- --lib segment::`. All 85 mutants executed and recorded in `outcomes.json` (after recording all 85, a worker copy step failed with OS error 112 on `C:` temp disk).

### Missed (6)

- `SegmentTable::from_remaining` (`r.start < r.end`, `<` to `<=`): already filed as `01-13` (`tests-6`, merged from `01-17`).
- `SegmentTable::acquire` (`s.unclaimed() > 0`, `>` to `>=`): already filed as `01-13` (`tests-6`, merged from `01-17`).
- `SegmentTable::acquire` (`remaining < 2 * self.min_split`, `<` to `<=`): genuinely untested across `wirecatch-engine` (filed as `deep2-2`).
- `SegmentTable::acquire` (`remaining < 2 * self.min_split`, `*` to `+`): genuinely untested across `wirecatch-engine` (filed as `deep2-2`).
- `SegmentTable::start_over` (replace body with `()`): exercised by `worker::run_assignment` and integration tests (`crates/engine/tests/short_retry.rs`), which `-- --lib segment::` does not run.
- `request_end` (`limit > 0`, `>` to `>=`): missed because `proptests::request_end_respects_the_limit` samples `0..=u64::MAX / 4` uniformly without hitting `0`; boundary sampling gap already filed as `01-13` (`tests-2`).

### Timeouts (2)

- `SegmentTable::claim` (`-> (0, false)`): `proptests::limited_requests_cover_a_shrinking_segment` and `Model::drain` spin indefinitely when `claim` makes zero progress.
- `SegmentTable::claim` (`seg.claimed >= seg.end`, `>=` to `<`): `proptests` loop indefinitely when `done` stays `false` at `claimed == end`.

## [crates/engine/src/target.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/target.rs)

Command: `cargo mutants -p wirecatch-engine --file crates/engine/src/target.rs --timeout 25 --jobs 1 --output "$env:TEMP\mutants-target" -- --lib` (after an initial baseline run hit an ephemeral port collision in `socks::tests::a_destination_the_proxy_cannot_reach_says_why`, the clean re-run tested all 70 mutants: 26 caught, 24 missed, 11 unviable, 9 timeouts).

### Missed (24)

- `Target::name` (`-> String::new()`, `-> "xyzzy".into()`, 2 mutants): `Target::name` feeds `Progress::file_name()`, whose value is never asserted in `wirecatch-engine` (already filed as `val-mutants-core-2`).
- `Destination::prepare` (`!p.as_os_str().is_empty()`, delete `!`): caught by integration test `crates/engine/tests/download.rs::exact_path_continues_after_the_link_changes` (nested `exact_path` folder), not run under `-- --lib`.
- `Destination::prepare` (`delete match arm ExistingFile::Refuse`): caught by integration tests in `crates/engine/tests/download.rs` (`an_exact_path_that_refuses_to_replace_keeps_the_data_for_later`, `a_complete_part_file_of_unknown_size_is_finished_at_its_length`).
- `Destination::prepare` (`if !target.lock.is_held()`, delete `!`): untested because `Destination::Exact` ignores held locks and `Destination::InFolder` missing-`.wcpart` recovery (`look_past_lost_state`) has zero tests (related to `01-1` and `01-15`, and noted in `facts-mutants-storage.md` for `PartLock::is_held`).
- `plan_exact` (`continues(&saved, url, &target, file)?` match guard `-> false`): caught by integration tests in `crates/engine/tests/download.rs` (`exact_path_continues_after_the_link_changes`) and `crates/engine/tests/ftp.rs`.
- `complete_part` (`-> Ok(None)`, `||` to `&&` x2, delete `!` x2, `!=` to `==`, delete match arm `ExistingFile::Refuse`, 7 mutants): caught by integration tests in `crates/engine/tests/download.rs` (`another_links_complete_part_file_is_not_finished_as_this_download`, `vouched_complete_data_finishes_without_the_server`, `vouching_for_another_links_data_downloads_as_usual`, `a_complete_part_file_of_a_changed_file_is_fetched_again`, `a_complete_part_file_is_finished_when_the_server_answers_the_same`, `a_complete_part_file_is_finished_when_the_server_refuses`, `a_refused_link_does_not_finish_over_a_file_that_is_kept`, `a_complete_part_file_of_unknown_size_is_finished_at_its_length`, `a_part_file_shorter_than_its_saved_size_is_fetched_again`).
- `look_past_lost_state` (`e.kind() == io::ErrorKind::NotFound` guard `-> true`; `lock.is_held()` guard `-> true`, `-> false`; 3 mutants): already filed as `01-15` (`tests-4`, zero test coverage for `look_past_lost_state`).
- `continues` (`same_download(&saved.url, url) && saved.holds_all_of(...)`, `&&` to `||`): caught by `crates/engine/tests/download.rs::a_complete_part_file_of_a_changed_file_is_fetched_again`.
- `part_len` (`e.kind() == io::ErrorKind::NotFound` guard `-> true`, `-> false`, `==` to `!=`, 3 mutants): genuinely untested across all `wirecatch-engine` `--lib` and `--tests` (`facts.md` confirms zero coverage on both arms; filed as `deep2-3`).
- `discard` (`e.kind() == io::ErrorKind::NotFound` guard `-> true`, `-> false`, `==` to `!=`, 3 mutants): `discard` returns `()` and only logs a `warn!` on non-`NotFound` removal errors (`facts.md` notes both arms are uncovered).
- `same_download` (`saved == url || Url::parse(saved)...`, `||` to `&&`): caught by `crates/engine/tests/ftp.rs::an_old_resume_file_with_a_password_is_continued_and_cleaned`.

### Timeouts (9)

- `suggested_name` (`-> String::new()`): `sanitize("")` becomes `"download"` (timed out past 25s under `-- --lib` test suite run).
- `plan_in_folder` (`free_in_a_row == FREE_NAMES_TO_LOOK_PAST -> false`, `+= -> -=`, `+= -> *=`, 3 mutants): loops infinitely advancing `naming::candidates` when the consecutive free-name bound never triggers.
- `look_past_lost_state` (`e.kind() == io::ErrorKind::NotFound -> false`, `== -> !=`, `delete !` on `!part_exists`, 3 mutants): causes `look_past_lost_state` to return `Look::Occupied`, resetting `free_in_a_row` to `0` so `plan_in_folder` loops infinitely.
- `saved_state` (`e.kind() == io::ErrorKind::NotFound -> false`, `== -> !=`, 2 mutants): fails `Destination::prepare` with `IoAction::ReadResume` when `.wcstate` is absent, causing `checkpoint::tests::a_pause_whose_last_flush_fails_reports_the_failure` to spin on `while progress.done() == 0` under `PATIENCE`.
