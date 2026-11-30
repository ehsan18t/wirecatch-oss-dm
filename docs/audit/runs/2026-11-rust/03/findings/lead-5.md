# lead-5 [P3] Constant::number in exported.rs is only called by unit tests

- Where: `crates/protocol/src/exported.rs`, `Constant::number`
- Scope: chunk
- Category: dead code
- Failure: `Constant::number` is never invoked by any `exported_consts!` block or generator entrypoint, only by `exported::tests`, widening dead generator surface.
- Evidence: noted by `verifier-3` while verifying `size-1`.
- Confidence: likely
- Fix direction: remove `Constant::number` and its unit-test-only callers if unused by any `exported_consts!` block.
- Gate check idea: none
