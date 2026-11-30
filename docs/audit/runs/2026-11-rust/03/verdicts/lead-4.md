# lead-4: disproved

- Reason: `MAX_PAGE_READ_BODY` (`256 * 1024` bytes) in `crates/protocol/src/page_read.rs` encodes in base64 to `349,528` bytes, and `crates/media/src/ytdlp/guard.rs::read_head` bounds the request line and headers at `MAX_HEAD` (`64 * 1024` bytes), so any `Event::PageReadRequested` (`PageRead`) built by `crates/media/src/ytdlp/relay.rs::carry` fits comfortably inside `MAX_FRAME_LEN` (`1024 * 1024` bytes) in `crates/protocol/src/frame.rs`. No current input or state exceeds `MAX_FRAME_LEN`, so adding an assertion or test against a hypothetical future increase to `MAX_PAGE_READ_BODY` is speculative hardening with no concrete failure.
- Proof: Verified by reading `crates/protocol/src/page_read.rs`, `crates/protocol/src/frame.rs`, `crates/media/src/ytdlp/relay.rs`, and `crates/media/src/ytdlp/guard.rs`.
- Also here:
