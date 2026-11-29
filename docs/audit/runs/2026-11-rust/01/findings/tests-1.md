# tests-1 [P1] SegmentTable::acquire overflows 2 * min_split on large min_split, panicking in debug and looping to OOM in release

- Where: `crates/engine/src/segment.rs`, `SegmentTable::acquire`
- Scope: chunk
- Category: bug
- Failure: Passing `DownloadOptions::min_split > u64::MAX / 2` (accepted by `DownloadOptions::validate`, which only requires `min_split > 0`) on any ranged download causes `2 * self.min_split` in `SegmentTable::acquire` to overflow `u64`. In debug/test builds this panics with an integer overflow when a worker finishes its segment and calls `acquire` (or when a second worker splits); in release builds (`panic = "abort"`, wrapping arithmetic), `min_split = 1u64 << 63` wraps `2 * self.min_split` to `0`, making `remaining < 0` false even when `remaining == 0`, so `acquire` repeatedly pushes empty `[end, end)` segments and loops forever in `worker::run` until OOM.
- Evidence: `crates/engine/src/options.rs` (`DownloadOptions::validate`) checks `("min_split", self.min_split > 0)` with no upper bound. `crates/engine/src/segment.rs` (`SegmentTable::new` and `SegmentTable::from_remaining`) stores `min_split.max(1)`, and `SegmentTable::acquire` computes `if remaining < 2 * self.min_split` directly with `*`. Root `Cargo.toml` sets `panic = "abort"` on `[profile.release]` without `overflow-checks = true`, so `2u64.wrapping_mul(1u64 << 63)` evaluates to `0`, `align_down(seg.claimed + 0 / 2, seg.claimed)` returns `seg.end`, and `acquire` returns `Some(Assignment { from: end, to: end, .. })` on every call.
- Confidence: certain
- Fix direction: Compare `remaining / 2 < self.min_split` (or `self.min_split.saturating_mul(2)`) in `SegmentTable::acquire`, and validate or clamp `min_split` consistently if an upper bound is intended.
- Gate check idea: Flag unchecked `2 * ...` or `* 2` comparisons against `u64` fields validated only with `> 0` or add a clippy/audit check for unguarded arithmetic on `DownloadOptions` fields.
