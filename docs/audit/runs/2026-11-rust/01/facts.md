# Facts: wirecatch-engine E2 (disk and resume)

Note: tool outputs below are leads only, not findings. All checks ran on Windows (`x86_64-pc-windows-msvc`); Linux-only code under `cfg(target_os = "linux")` and `cfg(all(unix, ...))` in [crates/engine/src/storage.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/storage.rs) did not compile or execute here.

## Coverage gaps

Command run: `cargo llvm-cov -p wirecatch-engine --tests --show-missing-lines` (total across `wirecatch-engine`: 8,041 lines with 513 missed at 93.62%, 9,727 regions with 784 missed at 91.94%, 1,038 functions with 53 missed at 94.89%; branch coverage is not emitted on stable Rust).

- [crates/engine/src/checkpoint.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/checkpoint.rs) (97.15% lines, 281 lines / 8 missed; 95.19% regions, 312 / 15 missed; 96.97% functions, 33 / 1 missed): uncovered production branch is the `warn!` log arm inside `Checkpoints::spawn` when `ResumeSaver::save` returns `Err` (remaining missed lines are inside `checkpoint::tests`).
- [crates/engine/src/progress.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/progress.rs) (99.00% lines, 100 lines / 1 missed; 99.04% regions, 104 / 1 missed; 100.00% functions, 20 / 0 missed): uncovered line is the `done = now;` retry path inside `Progress::take_back` when `compare_exchange_weak` contends.
- [crates/engine/src/segment.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/segment.rs) (99.62% lines, 266 lines / 1 missed; 99.71% regions, 341 / 1 missed; 100.00% functions, 42 / 0 missed): uncovered line is the `None` exit of `.max_by_key(...)?` in `SegmentTable::acquire` when `segments` is empty.
- [crates/engine/src/segment/proptests.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/segment/proptests.rs) (100.00% lines, 148 lines / 0 missed; 100.00% regions, 197 / 0 missed; 100.00% functions, 20 / 0 missed): no uncovered lines or regions.
- [crates/engine/src/state.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/state.rs) (99.15% lines, 235 lines / 2 missed; 96.95% regions, 295 / 9 missed; 95.83% functions, 24 / 1 missed): uncovered production branch is `ResumeState::load` returning `Err(LoadError::Version(state.version))` when JSON parses with a version other than `VERSION` (the other missed line is a test closure in `an_unknown_size_is_not_taken_for_damaged_ranges`).
- [crates/engine/src/storage.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/storage.rs) (92.95% lines, 383 lines / 27 missed; 90.58% regions, 552 / 52 missed; 91.11% functions, 45 / 4 missed): uncovered paths on Windows are `storage::blocking` `JoinError` mapping, `storage::set_hidden` error logging, `storage::is_hidden` (the entire function is uncalled by `wirecatch-engine` tests on Windows), `storage::free_bytes` error-inspection closure, `PartLock::hold` unsupported-filesystem fallback, `write_all_at` `WriteZero` error arm, `finalize` `set_sparse(false)` error log, `place` non-`AlreadyExists` error arms for `Finish::Refuse` and `Finish::FreeName`, `reserve` `set_sparse(true)` error log, `windows::free_bytes` error arm, `windows::set_hidden` `INVALID_FILE_ATTRIBUTES` and `SetFileAttributesW` error arms, `windows::set_sparse` `DeviceIoControl` error arm, and the `panic!` branch in `storage::tests::a_file_larger_than_the_free_space_is_refused_before_anything_is_reserved`.
- [crates/engine/src/target.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/target.rs) (96.77% lines, 527 lines / 17 missed; 93.27% regions, 639 / 43 missed; 97.50% functions, 40 / 1 missed): uncovered paths are `Destination::prepare` `Exact` parent `create_dir_all` failure, `suggested_name` fallback to `naming::from_url(url)`, `complete_part` `None` return when `.wcpart` is absent, `look_past_lost_state` non-`NotFound` `symlink_metadata` error, `.wcstate`-without-`.wcpart` branch, and `PartLock::open` `Some(lock) if lock.is_held()` orphan takeover branch, `part_len` `NotFound` and error arms, and `discard` `NotFound` and error-logging arms.
- [crates/engine/src/writer.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/writer.rs) (99.35% lines, 154 lines / 1 missed; 97.84% regions, 185 / 4 missed; 95.00% functions, 20 / 1 missed): uncovered path is `Writer::wait` `JoinError` mapping closure (`Error::task`).
- [crates/engine/tests/expired_target.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/tests/expired_target.rs): integration test target (3 tests ran and passed; excluded from library coverage table).

## Duplicate code hits

Command run: `npx --yes jscpd@4 --ignore "**/target/**" --reporters console,json --output "$env:TEMP\jscpd-engine" crates/engine crates/files crates/streams` (104 files analyzed, 50 clones total; 0 cross-crate clones hit any E2 chunk file).

- [crates/engine/src/target.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/target.rs) (3 clone pairs, 58 duplicated lines): repeated `ResumeState::new` / `.save` setup blocks inside `target::tests` (`a_paused_download_into_a_folder_is_continued`, `a_run_under_a_numbered_name_is_continued`, and `a_running_download_keeps_its_files_from_a_second_copy`).
- [crates/engine/src/checkpoint.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/checkpoint.rs) (1 clone pair, 16 duplicated lines): repeated request/timeout setup in `checkpoint::tests` (`a_failed_checkpoint_flush_stops_the_run_with_the_rest_still_to_come` and `a_download_whose_first_flush_failed_ends_at_once`).
- [crates/engine/tests/expired_target.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/tests/expired_target.rs) (2 clone pairs, 13 duplicated lines): `use` import block matching `crates/engine/tests/network_failures.rs` and `request_head` helper matching `crates/engine/tests/server_names.rs`.
- Zero clones in [crates/engine/src/storage.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/storage.rs), [crates/engine/src/state.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/state.rs), [crates/engine/src/segment.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/segment.rs), [crates/engine/src/segment/proptests.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/segment/proptests.rs), [crates/engine/src/writer.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/writer.rs), and [crates/engine/src/progress.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/progress.rs).

