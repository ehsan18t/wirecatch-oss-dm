# lead-1 [P2] PartLock::open treats non-NotFound errors such as PermissionDenied as an unlocked missing file

- Where: `crates/engine/src/storage.rs`, `PartLock::open`, and `crates/engine/src/target.rs`, `look_at_name`
- Scope: chunk
- Category: bug
- Failure: When another process opens a `.wcpart` file without write sharing (causing `open_for_write` to fail with `PermissionDenied`), `PartLock::open` treats it identically to `NotFound` and returns `Some(PartLock::default())` (`is_held() == false`), causing `Destination::InFolder` `look_at_name` to treat an actively held `.wcpart` as unlocked and overwrite/truncate it or fail instead of skipping to the next free name as `Look::Occupied`.
- Evidence: Reported under `Also here` in `docs/audit/runs/2026-11-rust/01/verdicts/concurrency-1.md`: `PartLock::open` in `crates/engine/src/storage.rs` matches `Err(_) => Some(Self::default())` instead of distinguishing `io::ErrorKind::NotFound` from `PermissionDenied` or other `open_for_write` errors, and `Destination::InFolder` callers (`look_at_name`) do not check `lock.is_held()` when accepting `Some(lock)`.
- Confidence: likely
- Fix direction: In `PartLock::open`, return `Some(Self::default())` only on `io::ErrorKind::NotFound` (or treat `PermissionDenied` as locked / `None`, and return real I/O errors where appropriate), and verify whether `Destination::Exact` callers (`plan_exact`, `complete_part`) still obey D30.7.
- Gate check idea: none
