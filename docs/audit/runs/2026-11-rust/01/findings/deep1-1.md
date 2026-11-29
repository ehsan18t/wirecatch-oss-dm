# deep1-1 [P3] storage::create_part leaves an orphaned 0-byte hidden part file when size_part fails

- Where: `crates/engine/src/storage.rs`, `create_part`; `crates/engine/src/target.rs`, `Destination::prepare`
- Scope: chunk
- Category: bug
- Failure: When `Destination::Exact` (via `exact_path` or `resolve_path`) starts a download whose `total` exceeds free disk space or `i64::MAX`, or when `storage::create_part` is called directly and `size_part` fails (such as `io::ErrorKind::StorageFull` or `ENOSPC`), `create_part` creates the hidden `.wcpart` file on disk and returns `Err` without removing it, leaving a 0-byte hidden `.wcpart` file behind. By contrast, `Destination::InFolder` under `Plan::FreeName` explicitly drops the handle and lock and calls `discard(&target.part)` when `size_part` fails.
- Evidence: In `crates/engine/src/storage.rs`, `create_part` opens `path` with `OpenOptions::new().create(true).write(true).truncate(true)` (creating a 0-byte hidden file) and returns `size_part(path, &file, total)` directly without cleanup on error. In `crates/engine/src/target.rs`, `Destination::prepare`'s `Plan::Planned(mut target, None)` arm calls `remove_resume_file(&target.state)?` and then `storage::create_part(&target.part, file.total).context(IoAction::CreateFile, &target.part)?` without deleting `&target.part` on error, unlike the `Plan::FreeName` arm right below it which calls `discard(&target.part)` when `storage::size_part` fails (verified by `target::tests::a_part_file_that_cannot_be_made_leaves_nothing_behind`).
- Confidence: certain
- Fix direction: In `storage::create_part`, drop `file` and remove `path` (ignoring `NotFound`) when `size_part` fails, and in `Destination::prepare`'s `Plan::Planned(mut target, None)` arm, release `target.lock` before deleting `target.part` on `create_part` error so deletion completes immediately on Windows.
- Gate check idea: none
