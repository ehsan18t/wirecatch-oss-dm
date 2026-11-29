# lead-4 [P2] core media_run::placement::move_to_free_name omits parent-directory sync on Unix

- Where: `crates/core/src/manager/media_run/placement.rs`, `move_to_free_name`
- Scope: outside (`wirecatch-core` / step 32)
- Scope note: check `crates/core/src/manager/media_run/placement.rs` and `crates/files/src/discard.rs`
- Category: wrong implementation
- Failure: On Unix, `crates/core/src/manager/media_run/placement.rs` (`move_to_free_name`) links the staged media file to the destination via `std::fs::hard_link` and deletes the source via `wirecatch_files::discard::file` without syncing the destination parent directory, risking loss of the new directory entry on a power cut after completion is recorded (D30.1).
- Evidence: Reported under `Also here` in `docs/audit/runs/2026-11-rust/01/verdicts/lead-2.md`: `crates/core/src/manager/media_run/placement.rs` (`move_to_free_name`) calls `std::fs::hard_link` and `wirecatch_files::discard::file` without syncing the destination parent directory on `#[cfg(unix)]` (unlike `wirecatch_files::whole_file::rename_into_place`).
- Confidence: likely
- Fix direction: Sync the destination parent directory on `#[cfg(unix)]` after linking into place and before deleting the staged source file (or reuse `wirecatch_engine::naming::move_to_free_name` once synced).
- Gate check idea: none
