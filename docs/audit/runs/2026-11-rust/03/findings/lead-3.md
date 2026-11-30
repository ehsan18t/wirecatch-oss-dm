# lead-3 [P3] Extension option parser and row repeat BROWSER_ROWS literals

- Where: `extension/src/lib/options.ts`, `ParsedOption`; `extension/src/ui/popup/options/OptionRow.svelte`
- Scope: outside (`extension`)
- Category: duplicate
- Failure: `ParsedOption` and `OptionRow.svelte` repeat `'shortcut'` and `'page_site'` as string literals rather than deriving them from `BROWSER_ROWS` in `@wirecatch/protocol`.
- Evidence: noted by `verifier-2` while verifying `size-5`.
- Confidence: likely
- Fix direction: export `BROWSER_ROWS` with narrow literal tuple type (`as const`) from `@wirecatch/protocol` so `options.ts` and `OptionRow.svelte` share the single source.
- Gate check idea: none
