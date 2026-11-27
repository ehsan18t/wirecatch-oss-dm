# deep1-3 [P3] NTFS sparse flag set and clear in windows::set_sparse has zero test coverage

- Where: `crates/engine/src/storage.rs`, `windows::set_sparse`, `reserve`, `finalize`, and `storage::tests`
- Scope: chunk
- Category: fake test
- Failure: Replacing `windows::set_sparse` with `Ok(())` or inverting `if ok == 0` to `if ok != 0` passes every unit and integration test in `wirecatch-engine`. On NTFS, `reserve` stops marking `.wcpart` sparse so `set_len` and high-offset segmented writes zero-fill preceding bytes (doubling disk traffic on large downloads), and `finalize` stops clearing `FILE_ATTRIBUTE_SPARSE_FILE`, without any test failing.
- Evidence: `cargo-mutants` on `crates/engine/src/storage.rs` reports `replace windows::set_sparse -> io::Result<()> with Ok(())` and `replace == with != in windows::set_sparse` as missed mutants. Searching `crates/` for `SPARSE` and `set_sparse` confirms zero tests assert `FILE_ATTRIBUTE_SPARSE_FILE` on a part file created by `create_part` or cleared on a finished file by `finalize`.
- Confidence: certain
- Fix direction: Add a `#[cfg(windows)]` unit test in `crates/engine/src/storage.rs` verifying that `create_part` sets `FILE_ATTRIBUTE_SPARSE_FILE` on NTFS and `finalize` clears it (skipping gracefully on non-NTFS volumes where `FSCTL_SET_SPARSE` is unsupported), plus a direct error test for `windows::set_sparse` on an invalid or closed/unsupported handle if needed.
- Gate check idea: none
