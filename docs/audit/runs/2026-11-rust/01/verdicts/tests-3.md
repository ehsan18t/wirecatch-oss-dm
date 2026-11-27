# tests-3: confirmed

- Reason: In `crates/engine/src/state.rs` (`tests::a_resume_file_names_the_link_it_was_made_for`), the test writes `{"url": "https://x/f"}` and asserts `resume_file_url(&path).unwrap() == None` with `"not a resume file of this version"`, but `ResumeState::load` runs `serde_json::from_slice` before checking `state.version != VERSION`. Because required fields (`version`, `total`, `ranged`, `etag`, `last_modified`, `remaining`) are missing, `serde_json::from_slice` returns `LoadError::Parse` and never reaches `LoadError::Version`, and no test in `crates/engine` exercises a mismatched `version` field.
- Proof: P3 finding verified by inspecting `crates/engine/src/state.rs` (`ResumeState::load`, `resume_file_url`, `tests::a_resume_file_names_the_link_it_was_made_for`), searching `crates/engine` for `LoadError` and `version`, and running `cargo test -p wirecatch-engine --lib state::tests` (7 passed).
- Also here: none.
