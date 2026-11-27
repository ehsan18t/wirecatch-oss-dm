# size-2: confirmed

- Reason: `crates/engine/src/checkpoint.rs` (`tests::half_then_hold`) binds a raw `tokio::net::TcpListener`, spawns a task that manually reads request headers, writes a `200 OK` response with `len / 2` bytes, and parks on `std::future::pending`. This duplicates `wirecatch_test_support::http::TestServer` (`TestServer::start` with `Config::default()` and `TestServer::hold_bodies_after((len / 2) as u64)`) in violation of `docs/ENGINEERING.md` section 3.
- Proof: P3 finding verified by inspecting `crates/engine/src/checkpoint.rs` (`tests::half_then_hold` and its three callers) and `crates/test-support/src/http.rs` (`TestServer::start`, `TestServer::hold_bodies_after`), and running `cargo test -p wirecatch-engine --lib checkpoint::tests` (5 passed).
- Also here: none (checked `crates/engine/src/` for other `TcpListener::bind` calls).
