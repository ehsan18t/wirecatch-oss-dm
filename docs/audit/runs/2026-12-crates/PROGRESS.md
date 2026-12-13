# Rust crate review, December 2026

Baseline: [c220236e](https://github.com/ehsan18t/wirecatch-oss-dm/commit/c220236e3d060c3aad3f8f0ffbad199b8ce0b94d), after the [behaviour review](../2026-12/PROGRESS.md) and the changes to crate boundaries. This pass covers 24 product crates and two test crates. The baseline has 554 tracked paths under `crates/`, including 446 Rust files. A count is not evidence of coverage.

Each review follows a crate into its callers, checks normal behaviour and the cost of representative operations, and looks for code or tests that no longer serve a purpose. Keep a test unless another check covers the same failure or the behaviour it tested has gone. Generated files follow their source. A finding in a different crate stays with that crate.

## Decisions

| Crate | Evidence and decision |
| --- | --- |
| C03: media-formats | At `c220236e`, only a test called `Container::for_audio_only`. The unpublished crate already chooses the audio container in `for_copy`, before checking the codecs. Choosing MP4 first and swapping to M4A later would apply the wrong rules for MP3, E-AC-3 and ALAC. Remove the unused conversion and its one assertion. Keep the AAC and Opus checks, codec compatibility tests and saved names. The review covered the manifest, the library and its tests, plus the call sites in streams, media and records. |
