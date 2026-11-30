# lead-8 [P3] shell Launch and protocol app UiEvent::LinksRequested derive Debug over raw URL Strings

- Where: `crates/shell/src/launch.rs`, `Launch::links`; `crates/protocol/src/app.rs`, `UiEvent::LinksRequested`
- Scope: outside (`wirecatch-shell`, and Step 02 `crates/protocol/src/app.rs`)
- Category: wrong implementation
- Failure: `Launch` in `crates/shell/src/launch.rs` and `UiEvent::LinksRequested` in `crates/protocol/src/app.rs` hold second-launch URLs as `Vec<String>` with `#[derive(Debug)]`, so formatting them with `{:?}` prints URL sign-ins (`user:password@`) in clear text.
- Evidence: noted by `verifier-1` under `Also here` while verifying `lead-1`.
- Confidence: likely
- Fix direction: use `Link` (or a redacting `Debug`) for `Launch::links` and `UiEvent::LinksRequested`, and check if any production code formats them with `{:?}`.
- Gate check idea: none
