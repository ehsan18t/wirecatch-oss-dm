# Step 02 Facts: wirecatch-protocol A (commit 636bcd494)

## Baseline tests and lints

- `cargo test -p wirecatch-protocol`: passed (`231 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.19s`; `0` doc-tests).
- `cargo clippy -p wirecatch-protocol --all-targets -- -W unreachable_pub`: 4 `unreachable_pub` warnings in `crates/protocol/src/app.rs` (`known_or_default::serialize`, `known_or_default::deserialize` inside `pub(crate) mod known_or_default`, and `known_rules::serialize`, `known_rules::deserialize` inside private `mod known_rules`), zero other warnings.
- `node scripts/gate.mjs clippy-linux`: passed cleanly on `x86_64-unknown-linux-gnu` (`wirecatch-protocol` and all other non-native crates checked with `--all-targets --locked -- -D warnings`).

## Coverage (`cargo llvm-cov -p wirecatch-protocol --tests --show-missing-lines`)

Crate totals under coverage (`231 passed`): 3,446 regions (287 missed, 91.67%), 386 functions (39 missed, 89.90%), 3,105 lines (263 missed, 91.53%).

| File | Regions | Missed | Cover | Functions | Missed | Exec | Lines | Missed | Cover |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `crates/protocol/src/lib.rs` | 9 | 9 | 0.00% | 2 | 2 | 0.00% | 11 | 11 | 0.00% |
| `crates/protocol/src/app.rs` | 644 | 131 | 79.66% | 67 | 15 | 77.61% | 531 | 114 | 78.53% |
| `crates/protocol/src/desktop.rs` | 19 | 19 | 0.00% | 3 | 3 | 0.00% | 27 | 27 | 0.00% |
| `crates/protocol/src/rules.rs` | 0 | 0 | - | 0 | 0 | - | 0 | 0 | - |
| `crates/protocol/src/proxy.rs` | 19 | 15 | 21.05% | 3 | 2 | 33.33% | 18 | 11 | 38.89% |
| `crates/protocol/src/languages.rs` | 18 | 0 | 100.00% | 4 | 0 | 100.00% | 12 | 0 | 100.00% |
| `crates/protocol/src/media_start.rs` | 506 | 6 | 98.81% | 62 | 1 | 98.39% | 376 | 4 | 98.94% |

Uncovered lines per chunk file:

- `crates/protocol/src/lib.rs`: `82, 83, 84, 85, 86, 87, 91, 92, 93, 94, 95` (`UnixMillis::saturating_add`, `UnixMillis::since`).
- `crates/protocol/src/app.rs`: `215, 216, 217, 218, 220, 224, 225, 226, 227, 229, 268, 269, 270, 271, 272, 273, 274, 275, 276, 277, 278, 279, 280, 281, 282, 283, 520, 521, 522, 523, 529, 531, 652, 653, 654, 655, 656, 658, 660, 880, 1240, 1241, 1242, 1243, 1244, 1245, 1247, 1251, 1252, 1253, 1276, 1277, 1278, 1279, 1280, 1281, 1283, 1287, 1288, 1289, 1355, 1356, 1357, 1359, 1360, 1361, 1501, 1502, 1504, 1505, 1507, 1526, 1533, 1597, 1598, 1599, 1600, 1601, 1602, 1603, 1604, 1605, 1606, 1795, 1803, 1811, 1812, 1813, 1814, 1815, 1816, 1817, 1818, 1819, 1820, 1821, 1822, 1827, 1836, 1845, 1846, 1847, 1848, 1849, 1850, 1851, 1852, 1853, 2226, 2228, 2229, 2230, 2231` (`Setting::own`, `Setting::own_ref`, `QueueSettings::new`, `OutputFormat::default_kbps`, `MediaSelection::subtitle_choice`, `AddonId::name` `Unknown` arm, `StartNoticeTime::{seconds, millis}`, `FinishNoticeTime::{seconds, millis}`, `known_rules::deserialize` unknown-category loop, `Update::serialize`, `apply_part`/`update` `Some`/`Set` paths, `is_valid_queue_icon`, `MediaDefaults::apply`, `OutputDefaults::apply`, `Question::id` arms other than `Reading`).
- `crates/protocol/src/desktop.rs`: `67, 68, 69, 70, 71, 72, 73, 74, 75, 79, 80, 81, 82, 83, 84, 85, 86, 87, 91, 92, 93, 94, 95, 96, 97, 98, 99` (`Reveal::browser_settings`, `Reveal::details`, `Reveal::proxy_settings`).
- `crates/protocol/src/rules.rs`: none (data definitions only).
- `crates/protocol/src/proxy.rs`: `58, 59, 60, 61, 63, 65, 69, 70, 71, 73, 75` (`ProxyServerSettings::shown_name`, `ProxyServerSettings::address`).
- `crates/protocol/src/languages.rs`: none (100% of test lines covered; data table has no non-test functions).
- `crates/protocol/src/media_start.rs`: `47, 205, 206` (empty-options fallback in `MediaDefaults::start`, and `audio_kbps` fallback when `audio` is `None` or `Encode` with no `saved` rate).

