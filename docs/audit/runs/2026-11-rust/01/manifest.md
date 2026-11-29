# Step 01 manifest: `wirecatch-engine` E2 (disk and resume, pilot)

Commit: `0355286b6`

Working tree note: `git status --short` shows only untracked `docs/audit/runs/` and no product code changes.

## Chunk files (3,865 total lines, 3,574 non-blank)

- `crates/engine/src/storage.rs` (855 total, 788 non-blank)
- `crates/engine/src/state.rs` (370 total, 343 non-blank)
- `crates/engine/src/checkpoint.rs` (439 total, 412 non-blank)
- `crates/engine/src/segment.rs` (425 total, 382 non-blank)
- `crates/engine/src/segment/proptests.rs` (350 total, 327 non-blank)
- `crates/engine/src/writer.rs` (247 total, 226 non-blank)
- `crates/engine/src/target.rs` (804 total, 756 non-blank)
- `crates/engine/src/progress.rs` (204 total, 180 non-blank)
- `crates/engine/tests/expired_target.rs` (171 total, 160 non-blank)

## Prior contracts

None. Step 01 is the first step in the Rust audit order.

## Incoming `QUEUE.md` items

None. `docs/audit/runs/2026-11-rust/QUEUE.md` does not exist yet.

## Open `docs/ROADMAP.md` items not to file as findings

- Full disk and real Ctrl+C are noted under "Not tested yet" as covered only by unit tests (do not report merely that they are unit-tested; still report any real bug in full-disk or cancellation handling).
- W6 backlog of proposed gate checks and shared test support (do not file missing general gate checks as defects, though gate check ideas in findings are welcome).
- W15 comment cleanup ("comments only where they earn their place"): do not file comment style or comment density issues.

## Precomputed facts

`none`. `researcher` should run the facts-first tools (`cargo llvm-cov`, `jscpd`, unused public item checks, and targeted `cargo-mutants` on 1 to 2 highest-risk files) and write `docs/audit/runs/2026-11-rust/01/facts.md`.
