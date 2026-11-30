# lead-4 [P3] Nothing checks that MAX_PAGE_READ_BODY fits in one frame

- Where: `crates/protocol/src/page_read.rs`, `MAX_PAGE_READ_BODY`
- Scope: chunk
- Category: design
- Failure: `MAX_PAGE_READ_BODY` (`256 * 1024`) has no compile-time assertion or test verifying that a full `Event::PageReadRequested` with base64-encoded body fits under `MAX_FRAME_LEN`.
- Evidence: noted by `verifier-2` while verifying `tests-3`.
- Confidence: likely
- Fix direction: add a compile-time assertion or test verifying a full `MAX_PAGE_READ_BODY` `Event::PageReadRequested` encodes within `MAX_FRAME_LEN`.
- Gate check idea: none