## Unused public items

Command run: `cargo clippy -p wirecatch-engine --all-targets -- -W unreachable_pub` plus workspace `rg` across `crates/`.

`clippy` reported 123 `unreachable_pub` warnings across `wirecatch-engine` (lib) for items marked `pub` inside private modules rather than `pub(crate)`. In the E2 chunk files, these are crate-internal and not part of the crates.io API:

- [crates/engine/src/checkpoint.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/checkpoint.rs): `ResumeSaver::{new, abandoned, save, save_or_fail, close}`, `Checkpoints::spawn`.
- [crates/engine/src/segment.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/segment.rs): `UNKNOWN_END`, `ByteRange`, `Assignment`, `SegmentTable` and its methods, `SharedTable::{new, lock}`, `request_end`.
- [crates/engine/src/state.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/state.rs): `ResumeState` and its methods (`new`, `load`, `save`, `can_resume`, `holds_all_of`, `describes`).
- [crates/engine/src/storage.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/storage.rs): `create_part`, `open_for_write`, `PartLock::{hold, open, is_held}`, `write_all_at`, `windows::{try_lock_far_byte, move_no_replace, free_bytes, set_hidden, set_sparse}` (and Unix `linux::*` counterparts on Linux).
- [crates/engine/src/target.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/target.rs): `Described::of`, `Target::name`, `Destination::{choose, prepare}`.
- [crates/engine/src/writer.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/writer.rs): `Writer::{new, start, push, take_dropped, finish}`.

For the chunk items that are genuinely public via [crates/engine/src/lib.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/lib.rs) and [crates/engine/src/naming.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/naming.rs) (`wirecatch-engine` is published on crates.io per D26, so external callers may still exist):

- `PART_EXT`, `STATE_EXT`: called in `crates/core/src/naming.rs`, `crates/cli/tests/`, and `crates/engine/tests/`.
- `resume_file_url`: called in `crates/core/src/naming.rs` (`resumes_link`).
- `Progress` and `Retry`: used in `crates/cli/src/main.rs`, `crates/desktop/src/app_update.rs`, `crates/core/tests/`, and `crates/engine/tests/`.
- `naming::created_hidden` and `naming::is_hidden`: called in `crates/core/src/manager/relocate.rs`; `naming::is_hidden` (`storage::is_hidden`) is not exercised by `wirecatch-engine` tests on Windows.
- `naming::set_hidden`: called in `crates/streams/src/workdir.rs` and `crates/engine/src/target.rs`.

## Targeted cargo-mutants results

### `crates/engine/src/checkpoint.rs` (complete)

Command run: `cargo mutants -p wirecatch-engine --file crates/engine/src/checkpoint.rs --timeout 120 --jobs 2 --output "$env:TEMP\mutants-checkpoint"` (16 mutants tested in 9m: 3 caught, 2 missed, 7 unviable, 4 timeouts).

- Caught (3): `ResumeSaver::save` `|| -> &&` on `saving.closed || saving.failed_flush.is_some()` and `|| self.abandoned.is_set()`; `ResumeSaver::close -> Ok(())`.
- Missed (2): `ResumeSaver::save` replacing `&&` with `||` in `(shared.request.total.is_none() && remaining.is_empty()).then_some(file_len)`; `<impl Drop for Checkpoints>::drop` replaced with `()`.
- Timeouts (4, NOT counted as caught because no failing test confirmed them): `ResumeSaver::save -> Ok(())`, `ResumeSaver::save` `== -> !=` on `saved.as_ref() == Some(&remaining)`, `ResumeSaver::save_or_fail -> Ok(())`, and `flush_then -> Ok(())`. Each hit `--timeout 120` (equal to `PATIENCE`, 120 s) inside `checkpoint::tests::a_failed_checkpoint_flush_stops_the_run_with_the_rest_still_to_come` (and `a_download_whose_first_flush_failed_ends_at_once` except under `save_or_fail -> Ok(())`, where `a_download_whose_first_flush_failed_ends_at_once` passed before the second test hung).

### `crates/engine/src/segment.rs` (capped under 20-minute budget)

Command run: `cargo mutants -p wirecatch-engine --file crates/engine/src/segment.rs --timeout 30 --jobs 2 --output "$env:TEMP\mutants-segment" -- --lib segment::` (stopped after 5m at 13 of 85 mutants to keep total mutation time within the 20m cap: 7 caught, 2 missed, 1 timeout, 3 unviable, 72 not run).

- Caught (7): `Segment::unclaimed -> 0`, `SegmentTable::from_remaining` `< -> ==` and `< -> >`, `SegmentTable::acquire -> None`, `SegmentTable::acquire` `&& -> ||`, `> -> ==`, and `> -> <`.
- Missed (2): `SegmentTable::from_remaining` replacing `<` with `<=` in `r.start < r.end` (empty-range filter); `SegmentTable::acquire` replacing `>` with `>=` in `s.unclaimed() > 0`.
- Timeout (1, NOT counted as caught): `Segment::unclaimed -> 1` timed out at 30 s with no failing test confirmation.
- Remaining 72 mutants in `segment.rs`, plus `storage.rs` (114 mutants listed), were not run under the time cap.
