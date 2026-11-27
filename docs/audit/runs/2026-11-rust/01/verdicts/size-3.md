# size-3: confirmed

- Reason: In `crates/engine/src/target.rs`, `tests::save_state` persists a `Prepared` download's `ResumeState` and is already called by `tests::partial_files_are_hidden_and_an_older_builds_are_hidden_on_resume`, `tests::another_links_partial_file_is_left_alone`, and `tests::a_run_under_a_numbered_name_is_continued`, while `tests::a_paused_download_into_a_folder_is_continued` and `tests::a_running_download_keeps_its_files_from_a_second_copy` each duplicate the identical inline `ResumeState::new(url, file.total, file.ranged, &file.validators, first.table.remaining()).save(&first.target.state, &abandonment.flag()).unwrap()` block instead of calling `save_state(&first, url, &file, &abandonment)`.
- Proof: Not required for P3; verified directly in `crates/engine/src/target.rs` (`tests::save_state`, `tests::a_paused_download_into_a_folder_is_continued`, `tests::a_running_download_keeps_its_files_from_a_second_copy`).
- Also here:
