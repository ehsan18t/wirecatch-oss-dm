# size-4 [P3] The action and note option kinds are never sent, and an action could not run

- Where: `crates/protocol/src/shell.rs`, `kinds::ACTION`, `kinds::NOTE`, `InvokeAction::id` doc, `name_tables`; outside: `extension/src/lib/options.ts`, `extension/src/ui/popup/options/OptionRow.svelte`
- Scope: chunk
- Category: dead code
- Failure: `kinds` is documented as "the control kinds this build of the app sends", but `wirecatch-core` builds options only with `TOGGLE`, `CHOICE`, `NUMBER`, `LIMIT` and `BROWSER`; nothing sends `action` or `note`. The extension still parses and draws both (two union members and two readers in `options.ts`, two branches in `OptionRow.svelte`, about 20 lines with the Rust constants and the `OPTION_KINDS` entries). The `action` path is also broken end to end: pressing an `action` option sends `invoke_action` with the option's id, and `Manager::invoke_action` in `crates/core/src/manager/browser.rs` accepts only `ignore_site` and `take_site`, answering any other id with "This version of Wirecatch cannot do ...". So the code exists in two languages for a feature that does nothing today and would fail if the app ever sent it.
- Evidence: `git grep "kinds::ACTION\|kinds::NOTE\|\"note\""` outside `crates/protocol` finds nothing; `crates/core/src/manager/options.rs` uses `kinds::TOGGLE`, `CHOICE`, `LIMIT`, `NUMBER`, `BROWSER` only; `invoke_action` matches `actions::IGNORE_SITE`, `actions::TAKE_SITE` and refuses `other`. D280.1 promises an extension draws an unknown kind as its label and an "Open in Wirecatch" button, so removing the two kinds loses nothing an older extension relies on.
- Confidence: certain
- Fix direction: drop `ACTION` and `NOTE` from `kinds`, the `OPTION_KINDS` table and the extension's parser and row, and drop "an `action` option's id" from `InvokeAction::id`; add them back with a core handler when an option needs them.
- Gate check idea: none
