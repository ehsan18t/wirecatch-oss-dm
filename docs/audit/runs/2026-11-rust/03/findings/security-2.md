# security-2 [P3] OpenLinks::links prints URL passwords in Debug

- Where: `crates/protocol/src/wire.rs`, `OpenLinks` (`links` field)
- Scope: chunk
- Category: wrong implementation
- Failure: Constructing `OpenLinks { links: vec!["ftp://user:secret@files.example/a.zip".into()] }` (accepted from command-line arguments by `crates/shell/src/launch.rs` `links_from_args`) and formatting `OpenLinks`, `Call::OpenLinks`, or `Message::Request` with `Debug` prints `"ftp://user:secret@files.example/a.zip"` with the password in clear text, unlike `Link` in `crates/protocol/src/secret.rs` or `NewDownload::url` in `crates/protocol/src/extension.rs`.
- Evidence: `crates/protocol/src/wire.rs` derives `Debug` on `OpenLinks` with `pub links: Vec<String>`, while `crates/shell/src/launch.rs` (`is_launch_link`) accepts `ftp://` and `ftpes://` URLs with embedded credentials and `crates/protocol/src/secret.rs` defines `Link` specifically so user-provided URLs never print passwords under `Debug` (D41.7). Although `crates/logging/src/redact.rs` (`text_for_log`) masks link credentials in log lines, any raw `Debug` formatting outside the logger prints the password. Focused check: `cargo test -p wirecatch-protocol --features tokio` (149 passed) and `cargo clippy -p wirecatch-protocol --all-targets --features tokio -- -D warnings` (passed).
- Confidence: certain
- Fix direction: Change `OpenLinks::links` to `Vec<Link>` with `#[ts(as = "Vec<String>")]` (or implement `Debug` for `OpenLinks` using `Address` from `crates/protocol/src/secret.rs`), keeping the JSON wire shape and generated TypeScript unchanged.
- Gate check idea: none
