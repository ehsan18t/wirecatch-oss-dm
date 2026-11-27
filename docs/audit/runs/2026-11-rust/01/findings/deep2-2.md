# deep2-2 [P3] SegmentTable::acquire minimum split threshold has no boundary test

- Where: `crates/engine/src/segment.rs`, `SegmentTable::acquire` and `tests::splitting_never_cuts_below_claimed_bytes`
- Scope: chunk
- Category: fake test
- Failure: Mutating `remaining < 2 * self.min_split` to `remaining < 2 + self.min_split` in `SegmentTable::acquire` splits segments between `min_split + 2` and `2 * min_split - 1` bytes (such as `1.5 MiB` when `min_split` is `1 MiB`) into halves smaller than `min_split`, and mutating `<` to `<=` refuses to split an exact `2 * min_split` segment (leaving a second connection idle), while every unit and integration test in `wirecatch-engine` passes.
- Evidence: Running `cargo mutants -p wirecatch-engine --file crates/engine/src/segment.rs -- --lib segment::` reports both `replace < with <=` and `replace * with +` in `SegmentTable::acquire` as missed mutants. In `segment::tests::splitting_never_cuts_below_claimed_bytes`, only `MIB` remaining (below both `2 * MIB` and `2 + MIB`) is tested, `proptests.rs` does not assert `min_split` bounds on splits, and no integration test in `crates/engine/tests/` asserts the `2 * min_split` split threshold.
- Confidence: certain
- Fix direction: Add unit tests in `crates/engine/src/segment.rs` asserting that `SegmentTable::acquire` returns `None` when `remaining == 2 * min_split - 1` and splits into two `min_split` halves when `remaining == 2 * min_split`.
- Gate check idea: none
