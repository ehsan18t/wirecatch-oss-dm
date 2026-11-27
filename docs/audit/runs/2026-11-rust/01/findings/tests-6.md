# tests-6 [P3] SegmentTable tests fail to catch empty segments kept by from_remaining or handed out by acquire

- Where: `crates/engine/src/segment.rs`, `SegmentTable::from_remaining`, `SegmentTable::acquire`, and `tests::resume_table_hands_out_saved_ranges`
- Scope: chunk
- Category: fake test
- Failure: Mutating `r.start < r.end` to `r.start <= r.end` in `SegmentTable::from_remaining` retains empty ranges such as `ByteRange { start: 50, end: 50 }`, inflating `SegmentTable::file_len()` to `50` instead of `10`, and mutating `s.unclaimed() > 0` to `s.unclaimed() >= 0` in `SegmentTable::acquire` hands out empty `from == to` assignments for unowned completed segments; both mutations pass every existing test in `wirecatch-engine`.
- Evidence: `facts.md` (`cargo-mutants` on `crates/engine/src/segment.rs`) reports both `SegmentTable::from_remaining` (`<` to `<=`) and `SegmentTable::acquire` (`>` to `>=`) as missed mutants. In `crates/engine/src/segment.rs` (`tests::resume_table_hands_out_saved_ranges`), the test passes `ByteRange { start: 50, end: 50 }` alongside `0..10` and only asserts `t.acquire(0) == Some(0..10)`, never asserting `t.acquire(1).is_none()`, `t.file_len() == 10`, or that a released 0-unclaimed segment is not re-acquired.
- Confidence: certain
- Fix direction: Assert `t.acquire(1).is_none()` and `t.file_len() == 10` in `resume_table_hands_out_saved_ranges`, and add a test that releases a fully flushed (`unclaimed() == 0`) segment and asserts `acquire` returns `None`.
- Gate check idea: none
