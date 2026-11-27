# deep2-1 [P3] ResumeSaver::save recording ended_at on incomplete unknown-length or known-size downloads passes every test

- Where: `crates/engine/src/checkpoint.rs`, `ResumeSaver::save`
- Scope: chunk
- Category: fake test
- Failure: Replacing `&&` with `||` in `(shared.request.total.is_none() && remaining.is_empty()).then_some(file_len)` inside `ResumeSaver::save` causes an incomplete unknown-length download (`total == None`, `!remaining.is_empty()`) to write `ended_at: Some(UNKNOWN_END)` (`u64::MAX`) into `.wcstate` on every checkpoint and pause, and causes a completed known-length download (`total == Some(len)`, `remaining.is_empty()`) to write `ended_at: Some(len)` alongside `total: Some(len)`, while every test in `wirecatch-engine` still passes.
- Evidence: `docs/audit/runs/2026-11-rust/01/facts.md` (`cargo-mutants` on `crates/engine/src/checkpoint.rs`) reports replacing `&&` with `||` in `(shared.request.total.is_none() && remaining.is_empty()).then_some(file_len)` as a missed mutant. Searching `crates/engine` for `ended_at` shows no test asserts `ended_at == None` for an incomplete unknown-length `.wcstate` or a known-size `.wcstate` with empty `remaining`.
- Confidence: certain
- Fix direction: Assert `ResumeState::load(&state).unwrap().ended_at == None` for an incomplete unknown-length download (before `close_unknown`) and for a known-size download saved with empty `remaining`.
- Gate check idea: none
