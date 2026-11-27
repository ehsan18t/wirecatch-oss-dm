# size-3 [P3] target::tests duplicates its save_state helper inline in two tests

- Where: `crates/engine/src/target.rs`, `tests::a_paused_download_into_a_folder_is_continued` and `tests::a_running_download_keeps_its_files_from_a_second_copy`
- Scope: chunk
- Category: duplicate
- Failure: `target::tests` already provides the `save_state` helper to persist a `Prepared` download's `ResumeState`, yet two tests in the same module duplicate the 9-line `ResumeState::new(...).save(...).unwrap()` call inline, inflating test maintenance whenever `ResumeState::new` or `save` changes. What goes: the two inline `ResumeState::new(...).save(...).unwrap()` blocks (about 16 lines across both tests collapse to two 1-line calls to `save_state`).
- Evidence: In `crates/engine/src/target.rs`, `tests::save_state` is called by `partial_files_are_hidden_and_an_older_builds_are_hidden_on_resume`, `another_links_partial_file_is_left_alone`, and `a_run_under_a_numbered_name_is_continued`, while `a_paused_download_into_a_folder_is_continued` and `a_running_download_keeps_its_files_from_a_second_copy` inline the identical `ResumeState::new(url, file.total, file.ranged, &file.validators, first.table.remaining()).save(&first.target.state, &abandonment.flag()).unwrap()` block (`jscpd` reported the 16-line clone between those two tests).
- Confidence: certain
- Fix direction: Replace both inline `ResumeState::new(...).save(...).unwrap()` blocks with calls to `save_state(&first, url, &file, &abandonment)`.
- Gate check idea: none
