# size-2 [P3] checkpoint::tests::half_then_hold duplicates TestServer::hold_bodies_after with a raw TcpListener server

- Where: `crates/engine/src/checkpoint.rs`, `tests::half_then_hold`
- Scope: chunk
- Category: duplicate
- Failure: `checkpoint::tests` implements a bespoke raw `TcpListener` HTTP server (`half_then_hold`) that manually reads request headers, writes a `200 OK` response with half of `len` bytes, and parks a detached `tokio::spawn` task on `std::future::pending`, duplicating `wirecatch_test_support::http::TestServer` (`TestServer::start` with `hold_bodies_after`) and violating `docs/ENGINEERING.md` section 3 ("Test servers and test helpers come from the shared test support, never a new copy"). What goes: `half_then_hold` and the raw socket imports `tokio::io::{AsyncReadExt, AsyncWriteExt}` and `tokio::net::TcpListener` (about 23 lines, replaced by `TestServer::start` and `hold_bodies_after`).
- Evidence: `crates/engine/src/checkpoint.rs` defines `tests::half_then_hold` using `TcpListener::bind`, `AsyncReadExt`, and `AsyncWriteExt`, used by `a_failed_checkpoint_flush_stops_the_run_with_the_rest_still_to_come`, `a_pause_whose_last_flush_fails_reports_the_failure`, and `a_download_whose_first_flush_failed_ends_at_once`. `crates/test-support/src/http.rs` already provides `TestServer::start` and `TestServer::hold_bodies_after` (used elsewhere in `crates/engine`, including `writer::tests`) to send `len / 2` bytes and hold the remaining body open. `cargo test -p wirecatch-engine --lib checkpoint::tests` passed 5 tests.
- Confidence: certain
- Fix direction: Replace `half_then_hold` with `TestServer::start(test_data(len), Config::default())` and `server.hold_bodies_after((len / 2) as u64)`, and remove the unused `TcpListener`, `AsyncReadExt`, and `AsyncWriteExt` imports.
- Gate check idea: Flag `TcpListener::bind` inside `crates/engine/src/` unit tests in review or a script check when `wirecatch_test_support::http::TestServer` covers the scenario.
