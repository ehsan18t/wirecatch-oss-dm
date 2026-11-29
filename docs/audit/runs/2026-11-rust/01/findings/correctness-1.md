# correctness-1 [P1] SegmentTable::acquire overflows 2 * self.min_split when min_split exceeds u64::MAX / 2

- Where: `crates/engine/src/segment.rs`, `SegmentTable::acquire` (with `crates/engine/src/options.rs`, `DownloadOptions::validate`)
- Scope: chunk
- Category: bug
- Failure: When a caller sets `DownloadOptions::min_split` above `u64::MAX / 2` (for example `u64::MAX`), `DownloadOptions::validate` accepts it, and on any ranged download with a known size `SegmentTable::acquire` evaluates `2 * self.min_split` once a worker finishes its initial segment (`remaining == 0`). In debug and test builds (`overflow-checks = true`), this panics with `attempt to multiply with overflow` inside `worker::run`, causing `join_workers` to fail an otherwise finished download with `Error::Internal`; in release builds, `2 * self.min_split` wraps modulo `2^64` (for example `u64::MAX / 2 + 1` wraps to `2`), allowing segment splits down to 1-byte halves despite a `min_split` above 8 EiB.
- Evidence: `DownloadOptions::validate` in `crates/engine/src/options.rs` only checks `self.min_split > 0` with no upper bound on the public `u64` field `DownloadOptions::min_split`. `SegmentTable::new` and `SegmentTable::from_remaining` store `min_split.max(1)` unchanged, and `SegmentTable::acquire` in `crates/engine/src/segment.rs` unconditionally computes `if remaining < 2 * self.min_split` whenever `self.splittable` is true and no unowned segment has unclaimed bytes. Property tests in `crates/engine/src/segment/proptests.rs` restrict `min_split` to `1..=1_000_000`.
- Confidence: certain
- Fix direction: Replace `remaining < 2 * self.min_split` in `SegmentTable::acquire` with `remaining / 2 < self.min_split` (or `remaining < self.min_split.saturating_mul(2)`).
- Gate check idea: Flag unguarded multiplication on `u64` configuration limits (`min_split`, sizes, offsets) via Clippy `arithmetic_side_effects` or require `checked_mul` / `saturating_mul` in `crates/engine/src/segment.rs`.
