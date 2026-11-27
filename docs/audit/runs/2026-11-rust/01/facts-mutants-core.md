# Core mutation scan: writer, progress, state, and checkpoint

Note: tool outputs below are leads only, not findings. All checks ran on Windows (`x86_64-pc-windows-msvc`). Counts combine the module-filtered `--lib` runs, cross-module `-- --lib` re-runs of missed mutants, and the `145s` timeout verification on `checkpoint.rs`.

## Summary counts

| File                              | Total | Caught | Missed | Unviable | Timeout |
| --------------------------------- | ----- | ------ | ------ | -------- | ------- |
| `crates/engine/src/writer.rs`     | 24    | 21     | 1      | 0        | 2       |
| `crates/engine/src/progress.rs`   | 36    | 14     | 12     | 9        | 1       |
| `crates/engine/src/state.rs`      | 46    | 28     | 4      | 14       | 0       |
| `crates/engine/src/checkpoint.rs` | 16    | 7      | 2      | 7        | 0       |

## Per-file results and missed mutants

### [crates/engine/src/writer.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/writer.rs)

Initial run with `--timeout 20 --jobs 2 -- --lib writer::` tested 24 mutants: 18 caught, 4 missed, 0 unviable, 2 timeouts. Re-running the 4 missed mutants against `-- --lib` (`--timeout 25 --jobs 1`) caught 3 (`Writer::start`, `Writer::wait` `-` to `+`, `Writer::finish -> Ok(())`), leaving 1 missed and 2 timeouts.

- Missed (1): `crates/engine/src/writer.rs:98:24: replace || with && in Writer::flush` (`self.failed || self.buf.is_empty()`).
- Timeout (2): `crates/engine/src/writer.rs:88:31: replace >= with < in Writer::push` and `crates/engine/src/writer.rs:97:9: replace Writer::flush -> Result<()> with Ok(())` (both cause `while !data.is_empty()` in `Writer::push` to loop with `n = 0` when `self.buf.len() == self.capacity`).

### [crates/engine/src/progress.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/progress.rs)

Initial run with `--timeout 20 --jobs 2 -- --lib progress::` tested 36 mutants: 12 caught, 15 missed, 9 unviable, 0 timeouts. Re-running the 15 missed mutants against `-- --lib` (`--timeout 25`) caught 2 (`Progress::done -> 1` and `Progress::take_back -> ()`) and timed out on 1 (`Progress::done -> 0`, spinning in `checkpoint::tests::a_pause_whose_last_flush_fails_reports_the_failure` on `while progress.done() == 0` under `PATIENCE`), leaving 12 missed under `-- --lib`. Integration tests in `crates/engine/tests/download.rs` and `crates/engine/tests/ftp.rs` call `Progress::total`, `Progress::can_continue`, `Progress::file_name`, and `Progress::path`, which `-- --lib` does not run.

- Missed (12): `crates/engine/src/progress.rs:63:9: replace Progress::total -> Option<u64> with None`, `crates/engine/src/progress.rs:63:9: replace Progress::total -> Option<u64> with Some(0)`, `crates/engine/src/progress.rs:63:9: replace Progress::total -> Option<u64> with Some(1)`, `crates/engine/src/progress.rs:64:12: replace != with == in Progress::total`, `crates/engine/src/progress.rs:79:9: replace Progress::can_continue -> bool with false`, `crates/engine/src/progress.rs:79:9: replace Progress::can_continue -> bool with true`, `crates/engine/src/progress.rs:100:9: replace Progress::file_name -> Option<String> with None`, `crates/engine/src/progress.rs:100:9: replace Progress::file_name -> Option<String> with Some(String::new())`, `crates/engine/src/progress.rs:100:9: replace Progress::file_name -> Option<String> with Some("xyzzy".into())`, `crates/engine/src/progress.rs:117:9: replace Progress::path -> Option<PathBuf> with None`, `crates/engine/src/progress.rs:117:9: replace Progress::path -> Option<PathBuf> with Some(Default::default())`, and `crates/engine/src/progress.rs:136:9: replace Progress::start with ()`.
- Timeout (1, under `-- --lib`): `crates/engine/src/progress.rs:69:9: replace Progress::done -> u64 with 0`.

### [crates/engine/src/state.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/state.rs)

Initial run with `--timeout 20 --jobs 2 -- --lib state::` tested 46 mutants: 28 caught, 4 missed, 14 unviable, 0 timeouts. Re-running the 4 missed mutants against `-- --lib` (`--timeout 25`) caught 0 and left all 4 missed under `-- --lib`. Integration tests in `crates/engine/tests/download.rs` exercise changed-ETag resume behavior (`holds_all_of`), which `-- --lib` does not run.

- Missed (4): `crates/engine/src/state.rs:21:33: replace * with +` (`MAX_STATE_BYTES = 16 * crate::units::MIB`), `crates/engine/src/state.rs:98:29: replace > with >= in ResumeState::load`, `crates/engine/src/state.rs:171:9: replace ResumeState::holds_all_of -> bool with true`, and `crates/engine/src/state.rs:171:54: replace && with || in ResumeState::holds_all_of`.

### [crates/engine/src/checkpoint.rs](file:///d:/Projects/wirecatch-oss-dm/crates/engine/src/checkpoint.rs)

Baseline run in `facts.md` (`--timeout 120`) tested 16 mutants: 3 caught, 2 missed, 7 unviable, 4 timeouts. Re-running the 4 timeout mutants with `--timeout 145 --jobs 2 -- --lib checkpoint::` caught all 4 (`test result: FAILED` at `120.02s` to `120.04s` as `tokio::time::timeout(PATIENCE, ...)` expired at `120s`, confirming none hang indefinitely).

- Caught in timeout re-run (4): `ResumeSaver::save -> Ok(())` (3 tests failed), `ResumeSaver::save` `==` to `!=` (3 tests failed), `ResumeSaver::save_or_fail -> Ok(())` (2 tests failed), and `flush_then -> Ok(())` (4 tests failed).
- Missed (2, from `facts.md`): `crates/engine/src/checkpoint.rs:134:53: replace && with || in ResumeSaver::save` (already triaged and disproved in `verdicts/deep2-1.md`) and `crates/engine/src/checkpoint.rs:246:9: replace <impl Drop for Checkpoints>::drop with ()` (already filed as `tests-5`).
