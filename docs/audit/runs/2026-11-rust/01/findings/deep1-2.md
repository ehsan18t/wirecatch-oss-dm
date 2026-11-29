# deep1-2 [P3] storage::write_all_at and linux::fallocate do not retry EINTR on Unix

- Where: `crates/engine/src/storage.rs`, `write_all_at`, `write_at`, `linux::fallocate`, and `reserve`
- Scope: chunk
- Category: bug
- Failure: On Unix, if a signal interrupts `pwrite64` (`EINTR`, `io::ErrorKind::Interrupted`) before any bytes are written, `storage::write_all_at` aborts immediately with `Err(Interrupted)` instead of retrying, causing `Writer::wait` to fail the worker and abort the download with `Error::Io` (`IoAction::Write`). Similarly, on Linux, if a signal interrupts `fallocate(2)` (`EINTR`), `linux::fallocate` returns `Err(Interrupted)` without retrying, and `storage::reserve` matches `_ => file.set_len(len)` on any error other than `ENOSPC | EDQUOT`, silently falling back to a sparse `set_len` without preallocating disk extents.
- Evidence: In `crates/engine/src/storage.rs`, `write_all_at` loops while `!buf.is_empty()` and calls `write_at(file, buf, offset)?`, which on `#[cfg(unix)]` calls `std::os::unix::fs::FileExt::write_at` (a single `pwrite64` syscall that does not retry `EINTR`, unlike `std::os::unix::fs::FileExt::write_all_at` in the Rust standard library). In `linux::fallocate`, `libc::fallocate(file.as_raw_fd(), 0, 0, len)` is called once without an `EINTR` retry loop even though Linux `fallocate(2)` documents `EINTR` when a signal is caught during execution, and `reserve` treats every error except `ENOSPC | EDQUOT` as an unsupported filesystem fallback to `file.set_len(len)`.
- Confidence: certain
- Fix direction: Retry when `err.kind() == io::ErrorKind::Interrupted` in `storage::write_all_at` (or delegate to `FileExt::write_all_at` on `#[cfg(unix)]`) and retry `EINTR` in `linux::fallocate`.
- Gate check idea: none
