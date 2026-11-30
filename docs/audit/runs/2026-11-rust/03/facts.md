# Step 03 facts: wirecatch-protocol B (framing and the extension's messages)

Commit `ea351c98c`. Every build ran with `CARGO_TARGET_DIR` under `%TEMP%` on `C:` except the plain baseline test. These are leads for the reviewer, not findings.

## Tools

| Tool                                  | Version             | Ran                                                                         |
| ------------------------------------- | ------------------- | --------------------------------------------------------------------------- |
| `cargo test -p wirecatch-protocol`    | workspace toolchain | yes                                                                         |
| `cargo llvm-cov`                      | 0.8.7               | yes, without and with `--features tokio`                                    |
| `npx jscpd@4`                         | 4.x                 | yes                                                                         |
| `cargo clippy ... -W unreachable_pub` | workspace toolchain | yes, with `--features tokio`                                                |
| `cargo mutants`                       | 27.1.0              | yes, `frame.rs` and `version.rs`, `--features tokio --timeout 120 --jobs 2` |

No tool was missing or skipped.

## Baseline

- `cargo test -p wirecatch-protocol`: 147 passed, 0 failed, 0 ignored (lib tests); doc tests 0.
- The crate's own `tokio` feature is off in a plain `-p` run, so `read_header_async`, `read_body_async`, `read_async`, `write_async` and their two tests (`async_round_trip_over_a_duplex_stream`, `a_header_cut_short_is_an_error_when_reading_async_too`) are not compiled. With `--features tokio`: 149 passed. The gate runs `cargo test --workspace`, where feature unification turns `tokio` on (bridge, core, server, shell and others ask for it), so CI does run them.

## Coverage

`cargo llvm-cov -p wirecatch-protocol --features tokio --tests --show-missing-lines`. Whole crate: 95.10% of lines (3,308 lines, 162 missed). Chunk files:

| File                        | Lines                                      | Missed | Cover                                                |
| --------------------------- | ------------------------------------------ | ------ | ---------------------------------------------------- |
| `wire.rs`                   | 373                                        | 9      | 97.59%                                               |
| `frame.rs`                  | 179                                        | 4      | 97.77% (106 lines, 2 missed, 98.11% without `tokio`) |
| `extension.rs`              | 566                                        | 10     | 98.23%                                               |
| `shell.rs`                  | 118                                        | 14     | 88.14%                                               |
| `version.rs`                | 347                                        | 44     | 87.32%                                               |
| `secret.rs`                 | 70                                         | 7      | 90.00%                                               |
| `secrets.rs`                | 101                                        | 0      | 100%                                                 |
| `hosts.rs`                  | 54                                         | 0      | 100%                                                 |
| `exported.rs`               | 276                                        | 9      | 96.74%                                               |
| `page_read.rs`, `launch.rs` | no code regions (types and constants only) |        |                                                      |

Uncovered regions worth a look:

- `frame.rs`: the `io::ErrorKind::Interrupted` retry arm in `read_header` and in `read_header_async`; no test reader ever returns `Interrupted`.
- `version.rs`:
  - `VersionRange::oldest` and `VersionRange::newest` are never called by the crate's tests (the server and the shell call them).
  - The recursive branch of `ErrorCode::as_of` (`older.as_of(version)`) never runs: `older_equivalent` is the identity, so `older == self` always holds.
  - In `every_released_version_keeps_exactly_what_it_had`, the whole loop body (and the helpers `quoted_after`, `names_in`, `call_since`) never runs: `RELEASED` holds only version 1 and the loop keeps versions `>= MIN_PROTOCOL_VERSION` (2). The test passes without checking anything.
  - In `every_newer_error_code_has_an_older_equivalent`, the `code.since() > MIN_PROTOCOL_VERSION` branch never runs, since every code's `since` is at most 2; only the `as_of` loop checks anything.
- `wire.rs`: `Event::kind` for every variant but `QueuesChanged`, and `Display for ProtocolError`.
- `extension.rs`: the hand-written `Debug for CookieRequest` (its address redaction) is never exercised.
- `shell.rs`: the hand-written `Debug for DownloadCheck` (address redaction, private session printed as a boolean) is never exercised.
- `secret.rs`: `From<String> for Secret`, `From<String> for Link`, and the fallback in `Address::fmt` when `set_username` or `set_password` fails (commented as unreachable).
- `exported.rs`: `impl Exported for &str` (no exported constant is a `&str`), and the panic in `Constant::json_naming` for a value that is not an object.

## Duplicates

`npx --yes jscpd@4 crates/protocol/src crates/bridge/src crates/server/src crates/ipc/src extension/src/lib/native`: 36 files, 7 clones, 59 duplicated lines (0.47%). One touches the chunk:

- `frame.rs`: `read_header` and `read_header_async` share their read loop (14 lines); the step logic is already factored into `header_progress`, and the rest differs only by `.await`.

Not a token clone, but the same job done three times (found while reading callers): reading a frame and handling an oversized one is written in `frame.rs` (`read_body`, `read_body_async`), in `crates/bridge/src/raw_frame.rs` (`read_blocking`, `read_async`, `RawFrame::with_header`, with drain-and-continue for an oversized browser frame) and in `crates/server/src/lib.rs` (`FrameReader::take_frame`, which skips an oversized body by length). Each picks its own policy for `TooLarge`.

The other clones are outside the chunk (`crates/bridge/src/app.rs` three times, `crates/ipc/src/unix.rs`, `crates/protocol/src/media_start.rs` twice).

## Unused public items

`cargo clippy -p wirecatch-protocol --all-targets --features tokio -- -W unreachable_pub`: no warnings (every module is `pub`).

Workspace search (`crates/` outside `crates/protocol`, `extension/`, `packages/` without `packages/protocol/src/generated`, `scripts/`) for each of the chunk's 172 public items; ambiguous names (`read`, `write`, `new`, `since`, `as_of`, `oldest`) searched by qualified path. Items with no caller outside the crate's tests or generated code:

- `frame::read`, `frame::write`, `frame::read_body` (the blocking whole-frame functions): no caller outside `crates/protocol` tests. The bridge builds its own blocking read on `read_header`; everything else is async. (`read_body_async` is used by `crates/shell/src/bridge.rs`.)
- `extension::normalize_sites`: used only inside `extension.rs` (`ExtensionSettings::apply`).
- `wire::EventKind` and the three `KNOWN` lists (`CallMethod::KNOWN`, `EventKind::KNOWN`, `ErrorCode::KNOWN`): used only inside the crate (version tests and the generator of `CALL_SINCE`, `EVENT_SINCE`, `ERROR_CODE_SINCE`).
- `shell::kinds::ACTION` and `shell::kinds::NOTE`: no Rust caller (core never builds such an option); the extension reads the names from the generated `OPTION_KINDS`.
- `extension::WithdrawRequest`: named only in Rust tests; the server reads it through `Call::WithdrawDownload` without naming the type. A wire type, so expected.
- Constants with only TypeScript callers (expected for generated values): `MAX_DOWNLOAD_REDIRECTS`, `MAX_OPTION_GROUPS`, `MAX_OPTIONS_PER_GROUP`, `MAX_OPTION_CHOICES`, `MAX_OPTION_TEXT_CHARS`, `CAPTURE_DEADLINE_MS`, `BROWSER_ROWS`, `SECRET_WORDS`, `SECRET_ENDINGS`, `PASSWORD_WORDS`, `CREDENTIAL_MIN_CHARS`, `KEY_PREFIXES`, `KEY_MIN_REST`. The app does not hold its own option lists to the `MAX_OPTION_*` limits; the extension cuts what is past them.

Related stale text found on the way:

- `extension::apply_cases` is documented as written by `pnpm protocol:generate` "for the TypeScript port to be tested against", but `exported.rs` (`write_typescript_fixtures`) writes only `normalize_site` and `normalize_file_type`, and `packages/protocol/src/extension-settings.ts` no longer ports `ExtensionSettings::apply` (D295). `apply_cases` now only feeds one Rust test. D37.2 still names `ExtensionSettings::apply` as ported.

## Mutation testing

`cargo mutants -p wirecatch-protocol --features tokio --file crates/protocol/src/frame.rs --file crates/protocol/src/version.rs --timeout 120 --jobs 2`, about 12 minutes. 84 mutants: 56 caught, 21 missed, 0 timeouts, 7 unviable.

Missed in `frame.rs`:

- `body_len`: `>` replaced with `>=`. No test reads a header of exactly `MAX_FRAME_LEN`, so refusing the largest allowed frame would pass (`length_prefix` is tested at the limit, `body_len` is not).
- `read_header` and `read_header_async`: the `Interrupted` match guard replaced with `true`, with `false`, and `==` with `!=` (six mutants). No test reader returns `Interrupted` or any other error.

Missed in `version.rs`:

- `VersionRange::oldest` and `VersionRange::newest` replaced with 0 and with 1 (four mutants): never called by the crate's tests.
- `CallMethod::is_in` replaced with `false`, and `<=` with `>`: the only test asserts `CallMethod::Unknown.is_in(u32::MAX)` is false.
- `EventKind::since` replaced with 1, and `Event::since` replaced with 1: no test checks that a version 2 event is held back from an older connection.
- `Message::as_of`: `>` replaced with `>=`. The test checks versions 0 and `MIN_PROTOCOL_VERSION` with a version 1 event, never a version equal to the event's own.
- `ErrorCode::since` replaced with 0 and with 1: both version tests that should catch this have bodies that never run (see Coverage).
- `ErrorCode::as_of`: `||` replaced with `&&`, `<=` with `>`, `==` with `!=`. Equivalent for every version this build speaks, because `older_equivalent` is the identity; for a version below `since` the `&&` and `!=` mutants recurse without end (stack overflow), which no test reaches since the test loops only over `MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION`.

Unviable (did not compile): `Default::default()` replacements of `decode`, `header_progress`, `read`, `read_async`, `Message::as_of`, `ErrorCode::older_equivalent`, `ErrorCode::as_of`.

The other files of the chunk were not mutated (time cap); `wire.rs` (`RequestHead::read`, `HelloHead::read`, `Envelope::read`, `Hello::versions`) and `extension.rs` (`host_of`, `check_sites`, `Header::may_carry_sign_in`) are the next candidates.

## Other leads from reading the chunk

- `Debug` of wire types that derive it and may carry personal or secret data: `PageRead::body` (a POST body in base64, may hold a login form), `PageReadPart::bytes` (up to about 700 KB of page content), `OpenLinks::links` (plain `String`, may hold `ftp://user:password@`, unlike `Link`), `Hello::private_session` and `BrowserRoute::private_session` (the private session id, D280.6). Whether any of these is ever logged was not checked.
- `ExtensionSettingsPatch::check_sites` bounds only the three ignored-site lists; `video_sites` and `capture_extensions` are checked elsewhere (`crates/settings/src/lib.rs` for `MAX_VIDEO_SITES`), or not at all for `capture_extensions`.
- Wire integers typed `u64` with TypeScript `number` (`Message` ids, `Revision::counter`, `NoticeId`, `PageReadId`, sizes): nothing on the Rust side refuses a value past `2^53 - 1` that the extension cannot read exactly.
- `frame.rs` module doc says browsers use "native byte order, which is little-endian on x86 and ARM", and `MAX_FRAME_LEN` doc says "Browsers refuse messages from a native host larger than 1 MiB"; Chrome's documentation says 1 MB from the host and 64 MiB to it (see the brief).

## Additional mutation and clippy-linux facts

- `node scripts/gate.mjs clippy-linux`: passed (`Gate passed: clippy-linux`) on this Windows host. It linted `wirecatch-test-support`, `wirecatch-product`, `wirecatch-protocol`, `wirecatch-bridge`, `wirecatch-ipc`, `wirecatch-logging`, `wirecatch-media-formats`, `wirecatch-records`, `wirecatch-queues`, and `wirecatch-updates` for `x86_64-unknown-linux-gnu` (`--all-targets --locked --features wirecatch-bridge/test-overrides -- -D warnings`, plus `wirecatch-bridge` without `test-overrides`). Fifteen crates whose dependencies build native code for Linux (`cc`, `pkg-config`) were left to Linux CI.
- `cargo mutants -p wirecatch-protocol --features tokio --file crates/protocol/src/wire.rs --file crates/protocol/src/extension.rs --file crates/protocol/src/secrets.rs --file crates/protocol/src/secret.rs --file crates/protocol/src/exported.rs --timeout 145 --jobs 2` (run with `CARGO_TARGET_DIR` and `--output` under `%TEMP%`, both cleaned after summarizing): 116 mutants tested in 16 minutes: 100 caught, 7 missed, 4 timeouts, 5 unviable.
  - Per-file counts: `extension.rs` 43 total (43 caught, 0 missed, 0 timeouts, 0 unviable); `secret.rs` 18 total (14 caught, 4 missed, 0 timeouts, 0 unviable); `secrets.rs` 39 total (33 caught, 2 missed, 4 timeouts, 0 unviable); `wire.rs` 16 total (10 caught, 1 missed, 0 timeouts, 5 unviable); `exported.rs` 0 mutants generated (holds only `exported_consts!` macro and `#[cfg(test)]` items).
  - Missed in `secret.rs` (4): `From<String> for Secret::from`, `From<&str> for Secret::from`, `From<String> for Link::from`, and `From<&str> for Link::from` replaced with `Default::default()`.
  - Missed in `secrets.rs` (2): in `segments`, `bytes.get(end - 1)` mutated by replacing `-` with `+` and with `/`.
  - Missed in `wire.rs` (1): `Display for ProtocolError::fmt` replaced with `Ok(Default::default())`.
  - Timeouts in `secrets.rs` (4, hit 145s test timeout): in `segments`, `start += 1` replaced with `start *= 1`, `end += 1` replaced with `end *= 1`, and `start >= bytes.len()` replaced with `start < bytes.len()`; plus `ends_with_ignoring_case` replaced with `true`.
  - Unviable in `wire.rs` (5, did not compile): `Default::default()`, `Some(Default::default())`, or `Ok(Default::default())` replacements of `Call::method`, `RequestHead::read`, `HelloHead::read`, `Event::kind`, and `Hello::versions`.
