# lead-9 [P3] Hello::private_session and BrowserRoute::private_session print private session IDs in Debug

- Where: `crates/protocol/src/wire.rs`, `Hello::private_session`; `crates/protocol/src/extension.rs`, `BrowserRoute::private_session`
- Scope: chunk
- Category: wrong implementation
- Failure: `DownloadCheck` in `crates/protocol/src/shell.rs` hides `private_session` in `Debug` by printing only whether one is named (`private_session.is_some()`), whereas `Hello` (`wire.rs`) and `BrowserRoute` (`extension.rs`) derive `Debug` and print the raw `private_session` string when formatted with `{:?}`.
- Evidence: noted in `03/facts.md` ("Other leads from reading the chunk"); check `docs/DECISIONS.md` (D280.6, D82), `crates/server`, `crates/core`, and `crates/protocol` to determine whether `private_session` is sensitive/secret or whether hiding it in `DownloadCheck` was only incidental, and whether `Hello`/`BrowserRoute` leak anything in practice.
- Confidence: likely
- Fix direction: print `private_session.is_some()` (or redact) in `Debug` for `Hello` and `BrowserRoute` if private session IDs are considered private.
- Gate check idea: none
