# tests-2 [P3] SegmentTable property tests cap generators to small u64 values and never test un-flushed end claims or empty inputs

- Where: `crates/engine/src/segment/proptests.rs`, `fresh_table_stays_consistent`, `limited_requests_cover_a_shrinking_segment`, `resumed_table_stays_consistent`, `request_end_respects_the_limit`, `saved_ranges`, `Model::apply`
- Scope: chunk
- Category: fake test
- Failure: The property tests in `crates/engine/src/segment/proptests.rs` constrain `min_split` to at most `1_000_000`, `len` to `1..=8_000_000` (`1..=4_000_000` in `saved_ranges`), and `from + limit` to at most `3 * (u64::MAX / 4)`, so they never exercise `min_split > u64::MAX / 2` (which let the `2 * self.min_split` overflow bug in `SegmentTable::acquire` go undetected), `u64::MAX` saturation in `request_end`, files over `4 GiB`, `len == 0`, or empty `saved` slices. In addition, `Model::apply` immediately flushes `seg.claimed` whenever `claim` returns `done == true` and only calls `mark_flushed` contiguously from `seg.flushed`, never testing `release` after reaching `end` without flushing or out-of-order `mark_flushed` calls in interleaved operations.
- Evidence: `fresh_table_stays_consistent` uses `len in 1u64..=8_000_000` and `min_split in 1u64..=1_000_000`; `limited_requests_cover_a_shrinking_segment` uses `len in 1u64..=8_000_000`, `limit in 1u64..=3_000_000`, `min_split in 1u64..=500_000`; `saved_ranges` uses `1u64..=4_000_000`; `request_end_respects_the_limit` bounds `from in 0u64..=u64::MAX / 2`, `len in 1u64..=u64::MAX / 4`, `limit in prop::option::of(0u64..=u64::MAX / 4)`; and `Model::apply` calls `self.flush_to(i, seg.claimed)` whenever `done` is true.
- Confidence: certain
- Fix direction: Widen the proptest strategies (or mix in boundary values via `prop_oneof!`) to cover `0`, `> 4 GiB`, `u64::MAX`-adjacent `from`/`to`/`limit`, `min_split` up to `u64::MAX`, empty `saved`, and un-flushed `done` claims followed by `release`.
- Gate check idea: none
