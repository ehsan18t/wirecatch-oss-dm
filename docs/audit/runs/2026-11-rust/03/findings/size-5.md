# size-5 [P3] BROWSER_ROWS is a bare list, so core writes the row names again as literals

- Where: `crates/protocol/src/shell.rs`, `BROWSER_ROWS`; outside: `crates/core/src/manager/options.rs`, `browser_row(ids::PAGE_SITE, "page_site")` and `browser_row(ids::SHORTCUT, "shortcut")`
- Scope: chunk
- Category: duplicate
- Failure: the row names live in `BROWSER_ROWS` (written into TypeScript, where `extension/src/lib/options.ts` keeps only rows in it), but Rust has no named constant per row, so the one sender, `wirecatch-core`, spells `"page_site"` and `"shortcut"` as string literals and never reads `BROWSER_ROWS`. Renaming a row in `BROWSER_ROWS` regenerates the extension's list while core keeps sending the old name, and the extension then drops that row from the popup with no test failing in Rust. `kinds` and `actions` in the same file avoid this with one named constant each.
- Evidence: `git grep -nw BROWSER_ROWS -- 'crates/*.rs'` finds only `shell.rs`; `crates/core/src/manager/options.rs` has `browser_row(ids::PAGE_SITE, "page_site")` and `browser_row(ids::SHORTCUT, "shortcut")`; `options.ts` builds `KNOWN_ROWS = new Set(BROWSER_ROWS)` and returns `null` for a row outside it.
- Confidence: certain
- Fix direction: give the rows a `rows` module of named constants like `kinds`, have core use them, and build `BROWSER_ROWS` (and its TypeScript table) from those constants.
- Gate check idea: none
