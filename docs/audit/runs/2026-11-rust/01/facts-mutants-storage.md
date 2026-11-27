# Mutants scan: crates/engine/src/storage.rs

Command: `cargo mutants -p wirecatch-engine --file crates/engine/src/storage.rs --timeout 25 --jobs 2 --output "$env:TEMP\mutants-storage" -- --lib` on Windows (`x86_64-pc-windows-msvc`).

Summary: 114 mutants in `crates/engine/src/storage.rs` (plus 1 baseline `Success` in `outcomes.json`), all 114 mutants executed and recorded: 41 caught, 56 missed, 8 timeouts, 9 unviable. At the very end after recording all 114 mutant outcomes, a second worker thread failed copying `node_modules` into a temp directory with OS error 112 (disk full on `C:`).

## Caught (41)

41 mutants in `crates/engine/src/storage.rs` were caught by `cargo test -p wirecatch-engine --lib`: `create_part` (`-> Ok(())` unviable; body mutations caught by `tests`), `size_part`, `open_for_write`, `PartLock::hold`, `PartLock::open`, `write_all_at`, `finalize`, `place`, `rename_no_replace`, `windows::move_no_replace`, `windows::free_bytes`, `windows::verbatim`, `windows::verbatim_form`, `windows::set_hidden`.

## Missed (56)

### Non-Windows cfg code excluded on Windows host (36)

- `free_bytes` (`#[cfg(target_os = "linux")]`): `-> Some(0)`, `-> Some(1)` (2).
- `free_bytes` (`#[cfg(not(any(windows, target_os = "linux")))]`): `-> Some(0)`, `-> Some(1)` (2).
- `try_lock` (`#[cfg(target_os = "linux")]`): `-> Ok(true)`, `-> Ok(false)` (2).
- `try_lock` (`#[cfg(not(any(windows, target_os = "linux")))]`): `-> Ok(true)`, `-> Ok(false)` (2).
- `write_at` (`#[cfg(unix)]`): `-> Ok(1)` (1).
- `rename_no_replace` (`#[cfg(target_os = "linux")]`): match guard `matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::EPERM))` `-> true`, `-> false` (2).
- `link_then_unlink` (`#[cfg(unix)]`): `-> Ok(())`, match guard `-> true`, match guard `-> false`, `&& -> ||` (4).
- `reserve` (`#[cfg(target_os = "linux")]`): delete match arm `Some(libc::ENOSPC | libc::EDQUOT)` (1).
- `linux::rename_no_replace`: `-> Ok(())`, `== -> !=` (2).
- `linux::try_flock`: `-> Ok(true)`, `-> Ok(false)`, `| -> &`, `| -> ^`, `rc == 0` `-> !=`, `raw_os_error() == Some(EWOULDBLOCK)` `-> !=` (6).
- `linux::free_bytes`: `-> Ok(None)`, `-> Ok(Some(0))`, `-> Ok(Some(1))`, `rc == 0` `-> !=` (4).
- `linux::said_free`: `-> None`, `-> Some(0)`, `-> Some(1)`, `blocks > 0` `-> ==`, `-> <`, `-> >=` (6).
- `linux::fallocate`: `-> Ok(())`, `rc == 0` `-> !=` (2).

### Windows and cross-platform code (20)

- `is_hidden`: `-> true`, `-> false`, `!= -> ==`, `& -> |`, `& -> ^` (5; already tracked in `01-18` / `tests-7`).
- `size_part`: `free < len` `-> <=` (1; boundary case `free == len` is not tested).
- `PartLock::is_held`: `-> true`, `-> false` (2; `look_past_lost_state` has zero tests as tracked in `01-15` / `tests-4`, and `Destination::prepare` `if !target.lock.is_held()` has no test checking lock preservation).
- `write_all_at`: `offset += n as u64` `-> *=` (1; single-call writes on local disk never run a second loop iteration).
- `place` (`Finish::Refuse`): match guard `e.kind() == io::ErrorKind::AlreadyExists` `-> true` (1; `deep1-4`, no test triggers a non-`AlreadyExists` error under `Finish::Refuse`).
- `place` (`Finish::FreeName`): match guard `e.kind() == io::ErrorKind::AlreadyExists` `-> true`, `-> false`, `== -> !=` (3; caught by integration tests in `crates/engine/tests/download.rs`, such as `a_file_another_program_saves_meanwhile_is_never_replaced`, not run under `--lib`).
- `LOCK_OFFSET_LOW` / `LOCK_OFFSET_HIGH` constants: `u32::MAX - 1` `-> /`, `u32::MAX >> 1` `-> <<` (2; NTFS `LockFileEx` also locks `0xFFFF_FFFE_FFFF_FFFE` in tests).
- `windows::try_lock_far_byte`: `LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY` `-> ^` (1; equivalent since bits `2` and `1` are disjoint), `error.raw_os_error() == i32::try_from(code).ok()` `-> !=` (1; non-lock `LockFileEx` error path returning `Err(error)` is untested).
- `windows::set_hidden`: `ok == 0` `-> !=` (1; `storage::set_hidden` logs errors at debug and returns `()`, and `windows::set_hidden` has no direct Result test).
- `windows::set_sparse`: `-> Ok(())`, `ok == 0` `-> !=` (2; `deep1-3`, no test anywhere checks `FILE_ATTRIBUTE_SPARSE_FILE` on `create_part` or `finalize` or `windows::set_sparse` directly).

## Timeouts (8)

- `size_part`: `free < len` `-> >` (1).
- `free_bytes` (`#[cfg(windows)]`): `-> Some(0)`, `-> Some(1)` (2).
- `windows::free_bytes`: `-> Ok(0)`, `-> Ok(1)` (2).
- `PartLock::hold`: `-> None` (1; causes `naming::create_free_part` retry loop to spin past 25s).
- `try_lock` (`#[cfg(windows)]`): `-> Ok(false)` (1; causes `naming::create_free_part` retry loop to spin past 25s).
- `windows::try_lock_far_byte`: `-> Ok(false)` (1; causes `naming::create_free_part` retry loop to spin past 25s).

## Unviable (9)

- `blocking`: `-> Ok(Default::default())` (1).
- `create_part`: `-> Ok(())` (1).
- `created_hidden`: `-> Box::leak(Box::new(Default::default()))` (1).
- `set_hidden`: `-> ()` (1).
- `size_part`: `&& -> ||` (1).
- `free_bytes` (`#[cfg(target_os = "linux")]`): `-> None` (1).
- `open_for_write`: `-> Ok(Default::default())` (1).
- `write_at` (`#[cfg(unix)]`): `-> Ok(0)` (1).
- `LOCK_OFFSET_LOW`: `u32::MAX - 1` `-> +` (1).
