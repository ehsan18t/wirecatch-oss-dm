# size-3 [P3] apply_cases outlived the TypeScript port it was written for

- Where: `crates/protocol/src/extension.rs`, `apply_cases` and its test `site_edits_are_matched_the_way_the_list_keeps_them`
- Scope: chunk
- Category: dead code
- Failure: `apply_cases` (about 78 lines, `pub(crate)`) says `pnpm protocol:generate` writes each case with what `ExtensionSettings::apply` makes of it for the TypeScript port. No such port or fixture exists any more: `write_typescript_fixtures` writes only `normalize_site` and `normalize_file_type`, and `packages/protocol/src/extension-settings.ts` ports only those two. The cases now feed one Rust test that checks only that every kept site is a fixed point of `normalize_site`, with no expected results, and the same test then repeats two of the cases (the add/remove one and the replace one) with exact expected lists. So about 78 lines of fixture buy a weak property the explicit half already proves, and the doc points a reader at a TypeScript test that does not exist.
- Evidence: `git grep apply_cases` finds only its definition and the one test; `packages/protocol/src/extension-settings.test.ts` reads only `fixtures.normalize_site` and `fixtures.normalize_file_type`; `exported::tests::write_typescript_fixtures` builds only those two keys.
- Confidence: certain
- Fix direction: delete `apply_cases` and keep the explicit assertions of the test, adding expected lists for any case worth keeping (the doubled-list ones); or move it into the test module with a correct doc.
- Gate check idea: none
