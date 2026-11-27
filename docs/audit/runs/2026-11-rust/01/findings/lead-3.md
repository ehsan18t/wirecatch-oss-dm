# lead-3 [P2] streams::download::join::move_to_free_name omits parent-directory sync on Unix

- Where: `crates/streams/src/download/join.rs`, `move_to_free_name`
- Scope: outside (`wirecatch-streams` / step 24)
- Category: wrong implementation
- Failure: When `target == output`, `crates/streams/src/download/join.rs` (`move_to_free_name`) calls `fs::rename` directly into the user's destination folder without syncing the destination parent directory on Unix, risking loss of the renamed stream output file entry on a power cut (D30.1).
- Evidence: Reported under `Also here` in `docs/audit/runs/2026-11-rust/01/verdicts/lead-2.md`: `crates/streams/src/download/join.rs` (`move_to_free_name`) calls `fs::rename` when `target == output` without calling `sync_all()` on the destination parent directory on `#[cfg(unix)]` (unlike `wirecatch_files::whole_file::rename_into_place`).
- Confidence: likely
- Fix direction: Sync the destination parent directory on `#[cfg(unix)]` after moving into place (or route through `wirecatch-files` / `wirecatch-engine` once parent-directory sync is added there).
- Gate check idea: none
