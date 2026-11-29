# failure-2 [P2] Final rename is not synced to its parent directory on Unix before returning Outcome::Completed

- Where: `crates/engine/src/storage.rs`, `finalize` and `place` (also `crates/engine/src/state.rs`, `ResumeState::save`)
- Scope: chunk
- Category: wrong implementation
- Failure: On Unix (Linux), a power cut right after `storage::finalize` succeeds and `download::finish` deletes `.wcstate` and returns `Outcome::Completed` (for example after `wirecatch-core` durably commits `Completed` to SQLite) can leave the renamed file missing at `final_path` because the directory entry update was never synced to disk.
- Evidence: D30.1 guarantees power-cut durability (explicitly rejecting process-kill-only durability) and `storage::windows::move_no_replace` passes `MOVEFILE_WRITE_THROUGH` so the move is on disk before returning. However, on Unix, `storage::place` calls `std::fs::rename`, `linux::rename_no_replace` (`renameat2` with `RENAME_NOREPLACE`), or `link_then_unlink` (`hard_link` plus `remove_file`) without opening and calling `sync_all()` on the parent directory (unlike `wirecatch_files::whole_file::rename_into_place`, which calls `File::open(dir)?.sync_all()?` on `#[cfg(unix)]`). `ResumeState::save` similarly calls `std::fs::rename(&tmp, path)` without syncing the parent directory on Unix, and `Finish::Replace` in `storage::place` on Windows uses `std::fs::rename` without `MOVEFILE_WRITE_THROUGH`.
- Confidence: likely
- Fix direction: After a successful rename in `storage::finalize` (or `storage::place`) and in `ResumeState::save` on `#[cfg(unix)]`, open and `sync_all()` the parent directory as `wirecatch_files::whole_file::rename_into_place` does, and use `MOVEFILE_WRITE_THROUGH` (via `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH`) for `Finish::Replace` on Windows.
- Gate check idea: none
