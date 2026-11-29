# lead-3 [P3] `ExtensionSettings` and `ExtensionSettingsPatch` keep `#[ts(export)]` despite zero TS/JS callers after D280

- Where: `crates/protocol/src/extension.rs`, `ExtensionSettings`, `ExtensionSettingsPatch`
- Scope: outside (`wirecatch-protocol` Step 03)
- Category: dead code
- Failure: `ExtensionSettings` and `ExtensionSettingsPatch` in `crates/protocol/src/extension.rs` still derive `TS` and `#[ts(export)]`, generating `ExtensionSettings.ts`, `ExtensionSettingsPatch.ts`, and `isExtensionSettings` / `isExtensionSettingsPatch` validators in `packages/protocol/src/generated/` even though D280 replaced typed extension settings on the extension boundary with `ShellConfig` and `OptionList`.
- Evidence: Reported in `verdicts/size-1.md` (`Also here`). Check whether `ExtensionSettings`, `ExtensionSettingsPatch`, `isExtensionSettings`, or `isExtensionSettingsPatch` have any non-generated TS/JS callers in `extension/`, `packages/`, or `scripts/`, and whether `crates/protocol/src/wire.rs` still references them.
- Confidence: likely
- Fix direction: Remove `TS` and `#[ts(export)]` from `ExtensionSettings` and `ExtensionSettingsPatch` in Step 03 (`crates/protocol/src/extension.rs`) if unused in TS, keeping Rust serde derives for `AppSettings`.
- Gate check idea: none