## Duplicate detection (`npx --yes jscpd@4`)

Command: `npx --yes jscpd@4 --min-lines 5 --min-tokens 40 --reporters console --ignore "**/node_modules/**,**/target/**" crates/protocol crates/records crates/settings crates/core packages/protocol` (292 files analyzed, 70 clones total).

Clones touching Step 02 files or Step 02 generated TS files:

- `crates/protocol/src/media_start.rs`: `switching_on_always_selects_something_a_video_offers` local `subtitle` closure duplicates `test_subtitles` in the same file (7 lines, 76 tokens).
- `packages/protocol/src/generated/AppSettings.ts` and `packages/protocol/src/generated/AppSettingsPatch.ts`: identical generated `import type` header block (11 lines, 108 tokens).
- No cross-crate duplicate logic or types were flagged between Step 02 Rust modules and `crates/records`, `crates/settings`, or `crates/core`.

## Unused and narrow-scope public items

Checked across all workspace `crates/`, `extension/`, and `packages/`:

- `unreachable_pub` lint hits in `crates/protocol/src/app.rs`: `known_or_default::serialize`, `known_or_default::deserialize`, `known_rules::serialize`, `known_rules::deserialize` (no callers outside `app.rs` / `proxy.rs` serde derive attributes).
- Public items in Step 02 with zero callers outside their own defining Step 02 file (neither other Rust crates, nor Step 03, nor TypeScript):
  - `crates/protocol/src/app.rs`: `AddonId::KNOWN` (used only in `impl Deserialize for AddonId`).
  - `crates/protocol/src/app.rs`: `Question::id` (used only in `app::tests::a_question_is_sent_with_its_kind`).
  - `crates/protocol/src/app.rs`: `StartNoticeTime::seconds` and `FinishNoticeTime::seconds` (used only by their sibling `millis` methods in `app.rs`; `crates/shell/src/teller.rs` calls `.millis()`).
  - `crates/protocol/src/desktop.rs`: `Reveal::browser_settings` (0 callers anywhere; `crates/shell/src/notifications.rs` constructs `Reveal` literals and `crates/desktop/src/main_window/mod.rs` reads `reveal.browser_settings`).
  - `crates/protocol/src/media_start.rs`: `preselected_subtitles` (used only in `media_start.rs` methods and tests).
  - `crates/protocol/src/media_start.rs`: `MediaStart` struct name is not imported by name externally (`crates/core/src/manager/media.rs` consumes its fields from `MediaDefaults::start`), and `MediaStart` derives `Serialize` with no serializer callers.
- Public items in Step 02 referenced only in TS export / Step 03 (`exported.rs`) and Step 02 tests, with zero non-test Rust or TS app callers:
  - `crates/protocol/src/app.rs`: `THEMES` (exported to `packages/protocol/src/generated/constants.ts`, tested in `app.rs`; `crates/desktop/src/main_window/settings/general.rs` defines its own `const THEMES: &[(Theme, &str)]`).
  - `crates/protocol/src/languages.rs`: `Language` struct (element type of `LANGUAGES`, serialized by `exported.rs`; external Rust callers iterate `LANGUAGES` without naming `Language`).
  - Note: all `#[ts(export)]` types in `app.rs`, `desktop.rs`, `rules.rs`, and `proxy.rs` are exported into `packages/protocol/src/generated/` and `validators.ts`, though `extension/` and `packages/ui` only reference `QueueId`, `DownloadId`, `DEFAULT_QUEUE_ID`, `Accent`, and `ACCENTS` from Step 02 (the rest were for the retired Tauri desktop frontend, D95/D99).

## Mutation testing (`cargo-mutants`)

`cargo mutants -p wirecatch-protocol --timeout 145 --jobs 2 --output "$env:TEMP\wc-mutants-step02"` across `lib.rs`, `app.rs`, `desktop.rs`, `rules.rs`, `proxy.rs`, `languages.rs`, and `media_start.rs` tested 138 mutants in 24m: `68` caught, `51` missed (surviving), `19` unviable, `0` timeouts. `%TEMP%\wc-mutants-step02` was deleted immediately after summarizing.

See `docs/audit/runs/2026-11-rust/02/facts-mutants.md` for the complete list of all 51 surviving mutants (`1` in `lib.rs`, `42` in `app.rs`, `4` in `proxy.rs`, `4` in `media_start.rs`, `0` in `desktop.rs`/`rules.rs`/`languages.rs`).
