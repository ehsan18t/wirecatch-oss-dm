# Rust crate review, December 2026

Baseline: [c220236e](https://github.com/ehsan18t/wirecatch-oss-dm/commit/c220236e3d060c3aad3f8f0ffbad199b8ce0b94d), after the [behaviour review](../2026-12/PROGRESS.md) and the changes to crate boundaries. This pass covers 24 product crates and two test crates. The baseline has 554 tracked paths under `crates/`, including 446 Rust files. A count is not evidence of coverage.

Each review follows a crate into its callers, checks normal behaviour and the cost of representative operations, and looks for code or tests that no longer serve a purpose. Keep a test unless another check covers the same failure or the behaviour it tested has gone. Generated files follow their source. A finding in a different crate stays with that crate.

## Decisions

| Crate | Evidence and decision |
| --- | --- |
| C01a: download-list | #660 keeps active IDs in the list and queue totals while a row stays in the same group. With 12 active downloads and 19,988 paused, 12,000 rotating progress updates made 23,976 allocation calls inside `Rows::put` before and none after. Five active downloads already made none. This measures the model, not a window redraw. Removal, reordering and sorting are separate checks. |
| C02: queues | #657 skips ordering waiting downloads when all slots are held. Required stops and the next queue stayed the same across 20,000 matched plans. Rule selection repeats only when a disabled rule wins, so Try a link can still explain the result. All 39 tests passed. |
| C03: media-formats | At `c220236e`, only a test called `Container::for_audio_only`. The unpublished crate already chooses the audio container in `for_copy`, before checking the codecs. Choosing MP4 first and swapping to M4A later would apply the wrong rules for MP3, E-AC-3 and ALAC. #658 removed the unused conversion and its one assertion. All 241 selection cases matched. The AAC and Opus checks, compatibility tests and saved names remain. |
| C04: updates | No change to ordinary version and installer selection at `c220236e`. The 180 channel and ordering cases and 49 independent cases kept drafts out and chose the expected version. The eight installer names agreed with the generator for stable and preview builds. This did not exercise signing, installation or an upgrade. |
| C05: logging | #659 makes the panic test require the setup feature it calls. Without setup, compiling tests failed on four unavailable imports and calls. The library tests now build in that mode and the panic target still builds with setup. The selected checks covered ordinary levels and file rotation, not redaction. |
| C06: product | No change at `c220236e`. The product gate reproduced the generated files, and 40 checks matched names and channels to the manifest. The four placeholders for publication remain a separate release decision. |
