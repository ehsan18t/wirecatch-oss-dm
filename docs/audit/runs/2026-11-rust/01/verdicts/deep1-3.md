# deep1-3: confirmed

- Reason: In `crates/engine/src/storage.rs`, `windows::set_sparse` is called by `storage::reserve` (setting sparse on `.wcpart`) and `storage::finalize` (clearing sparse before rename), and both callers swallow any `Err` with a debug log. Searching `crates/` confirms zero tests inspect `FILE_ATTRIBUTE_SPARSE_FILE` or call `windows::set_sparse` directly, so replacing `windows::set_sparse` with `Ok(())` or inverting `ok == 0` to `ok != 0` passes every unit and integration test in `wirecatch-engine`.
- Proof: Verified by reading `crates/engine/src/storage.rs` (`reserve`, `finalize`, `windows::set_sparse`, `storage::tests`), searching `crates/` for `set_sparse` and `SPARSE`, and inspecting `docs/audit/runs/2026-11-rust/01/facts-mutants-storage.md`. No `.patch` proof is required for P3.
- Also here:
