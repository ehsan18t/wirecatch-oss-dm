# Step 02 Manifest: wirecatch-protocol A (the app's messages)

- Commit: `636bcd494`
- Crate: `wirecatch-protocol` (`crates/protocol`)
- Run dir: `docs/audit/runs/2026-11-rust`
- Step dir: `docs/audit/runs/2026-11-rust/02`

## Chunk files (7 files, 4,580 lines total)

| Path | Lines | Notes |
| --- | --- | --- |
| `crates/protocol/src/lib.rs` | 96 | Crate root, module exports, lints |
| `crates/protocol/src/app.rs` | 2,557 | Over 2,000 lines; read across multiple calls with zero skipped lines |
| `crates/protocol/src/desktop.rs` | 134 | Desktop-specific protocol types |
| `crates/protocol/src/rules.rs` | 122 | Rule matching types |
| `crates/protocol/src/proxy.rs` | 191 | Proxy settings and validation |
| `crates/protocol/src/languages.rs` | 952 | Mostly a data table; check lookup/validation logic, duplicates, and invariants rather than reviewing every table row manually |
| `crates/protocol/src/media_start.rs` | 528 | Media start types and validation |

## Incoming `QUEUE.md` items targeting `wirecatch-protocol`

None. All 3 open items from Step 01 target `wirecatch-streams` S2 (step 24), `wirecatch-core` C2 (step 28), and `wirecatch-core` C6 (step 32).

## Open `docs/ROADMAP.md` items to exclude

- After the first release: W6 (shared test support, CI, proposed gate checks backlog, GPUI view testing) and W15 (comment cleanup).
- Release setup placeholders: the four `TODO-PRODUCT-` values in `config/product.toml`.
- Platform/runtime items under "Not tested yet" (real package upgrade, RPM packaging, real update rehearsal, real installers, Linux certificates, real yt-dlp, real SOCKS4 server, full disk and real Ctrl+C, light theme coverage).
