# correctness-2 [P2] own_language fails to match a human-written base-code subtitle when the auto-generated subtitle carries a subtag

- Where: `crates/protocol/src/media_start.rs`, `own_language` and `same_language`
- Scope: chunk
- Category: wrong implementation
- Failure: When `OutputDefaults::subtitles_at_start` (with empty `subtitle_languages`) or `OutputDefaults::subtitles_when_switched_on` runs on a video whose auto-generated original subtitle has a regional or script subtag such as `"en-US"` or `"zh-Hans"` (e.g. `MediaSubtitle { id: "auto:zh-Hans-orig", language: "zh-Hans", auto: true }`) and whose human-written subtitle uses the base language code `"zh"` (`MediaSubtitle { id: "sub:zh", language: "zh", auto: false }`), `own_language` skips `"sub:zh"` and selects the auto-generated `"auto:zh-Hans-orig"` subtitle instead.
- Evidence: `own_language` picks `own` (preferring an `auto` subtitle whose `id` ends with `"-orig"`) and searches for a human-written subtitle with `!s.auto && same_language(&s.language, &own.language)`. `same_language(language, wanted)` checks `have == want || have.split(['-', '_']).next() == Some(want.as_str())`, stripping subtags only from `language` (`have`) and never from `wanted` (`want`). For `s.language = "zh"` and `own.language = "zh-Hans"`, `have` is `"zh"` and `want` is `"zh-hans"`, so `same_language("zh", "zh-Hans")` returns `false` (whereas `same_language("zh-Hans", "zh")` returns `true`). This contradicts `own_language`'s documented contract and decision D195.4 ("one written by people comes before them").
- Confidence: certain
- Fix direction: Match `s.language` and `own.language` symmetrically in `own_language` by checking exact match first and then comparing base subtags (`split(['-', '_']).next()` on both sides) so `"zh-Hans"` matches `"zh"`.
- Gate check idea: none
