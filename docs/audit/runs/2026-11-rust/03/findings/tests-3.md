# tests-3 [P3] Nothing checks that a full page read part fits in one frame

- Where: `crates/protocol/src/page_read.rs`, `MAX_PAGE_READ_PART`
- Scope: chunk
- Category: design
- Failure: the constant's doc states the invariant "under `MAX_FRAME_LEN` once in base64 and JSON", but no assertion or test holds it. Change: raise `MAX_PAGE_READ_PART` past about 786,000 bytes (3/4 of `MAX_FRAME_LEN`, less the ~110 bytes of the `page_read_part` request around it), for example to 800 KiB. Every Rust and TypeScript test passes (core's only test of the constant sends `MAX_PAGE_READ_PART + 1` bytes to check the refusal). The extension (`extension/src/lib/page-reads.ts`) cuts each answer body into parts of `MAX_PAGE_READ_PART` bytes and base64-encodes them, so a full part becomes a frame of about 1.09 MB; its client refuses any message over `MAX_FRAME_LEN` before sending (`extension/src/lib/native/client.ts`), and the bridge would refuse it too. Every page read whose answer is longer than one part fails, which includes ordinary video watch pages, whose HTML is commonly over 1 MB.
- Evidence: `page_read.rs` declares the constant with only the doc sentence; `frame.rs` has `MAX_FRAME_LEN = 1024 * 1024`; there is no `const _: () = assert!(...)` or test relating the two in `crates/protocol`, `crates/core/src/manager/page_reads.rs` (tests use `MAX_PAGE_READ_PART + 1` only) or the extension's tests (no test file names `MAX_PAGE_READ_PART` or `MAX_FRAME_LEN`). The same unenforced relation holds for `MAX_PAGE_READ_BODY` inside a `PageRead` event, with more margin.
- Confidence: certain
- Fix direction: add a compile-time assertion in `page_read.rs` that the base64 length of `MAX_PAGE_READ_PART` plus a fixed envelope allowance is at most `MAX_FRAME_LEN`, or a unit test that encodes a `Message::Request` carrying a `PageReadPart` of a full part with `u64::MAX` ids through `frame::encode` and expects `Ok`.
- Gate check idea: none
