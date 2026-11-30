# size-2 [P3] MAX_OPEN_LINKS and MAX_PAGE_READ_BODY have TypeScript nothing reads

- Where: `crates/protocol/src/wire.rs`, `MAX_OPEN_LINKS`; `crates/protocol/src/page_read.rs`, `MAX_PAGE_READ_BODY`
- Scope: chunk
- Category: dead code
- Failure: both are declared in `exported_consts!`, so `pnpm protocol:generate` writes them into `packages/protocol/src/generated/constants.ts` and the package exports them, but no TypeScript reads either: only Rust does (`wirecatch-core` and `wirecatch-shell` for the links, `wirecatch-media`'s relay for the body). D295 says only what the extension reads has TypeScript. Cost: two generated exports with their doc comments, and a reader of `constants.ts` is told the extension depends on limits it never checks.
- Evidence: `git grep -nw MAX_OPEN_LINKS` and `git grep -nw MAX_PAGE_READ_BODY` outside `packages/protocol/src/generated` find only `crates/core/src/manager/mod.rs`, `crates/core/tests/manager/protocol.rs`, `crates/shell/src/launch.rs`, `crates/media/src/ytdlp/relay.rs`, the defining files and docs; nothing under `extension/` or `packages/`. Every other constant in the chunk's `exported_consts!` blocks has a TypeScript reader. `EVENT_SINCE` and `ERROR_CODE_SINCE` also have no reader but D32.3 keeps them as a type check of the `KNOWN` lists, so they are not counted here.
- Confidence: certain
- Fix direction: move both out of `exported_consts!` into plain `pub const`s and regenerate.
- Gate check idea: a protocol generate step that fails when a name in `constants.ts` is imported by no file under `extension/` or `packages/` outside `generated/` (with an allow list for D32.3's tables).
