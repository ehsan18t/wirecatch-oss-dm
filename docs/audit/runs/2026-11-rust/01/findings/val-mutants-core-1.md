# val-mutants-core-1 [P3] an_oversized_resume_file_is_not_read uses MAX_STATE_BYTES tautologically and misses both the 16 MiB cap and exact-limit boundary

- Where: `crates/engine/src/state.rs`, `MAX_STATE_BYTES`, `ResumeState::load`, and `state::tests::an_oversized_resume_file_is_not_read`
- Scope: chunk
- Category: fake test
- Failure: Shrinking `MAX_STATE_BYTES` from `16 * crate::units::MIB` (16 MiB) to `16 + crate::units::MIB` (~1 MiB) or changing `raw.len() as u64 > MAX_STATE_BYTES` to `>=` in `ResumeState::load` passes every unit and integration test in `wirecatch-engine`, silently rejecting valid resume files between ~1 MiB and 16 MiB (or at exact 16 MiB).
- Evidence: `state::tests::an_oversized_resume_file_is_not_read` sets the test file length using `MAX_STATE_BYTES + 1` rather than an independent `16 * MIB + 1` bound, and no unit or integration test in `crates/engine` loads a resume file of `16 * MIB` (or over 1 MiB) to verify it succeeds or is accepted at the exact limit. Both mutants (`MAX_STATE_BYTES` `*` to `+` and `ResumeState::load` `>` to `>=`) survive `cargo mutants` in `docs/audit/runs/2026-11-rust/01/facts-mutants-core.md`, and searching `crates/` for `MAX_STATE_BYTES` and `TooLarge` confirms no other test exercises those bounds.
- Confidence: certain
- Fix direction: Assert `ResumeState::load` rejects `16 * crate::units::MIB + 1` bytes with `LoadError::TooLarge` and accepts a valid JSON resume file up to `16 * crate::units::MIB` (or a `> 1 MiB` valid resume state if keeping test allocation fast, plus an exact-limit boundary check).
- Gate check idea: none
