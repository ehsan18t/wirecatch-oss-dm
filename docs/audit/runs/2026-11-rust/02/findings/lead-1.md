# lead-1 [P2] `preselected_subtitles` and `remembered_subtitles` fail to match base-code subtitles when a remembered language carries a subtag

- Where: `crates/protocol/src/media_start.rs`, `preselected_subtitles`, `same_language`; `crates/media/src/output/subtitles.rs`, `remembered_subtitles`
- Scope: chunk (and outside `wirecatch-media` Step 26)
- Category: wrong implementation
- Failure: When a user previously downloaded a video with a subtagged subtitle (for example `"en-US"` or `"zh-Hans"`), `remembered_subtitles` stores the subtagged lowercase string (such as `"en-us"` or `"zh-hans"`) in `OutputDefaults::subtitle_languages`, and `preselected_subtitles` passes that saved string as `wanted` to `same_language(&s.language, wanted)`. On a subsequent video that offers only the base-code subtitle `"en"` or `"zh"`, `same_language("en", "en-us")` returns `false` because `same_language` only strips `-`/`_` subtags from `language` and not from `wanted`.
- Evidence: Reported in `verdicts/correctness-2.md` (`Also here`). Check `crates/protocol/src/media_start.rs` (`preselected_subtitles`, `same_language`) and `crates/media/src/output/subtitles.rs` (`remembered_subtitles`).
- Confidence: likely
- Fix direction: Compare base subtags symmetrically in `same_language` (or strip subtags in `remembered_subtitles` as well).
- Gate check idea: none
