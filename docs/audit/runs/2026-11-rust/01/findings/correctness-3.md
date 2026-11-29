# correctness-3 [P2] Windows free-space check in size_part silently skips bare relative filenames

- Where: `crates/engine/src/storage.rs`, `free_bytes` and `windows::free_bytes`
- Scope: chunk
- Category: bug
- Failure: On Windows, when `exact_path` (or `create_part`) is a bare relative filename with no directory component (for example `PathBuf::from("big.iso")`), `size_part` fails to query free disk space and returns `Ok(())` even when `total` exceeds available disk space, instead of failing upfront with `io::ErrorKind::StorageFull` before starting the download. On NTFS, `reserve` marks the part file sparse so `set_len` succeeds without allocating blocks, and the download only fails mid-transfer after filling the disk.
- Evidence: `Path::new("big.iso.wcpart").parent()` returns `Some(Path::new(""))`. In `crates/engine/src/storage.rs`, `free_bytes` passes that empty `Path` to `windows::free_bytes`, which calls `verbatim(&dir.join(""))`. `Path::new("").join("")` remains empty (`""`), and `std::path::absolute(Path::new(""))` returns `Err(InvalidInput)` for an empty path (documented in Rust `std::path::Path::absolute`). `free_bytes` discards the error with `.ok()` and returns `None`, skipping the `free < len` check in `size_part`. `Destination::prepare` in `crates/engine/src/target.rs` explicitly guards `path.parent().filter(|p| !p.as_os_str().is_empty())` for the same `Path::parent` behavior, whereas `free_bytes` does not fall back to `Path::new(".")` when `dir` is empty.
- Confidence: certain
- Fix direction: In `crates/engine/src/storage.rs`, map an empty `dir` from `path.parent()` to `Path::new(".")` (or resolve `std::env::current_dir()` when `dir.as_os_str().is_empty()`) before calling `windows::free_bytes`.
- Gate check idea: none
