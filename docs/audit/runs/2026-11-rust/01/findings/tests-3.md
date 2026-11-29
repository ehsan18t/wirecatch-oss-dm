# tests-3 [P3] ResumeState version check has no test, and a_resume_file_names_the_link_it_was_made_for claims to test version rejection while failing JSON parsing instead

- Where: `crates/engine/src/state.rs`, `tests::a_resume_file_names_the_link_it_was_made_for` and `ResumeState::load`
- Scope: chunk
- Category: fake test
- Failure: If the `if state.version != VERSION { return Err(LoadError::Version(state.version)); }` check in `ResumeState::load` were deleted or inverted, every test in `wirecatch-engine` would still pass, and an incompatible resume file format version (such as `"version": 2`) would be silently accepted on resume.
- Evidence: In `crates/engine/src/state.rs` (`tests::a_resume_file_names_the_link_it_was_made_for`), the test writes `{"url": "https://x/f"}` and asserts `resume_file_url(&path).unwrap() == None` with the message `"not a resume file of this version"`. Because that JSON omits required fields (`version`, `total`, `ranged`, `remaining`), `serde_json::from_slice` returns `LoadError::Parse` before `state.version != VERSION` is ever reached. Searching `crates/engine` for `LoadError` and `version` shows no test anywhere constructs a valid `ResumeState` JSON with a mismatched `version`.
- Confidence: certain
- Fix direction: Add a test that writes a complete `ResumeState` JSON with `"version": 2` (and `"version": 0`), asserting `ResumeState::load` returns `Err(LoadError::Version(_))` and `resume_file_url` returns `Ok(None)`.
- Gate check idea: none
