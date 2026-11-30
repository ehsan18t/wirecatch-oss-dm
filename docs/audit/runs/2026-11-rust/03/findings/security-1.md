# security-1 [P2] PageRead::body and PageReadPart::bytes print unredacted base64 payloads in Debug

- Where: `crates/protocol/src/page_read.rs`, `PageRead` (`body` field) and `PageReadPart` (`bytes` field)
- Scope: chunk
- Category: wrong implementation
- Failure: Formatting `PageRead`, `PageReadPart`, `Event::PageReadRequested`, `Call::PageReadPart`, or `Message` with `Debug` (for example in panic messages, failed assertions, or debug logs) prints the full base64-encoded `body` (up to `MAX_PAGE_READ_BODY`, 256 KiB of POST request data such as login forms or auth tokens) and `bytes` (up to `MAX_PAGE_READ_PART`, 512 KiB per frame of authenticated browser response data). Because these fields are base64-encoded (`cGFzc3dvcmQ9c2VjcmV0` for `password=secret`), `wirecatch_logging::redact::text_for_log` cannot recognize or redact secrets inside them either.
- Evidence: `crates/protocol/src/page_read.rs` wraps `PageRead::url` in `Secret` and `PageRead::headers` in `Vec<Header>` so `Debug` hides credentials per D41.7 and `crates/protocol/src/secret.rs`, yet leaves `PageRead::body: Option<String>` and `PageReadPart::bytes: String` as plain `String` inside `#[derive(Debug)]` structs. `crates/logging/src/redact.rs` (`text_for_log`) only scans plain-text links, JWTs starting with `eyJ`, `KEY_PREFIXES`, and named secret pairs, so base64 payloads pass through unredacted. Focused check: `cargo test -p wirecatch-protocol --features tokio` (149 passed) and `cargo clippy -p wirecatch-protocol --all-targets --features tokio -- -D warnings` (passed).
- Confidence: certain
- Fix direction: Change `PageRead::body` to `Option<Secret>` with `#[ts(as = "Option<String>", optional)]` and `PageReadPart::bytes` to `Secret` with `#[ts(as = "String")]` (or implement custom `Debug` on both structs printing `HIDDEN`), keeping the JSON wire shape and generated TypeScript identical.
- Gate check idea: none
