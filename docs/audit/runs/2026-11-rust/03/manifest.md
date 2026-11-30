# Step 03 manifest: wirecatch-protocol B (framing and the extension's messages)

- Step: 3 in `docs/audit/rust-audit-order.md`
- Crate: `wirecatch-protocol`
- Commit: `ea351c98c`

## The chunk

| File                               | Lines |
| ---------------------------------- | ----- |
| `crates/protocol/src/wire.rs`      | 955   |
| `crates/protocol/src/frame.rs`     | 347   |
| `crates/protocol/src/extension.rs` | 1175  |
| `crates/protocol/src/page_read.rs` | 97    |
| `crates/protocol/src/shell.rs`     | 467   |
| `crates/protocol/src/version.rs`   | 701   |
| `crates/protocol/src/secret.rs`    | 156   |
| `crates/protocol/src/secrets.rs`   | 254   |
| `crates/protocol/src/hosts.rs`     | 97    |
| `crates/protocol/src/exported.rs`  | 453   |
| `crates/protocol/src/launch.rs`    | 13    |

Total: 4,715 lines.

## Read first

- `docs/audit/runs/2026-11-rust/contracts/01.md` and `contracts/02.md`: what steps 01 and 02 promise.
- `docs/ENGINEERING.md`, `docs/DECISIONS.md` (search by module and topic), `docs/audit/AUDIT-PLAN.md`.

## Incoming queue items

None target this step. `02-11` (dead TypeScript of `ExtensionSettings`, `ExtensionSettingsPatch` and the extension site limits) was fixed in step 02 (D295).

## Open roadmap items not to report

- Protocol version 1 freezes at the release (D32): wire shapes are not findings for being frozen.
- HTTP/3 is experimental (A7).

## Facts

No precomputed facts. The researcher runs the facts-first tools, building into a folder under `%TEMP%` on `C:` (`CARGO_TARGET_DIR`), since drive `D:` has under 1 GB free.

## Untrusted input

Every message the extension or the bridge sends crosses into the app through `wire.rs`, `frame.rs`, `extension.rs`, `page_read.rs` and `shell.rs`: treat it as hostile (size limits, framing, versions, secrets in logs).
