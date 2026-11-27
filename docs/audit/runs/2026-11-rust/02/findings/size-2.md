# size-2 [P3] Dead `THEMES` constant in `crates/protocol/src/app.rs`

- Where: `crates/protocol/src/app.rs`, `THEMES`, `tests::accents_and_themes_are_snake_case_words`; `crates/protocol/src/exported.rs`, `enum_lists!`
- Scope: chunk
- Category: dead code
- Failure: `THEMES` has zero callers in any Rust binary or library outside `crates/protocol/src/app.rs` tests and `crates/protocol/src/exported.rs`, and zero callers in TypeScript, leaving roughly 12 lines of dead constant, test, and generated TypeScript definition in the codebase.
- Evidence: Searching the repository for `THEMES` shows `crates/desktop/src/main_window/settings/general.rs` defines its own `const THEMES: &[(Theme, &str)]` with UI labels and `crates/desktop/src/theme.rs` defines `const THEMES: &str` for `assets/theme.json`, while `wirecatch_protocol::app::THEMES` is referenced only in `crates/protocol/src/app.rs` (`THEMES` definition and `tests::accents_and_themes_are_snake_case_words`) and `packages/protocol/src/generated/constants.ts`.
- Confidence: certain
- Fix direction: Remove `THEMES` from `exported_consts!` in `crates/protocol/src/app.rs`, remove `Theme` from `enum_lists!` in `crates/protocol/src/exported.rs`, simplify `tests::accents_and_themes_are_snake_case_words`, and regenerate `packages/protocol`.
- Gate check idea: Run a workspace-wide unused-public-item check (or `cargo-udeps` / cross-crate symbol graph) on `wirecatch-protocol` constants.
