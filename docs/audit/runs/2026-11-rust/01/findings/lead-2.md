# lead-2 [P2] naming::move_to_free_name and naming::rename_no_replace omit parent-directory sync on Unix

- Where: `crates/engine/src/naming.rs`, `move_to_free_name` and `rename_no_replace`
- Scope: outside (`wirecatch-engine` E1 / step 05)
- Category: wrong implementation
- Failure: Callers outside `storage::finalize` (such as `wirecatch-core` relocating a finished download via `naming::move_to_free_name` or `naming::rename_no_replace`) move files into user directories on Unix without syncing the destination parent directory to disk, risking loss of the renamed directory entry on power cut (D30.1).
- Evidence: Reported under `Also here` in `docs/audit/runs/2026-11-rust/01/verdicts/failure-2.md`: `naming::move_to_free_name` and `naming::rename_no_replace` wrap `storage::rename_no_replace`, which does not open and `sync_all()` the parent directory on `#[cfg(unix)]`.
- Confidence: likely
- Fix direction: Sync the destination parent directory on `#[cfg(unix)]` in `storage::rename_no_replace` (or in `naming::move_to_free_name` and `naming::rename_no_replace` as well as `storage::place` / `finalize`) and check all callers in `crates/core` and `crates/engine`.
- Gate check idea: none
