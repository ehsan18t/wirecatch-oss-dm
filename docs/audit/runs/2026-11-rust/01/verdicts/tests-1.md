# tests-1: confirmed

- Reason: `crates/engine/src/options.rs` (`DownloadOptions::validate`) accepts any `min_split > 0` with no upper bound, and `crates/engine/src/segment.rs` (`SegmentTable::acquire`) evaluates `remaining < 2 * self.min_split` using unchecked multiplication. When `min_split > u64::MAX / 2` on a splittable download, `SegmentTable::acquire` panics with integer overflow in debug/test builds; in release builds (where root `Cargo.toml` sets `panic = "abort"` without `overflow-checks = true`), `2 * (1u64 << 63)` wraps to `0`, making `remaining < 0` false even at `remaining == 0`, so `SegmentTable::acquire` pushes empty `[end, end)` segments while `crates/engine/src/worker.rs` (`worker::run` and `run_assignment`) repeatedly finishes empty assignments and calls `acquire` until OOM.
- Proof: `docs/audit/runs/2026-11-rust/01/proofs/tests-1.patch`, command `cargo test -p wirecatch-engine --lib segment::tests::large_min_split_does_not_overflow_when_checking_for_a_split -- --exact`, failing output:

```text
running 1 test
test segment::tests::large_min_split_does_not_overflow_when_checking_for_a_split ... FAILED

failures:

---- segment::tests::large_min_split_does_not_overflow_when_checking_for_a_split stdout ----

thread 'segment::tests::large_min_split_does_not_overflow_when_checking_for_a_split' (36540) panicked at crates\engine\src\segment.rs:120:24:
attempt to multiply with overflow
```

- Also here: none (other `min_split` uses in `crates/engine/src/segment.rs` and `crates/engine/src/download.rs` use `.max(1)` and `div_ceil`).
