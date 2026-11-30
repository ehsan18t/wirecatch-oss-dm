# size-2: confirmed

- Reason: `MAX_OPEN_LINKS` in `crates/protocol/src/wire.rs` and `MAX_PAGE_READ_BODY` in `crates/protocol/src/page_read.rs` are declared inside `exported_consts!`, so `exported::tests::write_typescript_constants` writes both into `packages/protocol/src/generated/constants.ts` and `packages/protocol/src/index.ts` re-exports them. Searching `extension/` and `packages/` finds zero non-generated imports or reads of either constant (`MAX_OPEN_LINKS` is read only in `crates/core/src/manager/mod.rs`, `crates/core/tests/manager/protocol.rs`, and `crates/shell/src/launch.rs`; `MAX_PAGE_READ_BODY` is read only in `crates/media/src/ytdlp/relay.rs`), violating D295.1.
- Proof: P3 dead TypeScript exports; no failing runtime test applies, verified by reading `packages/protocol/src/generated/constants.ts` and `extension/src/lib/page-reads.ts` and searching `MAX_OPEN_LINKS` and `MAX_PAGE_READ_BODY` across `crates/`, `extension/`, `packages/`, and `scripts/`.
- Also here:
