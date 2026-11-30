# Step 03 brief: wirecatch-protocol B (framing and the extension's messages)

Commit `ea351c98c`. Sources: `docs/ENGINEERING.md`, `docs/DECISIONS.md`, `contracts/01.md`, `contracts/02.md`, and the callers in `crates/bridge`, `crates/server`, `crates/shell`, `crates/core`, `crates/ipc` and `extension/src/lib/native`.

## Expected behaviour per module

### `frame.rs`

- In: a byte stream (stdin of the bridge, a named pipe or Unix socket, a test duplex). Out: one JSON body per frame, a 4-byte little-endian `u32` length then that many bytes of UTF-8 JSON (D14).
- Limit: `MAX_FRAME_LEN` is 1 MiB (1,048,576 bytes), the same in both directions on every local connection (D14, D37.1). A body of exactly `MAX_FRAME_LEN` is allowed; one byte more is `FrameError::TooLarge`. `body_len` must refuse an oversized header before anything is allocated; `length_prefix` and `encode` must refuse to write one.
- A stream that ends before the first header byte is a clean end (`Ok(None)`); one that ends inside a header or a body is `UnexpectedEof` (`read_header`, `read_header_async`, `read_body`).
- What callers rely on:
  - The bridge (`crates/bridge/src/raw_frame.rs`) uses `read_header`, `read_header_async`, `body_len`, `length_prefix`, `encode` and `HEADER_LEN`, and keeps frames as raw bytes. On a browser frame over the limit it drains the body into a sink and reports `Incoming::Oversized`, so the stream stays in step and the session goes on (`read_blocking`); on the app side (`read_async`) an oversized frame is an error that ends the relay.
  - The server (`crates/server/src/lib.rs`) has its own buffered `FrameReader` built on `body_len`: an oversized frame is skipped by length and answered with an error (`Frame::TooLarge`, `too_large`), the connection stays open. It writes with `write_async` and decodes with `decode`.
  - The shell (`crates/shell/src/launch.rs`, `crates/shell/src/bridge.rs`) uses `write_async`, `read_async` (under `tokio::time::timeout_at`) and `read_body_async`; an oversized frame there ends that connection.
  - `crates/ipc` documents that a connection uses `frame::{read_async, write_async}`.
- After a malformed body (`FrameError::Json`) the stream is still in step, since the whole body was read; after `TooLarge` from `read_body`/`read_body_async` it is not (the body is unread), so a caller must close or skip by length itself.
- `read_header_async` and `read_body_async` keep partial progress in locals: dropping the future mid-frame (a `select!` or a timeout) loses bytes already read. `crates/shell/src/launch.rs` wraps `read_async` in `timeout_at` and then gives up on the connection; the server avoids the question with its own `FrameReader`.

### `wire.rs`

- In: one frame body as `Message` (internally tagged by `kind`: `request`, `response`, `event`). `Call` is adjacently tagged (`method`, `params`); `Outcome` (`status`, `value`), `Reply` and `Event` (`type`, `data`) likewise. Out: the same shapes the other way.
- Hostile input (from the extension through the bridge, from the CLI, from a second launch of the app): every message reaches the app as untrusted JSON, bounded only by `MAX_FRAME_LEN`. No field in `Hello`, `OpenLinks`, `NewDownload` and the other params carries its own length limit in the type; callers enforce them (`MAX_OPEN_LINKS`: the app keeps the first 20; `MAX_REQUESTS_IN_FLIGHT` = 64 per connection in the server).
- Version negotiation (D32, D280.5): the first request must be `hello`; `Hello::versions` turns `protocol_version` (oldest) and `max_protocol_version` (newest, missing means equal) into a `VersionRange`, refusing an empty range with `VersionError::Empty` (the server answers `invalid_request`). Any other first request gets `invalid_request` ("first message must be hello"). Version 1 apps read only `protocol_version`, so a client names its oldest there.
- Reading a request the app cannot decode whole: `RequestHead::read` gives the id and the `CallMethod` (unknown names become `CallMethod::Unknown` through `#[serde(other)]`), so the server answers `unsupported_call` for a method it lacks or one newer than the connection, and `invalid_request` for a known method with unreadable params; the connection stays open (D32.4). `id` must be a `u64`; a negative, string or missing id reads as no head. When nothing is readable the server answers with `UNKNOWN_REQUEST_ID` (0), which clients never use (the extension starts at 1 and skips 0).
- `Envelope::read` lets the bridge and the shell's fallback loop peek at `kind` and `id` without decoding the call, so frames relay byte for byte including fields this build does not know. `HelloHead::read` lets the bridge honour `start_app` (D25) in a hello it cannot read whole; a `start_app` that is not a boolean reads as no head, which the bridge takes as "may start".
- Timing values crossing the boundary: `BRIDGE_START_BUDGET_MS` (5 s, the extension adds 5 s for the app's hello answer, `extension/src/lib/native/timing.ts`), `NOTICE_ANSWER_WAIT_MS` (1 s, D65).
- `ProtocolError::message` is plain language safe to show; clients act only on `code`.

### `version.rs`

- `PROTOCOL_VERSION` = `MIN_PROTOCOL_VERSION` = 2 (D280.5 redefined version 2 as the oldest spoken). `VersionRange::agree` answers the newest shared version, or `PeerTooOld` / `PeerTooNew`, which the server turns into `unsupported_version` naming the side to update; the connection then closes (D32.2).
- `CallMethod::since`, `EventKind::since`, `ErrorCode::since` are exhaustive matches; `KNOWN` lists feed the generated `CALL_SINCE`, `EVENT_SINCE`, `ERROR_CODE_SINCE` (D32.3), typed so a missing name fails the TypeScript check.
- `Message::as_of(version)` is the one path every app message to a client passes through (server and the shell's fallback loop): drops events newer than the connection, maps newer error codes to the older equivalent. With `MIN_PROTOCOL_VERSION` = 2 every code exists in every spoken version, so `ErrorCode::older_equivalent` is the identity.
- The test `every_released_version_keeps_exactly_what_it_had` freezes released snapshots in `crates/protocol/released`; only versions from `MIN_PROTOCOL_VERSION` up are checked (D280.5).
- The extension (`extension/src/lib/native/versions.ts`) sends `protocol_version: MIN_PROTOCOL_VERSION, max_protocol_version: PROTOCOL_VERSION`, refuses a non-integer or out-of-range chosen version with a version-mismatch problem, and refuses locally a call newer than the connection with the same `unsupported_call` (D32.3).

### `extension.rs`

- In: `NewDownload` (with `Header`, `BrowserRoute`, `CookieJar`, `JarCookie`, `CookieRequest`, `MediaHint`), `WithdrawRequest`, `NoticeShown`, `NoticePressed`; and the settings types `ExtensionSettings` and `ExtensionSettingsPatch`, which no longer have TypeScript (D295) but are part of `AppSettings` and edited from the desktop and core. Out: `AddedDownload`, `WithdrawOutcome`, `BrowserNotice`, `NoticeId`.
- Secrets: `NewDownload::cookies`, `Header::value`, `JarCookie::value`, `BrowserRoute::observed_page`, `redirect_urls`, `page_redirect_urls` are `Secret`; the hand-written `Debug` of `NewDownload`, `CookieRequest` and `Header` hides cookies, header values of any header but `Referer` and `HEADERS_SAFE_FOR_ANY_SITE`, and sign-ins in addresses (IPB-11, D41, D40). On the wire they are plain strings, unchanged.
- `HEADERS_SAFE_FOR_ANY_SITE` (`accept`, `accept-language`) is the only set that may follow a download to another site (used by `crates/core/src/headers.rs` and `crates/records/src/origin.rs`).
- Site lists: `normalize_site` / `read_site` (the URL standard's host parser, IDNA, IPv4 and IPv6 forms, `xn--` labels validated, D68) and `normalize_file_type` are the Rust originals of TypeScript ports tested against `generated/fixtures.json` (D37.2). `ExtensionSettingsPatch::check_sites` refuses a list longer than `MAX_IGNORED_SITES` (1000) before reading any entry, and a site to keep that names no host; `ExtensionSettings::apply` is linear in the list lengths. `crates/settings/src/lib.rs` calls `check_sites` and enforces `MAX_SITE_CHARS` and `MAX_VIDEO_SITES` itself.
- New values of the enums inside messages (`ClientKind`, `MediaKind`, `CaptureSource`, `AddAction`, `WithdrawOutcome`, `NoticeKind`, `SameSite`) are breaking changes unless mapped for older connections (D32.6); new answer fields are optional in TypeScript (D210).
- Handover idempotence: a repeated `add_download` with the same `handover_id` is the same download; `withdraw_download` refers to it (D27). Every `AddAction` means the app has it and the browser copy goes (D145).

### `page_read.rs`

- Browser page reads for yt-dlp (D282). In from the browser: `PageReads` in `hello` (profile id), `PageReadPart` (body bytes in base64, at most `MAX_PAGE_READ_PART` = 512 KiB raw per part, under `MAX_FRAME_LEN` once in base64 and JSON), `PageReadAnswer` (status, headers, the address reached), `PageReadFailed`. Out to the browser: `PageRead` (method, `Secret` url, headers, base64 body at most `MAX_PAGE_READ_BODY` = 256 KiB), `PageReadCancelled`.
- Limits the app applies (D282.5): a part over 512 KiB, a status outside 200 to 599, or a header HTTP/1.1 cannot carry fails the read; a whole answer over `MAX_PAGE_READ_LEN` (32 MiB) fails as `TooLarge`; the app waits `PAGE_READ_TIMEOUT_MS` (15 s). An answer whose address is on the local network, or that has none, is refused (D282.3). The app sets `BrowserRoute::profile` from the connection's `PageReads::profile`, replacing what a client sends.
- The server takes page read answers in order, before other requests of the connection; from a connection without page reads they answer `Done` and do nothing.

### `shell.rs`

- Out to the extension (D280): `ShellConfig` and `OptionList`, each with a `Revision` (instance, counter) so a late answer never replaces a newer one; `OptionGroup::options` is raw JSON so the extension skips an option it cannot read; `PageOptions`; `CheckAnswer` (`take` with a `CookiePlan`, or `leave`). In from the extension: `SetOption` (`OptionChange::Set` or `Edit`), `InvokeAction`, `PageQuery` (host only), `DownloadCheck` (no cookies), `PrivateSessionEnded`.
- Limits: `MAX_OPTION_GROUPS`, `MAX_OPTIONS_PER_GROUP`, `MAX_OPTION_CHOICES`, `MAX_OPTION_TEXT_CHARS` are applied by the extension to what the app sends (it drops or cuts the rest); the app is trusted on that side. `CAPTURE_DEADLINE_MS` (12 s) bounds the whole capture from the browser's event to the app's `check_download` answer, starting the app included; past it the download stays in the browser and a later acceptance starts nothing (D280.3).
- `DownloadCheck`'s `Debug` hides sign-ins in its addresses and prints only whether a private session is named.

### `secret.rs` and `secrets.rs`

- `Secret`: serde transparent, `Debug` prints `"***"` (`HIDDEN`), no `Display`, read only through `expose`. `Link` and the crate-private `Address` / `OptionalAddress` print an address without its user name and password, and print `***` for text with an `@` that is not an address with a host.
- `secrets.rs` defines what a secret is for both redactions (the log's in `crates/logging`, the extension's diagnostics): `is_secret_name`, `names_a_password`, `looks_like_a_credential`, `is_service_key`, and the generated word lists, tested against the shared cases in `crates/test-support/data/redaction.json` (D40.10).

### `hosts.rs`

- `host_on_site`, `host_under_site`, `is_address`: case and trailing dots never matter, an IP address has no names under it, an empty site covers nothing. Tested against `packages/protocol/src/hosts.cases.json`, shared with the TypeScript port. Callers: `crates/queues`, `crates/sites` and others.

### `exported.rs`

- Test-only generator: `exported_consts!` declares public constants and, under `cfg(test)`, lists them; `write_typescript_constants` writes `constants.ts` and `write_typescript_fixtures` writes `fixtures.json` into `TS_RS_EXPORT_DIR`. Whole numbers outside `±(2^53 - 1)` fail the generator (JavaScript safe integers). Comment ends `*/` are escaped.

### `launch.rs`

- `BACKGROUND_FLAG` and the bridge's test variables (`ENDPOINT_VAR`, `LAUNCH_VAR`, `START_BUDGET_VAR`), read only by a bridge built with `test-overrides` (CLAUDE.md: never enabled in a build).

## What must hold after a failure

- Dropped connection: a clean end between frames is `Ok(None)`; a cut inside a frame is an error, never a half message. The server releases the connection's private-session claims however it returns (D280.6) and the extension rejects every pending request as disconnected and reconnects with backoff.
- Malformed frame: answered `invalid_request` with the request's id when `RequestHead::read` or `readable_id` finds one, else `UNKNOWN_REQUEST_ID`; the connection stays open after the first message. Before `hello` is agreed, any refusal is sent as the oldest version has it and the connection closes.
- Oversized frame: never allocated. The server and the bridge's browser side skip it by length and keep the connection; `frame::read_body`/`read_body_async` callers end the connection.
- Unknown message: an unknown `kind` is unreadable (no `#[serde(other)]` on `MessageKind`), an unknown method is `unsupported_call`, how the extension treats an unknown event type is outside this chunk (`unconfirmed`; the app never sends one newer than the connection, through `Message::as_of`).
- Unknown or impossible version: refused with `unsupported_version` or `invalid_request`, then closed; the extension shows a version mismatch naming the side to update.

## Decisions touching the chunk

- D5: settings live in the app; the extension edits them remotely (superseded in part by D61 and D280).
- D14: local connections, 4-byte little-endian length plus UTF-8 JSON, capped at 1 MiB, first call `hello`.
- D15: `wirecatch-protocol` is the single source of every type crossing a process boundary, TypeScript generated by `ts-rs` (amended by D295).
- D25: installed for every user; `Hello::start_app` keeps a closed app closed for wake checks and reconnects.
- D27: no browser download is lost or duplicated in a handover (`handover_id`, `withdraw_download`).
- D32: version ranges, `as_of`, `since` tables, `unsupported_call`, additive and breaking changes (amended by D280.5).
- D37: values and rules two processes agree on live in `crates/protocol` and are generated or ported (`normalize_site`, `normalize_file_type`, `MAX_IGNORED_SITES`, `MAX_SITE_CHARS`, `BRIDGE_START_BUDGET_MS`).
- D40: logging and redaction; D40.10 puts what a secret is in `secrets.rs`.
- D41: secrets never print (`Secret`, hand-written `Debug`), peer checks on the endpoint.
- D51: video sites the person adds (`video_sites`).
- D59 and D112: which cookies go with a capture (`CookieJar`, `CookieRequest`, `JarCookie`, `SameSite`).
- D61: the app keeps every setting; `ExtensionSettings` and the patch.
- D65, D97: notices in the browser (`BrowserNotice`, `NoticeShown`, `NoticePressed`, `NoticeWithdrawn`, `NOTICE_ANSWER_WAIT_MS`).
- D68: the site normalizer validates `xn--` labels.
- D82: private windows (`private_windows`, private sessions).
- D103: a second launch sends `open_links` as client kind `app`, at most `MAX_OPEN_LINKS`.
- D145: every `AddAction` means the browser copy goes.
- D210: a new answer field is optional in the generated type; the required fields test.
- D280: the app describes the extension (`ShellConfig`, `OptionList`, `check_download`, `CAPTURE_DEADLINE_MS`, private sessions, version 2 redefined).
- D282: browser page reads and their limits.
- D295: only what the extension reads has TypeScript.
- D32 note for this step: protocol version 1 freezes at the release; wire shapes are not findings for being frozen (manifest).

## Outside facts

- Chrome native messaging: each message is UTF-8 JSON preceded by a 32-bit length in native byte order; the largest message from the host is 1 MB, and the largest message to the host is 64 MiB (developer.chrome.com, "Native messaging", section "Native messaging protocol"). The 4 GB figure in the task applies to Firefox only.
- Firefox native messaging: unsigned 32-bit length in native byte order; at most 1 MB from the application, at most 4 GB to the application (MDN, "Native messaging", section "App side").
- Whether "1 MB" is 1,000,000 or 1,048,576 bytes, and whether exactly that size is allowed, is not stated in either page: `unconfirmed`. Chromium's `native_message_process_host.cc` is believed to use `kMaximumNativeMessageSize = 1024 * 1024` and refuse only larger messages, and Firefox's `NativeMessaging.sys.mjs` a `MAX_READ` of 1 MiB: `unconfirmed` (sources not read).
- Native byte order is little-endian on x86, x86-64 and ARM as Windows and Linux run them; `frame.rs` hard-codes little-endian, so a big-endian host would break (`unconfirmed` that no target is big-endian; the manifest's targets are Windows and Linux on x86-64 and ARM).
- serde (1.0.229 in `Cargo.lock`, serde.rs "Enum representations" and "Container attributes"):
  - `#[serde(tag = "kind")]` (internally tagged, `Message`) and `#[serde(tag, content)]` (adjacently tagged, `Call`, `Outcome`, `Reply`, `Event`) need serde's `alloc` feature; deserializing them buffers the input into serde's private `Content` (`serde-1.0.229/src/private/de.rs`), so a message is held twice while it is read, bounded by the frame cap.
  - Unknown fields are ignored for self-describing formats like JSON unless `#[serde(deny_unknown_fields)]`; the chunk's wire types do not deny them (relays and older peers rely on this, D32.5). `deny_unknown_fields` does not combine with `flatten` (`OptionSpec::extra` uses `flatten`, serialize only).
  - `#[serde(other)]` on a unit variant (`CallMethod::Unknown`) catches any other variant name; `MessageKind` and `EventKind` have none.
  - Derived struct deserializers refuse a duplicate field (`duplicate_field`, `serde_core-1.0.229/src/de/mod.rs`); how a duplicate `kind` key behaves through the internally tagged path is `unconfirmed`.
- serde_json 1.0.154: a recursion limit of 128 nested levels by default (`remaining_depth: 128`, `serde_json-1.0.154/src/de.rs`), so deep nesting inside a 1 MiB frame fails with an error rather than a stack overflow, unless `disable_recursion_limit` is called (the chunk never calls it). No `arbitrary_precision` feature is enabled in the workspace; a JSON number outside `u64`/`i64` or with a fraction fails to read into an integer field (confirmed by `a_hello_with_impossible_versions_is_refused`).
- JavaScript numbers are exact only between `-(2^53 - 1)` and `2^53 - 1` (`Number.MAX_SAFE_INTEGER`, MDN). Wire fields typed `u64` in Rust and `number` in TypeScript (`Message` ids, `Revision::counter`, `NoticeId`, `PageReadId`, sizes such as `size_hint`, `min_capture_size`, `stays_ms`) lose precision past that in the extension; `exported.rs` refuses a constant past it, but nothing refuses such a value at run time on the Rust side.
