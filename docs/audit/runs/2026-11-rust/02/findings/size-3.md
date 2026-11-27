# size-3 [P3] Dead `Reveal::browser_settings` constructor, `Reveal::browser_settings` field, and `Question::id` method

- Where: `crates/protocol/src/desktop.rs`, `Reveal`, `Reveal::browser_settings`; `crates/protocol/src/app.rs`, `Question::id`
- Scope: chunk
- Category: dead code
- Failure: `Reveal::browser_settings()` is never called anywhere in the workspace, `Reveal.browser_settings` is never set to `true` by any caller (with `crates/desktop/src/main_window/mod.rs` keeping a dead branch `if reveal.browser_settings` while browser settings are opened solely via `UiEvent::BrowserSettingsRequested`), and `Question::id(&self)` is never called outside a unit test in `crates/protocol/src/app.rs`, leaving roughly 35 lines of dead code and dead branch logic across `protocol`, `shell`, and `desktop`.
- Evidence: `cargo llvm-cov -p wirecatch-protocol --tests --show-missing-lines` reports 0% coverage on `Reveal::browser_settings` and on 5 of 6 match arms of `Question::id`. Searching all crates for `Reveal::browser_settings` finds zero callers, searching for `browser_settings` shows every `Reveal` construction (`Reveal::details`, `Reveal::proxy_settings`, and the three literals in `crates/shell/src/notifications.rs`) sets `browser_settings: false` while `crates/desktop/src/main_window/mod.rs` handles `UiEvent::BrowserSettingsRequested` separately, and searching for `.id()` across `crates/desktop`, `crates/shell`, and `crates/core` finds zero calls to `Question::id` (all callers match `Question` variants directly and read the inner struct's `.id` field).
- Confidence: certain
- Fix direction: Remove `Reveal::browser_settings()`, the `Reveal::browser_settings` field (and the dead branch in `crates/desktop/src/main_window/mod.rs` and false literals in `crates/shell/src/notifications.rs`), and remove `Question::id` (or call it where `Question`'s id is extracted) along with its `reading.id()` assertion in `crates/protocol/src/app.rs`.
- Gate check idea: none
