# concurrency-2 [P2] Progress::retry can observe attempt > of due to Relaxed atomic ordering

- Where: `crates/engine/src/progress.rs`, `Progress::retry` and `Progress::retrying`
- Scope: chunk
- Category: bug
- Failure: On weakly-ordered CPUs (such as ARM64 targets for Windows and Linux), a caller polling `Progress::retry()` concurrently while a worker starts its first retry via `Progress::retrying(attempt, of)` can observe `Some(Retry { attempt: 1, of: 0 })`, violating `attempt <= of`.
- Evidence: `Progress::retrying` stores `self.retries.store(of, Ordering::Relaxed)` followed by `self.retry.fetch_max(attempt, Ordering::Relaxed)`, and `Progress::retry` loads `self.retry.load(Ordering::Relaxed)` followed by `self.retries.load(Ordering::Relaxed)`. Because both pairs use `Ordering::Relaxed` without a `Release`/`Acquire` edge on `self.retry`, another thread can see `self.retry > 0` while reading the initial `0` from `self.retries`. (By comparison, `Progress::start` orders its `Relaxed` stores before releasing `self.target`'s `Mutex` so readers checking `file_name()` or `path()` first observe consistent state.)
- Confidence: certain
- Fix direction: Use `Ordering::Release` on `self.retry.fetch_max` in `Progress::retrying` and `Ordering::Acquire` on `self.retry.load` in `Progress::retry` (or pack `attempt` and `of` into one `AtomicU64`).
- Gate check idea: none
