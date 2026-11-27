# Step 02 Mutation Testing: wirecatch-protocol A (commit 636bcd494)

Command run: `cargo mutants -p wirecatch-protocol --timeout 145 --jobs 2 --output "$env:TEMP\wc-mutants-step02" --file crates/protocol/src/lib.rs --file crates/protocol/src/app.rs --file crates/protocol/src/desktop.rs --file crates/protocol/src/rules.rs --file crates/protocol/src/proxy.rs --file crates/protocol/src/languages.rs --file crates/protocol/src/media_start.rs`

Summary: 138 mutants tested in 24m (`68` caught, `51` missed / surviving, `19` unviable, `0` timeouts). The `%TEMP%\wc-mutants-step02` directory was deleted immediately after collecting these results.

## Surviving (missed) mutants by file and symbol (51 total)

### `crates/protocol/src/lib.rs` (1 missed)

- `UnixMillis::since`: replace return value `std::time::Duration` with `Default::default()`

### `crates/protocol/src/app.rs` (42 missed)

- `Setting<T>::own`: replace return value `Option<T>` with `None`
- `Setting<T>::own_ref`: replace return value `Option<&T>` with `None`
- `OutputFormat::default_kbps`: replace return value `Option<u32>` with `None`
- `OutputFormat::default_kbps`: replace return value `Option<u32>` with `Some(0)`
- `OutputFormat::default_kbps`: replace return value `Option<u32>` with `Some(1)`
- `MediaSelection::subtitle_choice`: replace return value `SubtitleChoice` with `Default::default()`
- `StartNoticeTime::seconds`: replace return value `u64` with `0`
- `StartNoticeTime::seconds`: replace return value `u64` with `1`
- `StartNoticeTime::millis`: replace return value `u64` with `0`
- `StartNoticeTime::millis`: replace return value `u64` with `1`
- `StartNoticeTime::millis`: replace `*` with `+`
- `StartNoticeTime::millis`: replace `*` with `/`
- `FinishNoticeTime::seconds`: replace return value `Option<u64>` with `None`
- `FinishNoticeTime::seconds`: replace return value `Option<u64>` with `Some(0)`
- `FinishNoticeTime::seconds`: replace return value `Option<u64>` with `Some(1)`
- `FinishNoticeTime::millis`: replace return value `Option<u64>` with `None`
- `FinishNoticeTime::millis`: replace return value `Option<u64>` with `Some(0)`
- `FinishNoticeTime::millis`: replace return value `Option<u64>` with `Some(1)`
- `FinishNoticeTime::millis`: replace `*` with `+`
- `FinishNoticeTime::millis`: replace `*` with `/`
- `known_rules::deserialize`: replace return value `Result<Vec<CategoryRule>, D::Error>` with `Ok(vec![])`
- `known_rules::deserialize`: delete `!` on `!unknown`
- `Update<T>::is_keep`: replace return value `bool` with `true`
- `apply_part`: replace body with `()`
- `update`: replace body with `()`
- `is_valid_queue_icon`: replace return value `bool` with `true`
- `is_valid_queue_icon`: replace return value `bool` with `false`
- `is_valid_queue_icon`: replace `&&` with `||` (5 mutants across the boolean conjunction)
- `is_valid_queue_icon`: delete `!` on `!slug.is_empty()`
- `is_valid_queue_icon`: replace `<=` with `>` in `slug.len() <= MAX_QUEUE_ICON_CHARS`
- `is_valid_queue_icon`: delete `!` on `!slug.starts_with('-')`
- `is_valid_queue_icon`: delete `!` on `!slug.ends_with('-')`
- `is_valid_queue_icon`: delete `!` on `!slug.contains("--")`
- `is_valid_queue_icon`: replace `||` with `&&` in `b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'` (2 mutants)
- `is_valid_queue_icon`: replace `==` with `!=` in `b == b'-'`
- `MediaDefaults::apply`: replace body with `()`
- `OutputDefaults::apply`: replace body with `()`

### `crates/protocol/src/desktop.rs` (0 missed)

All 3 mutants (`Reveal::browser_settings`, `Reveal::details`, `Reveal::proxy_settings` returning `Default::default()`) were unviable (since `Reveal` does not implement `Default`).

### `crates/protocol/src/rules.rs` and `crates/protocol/src/languages.rs` (0 mutants)

No logic functions outside `#[cfg(test)]`.

### `crates/protocol/src/proxy.rs` (4 missed)

- `ProxyServerSettings::shown_name`: replace return value `String` with `String::new()`
- `ProxyServerSettings::shown_name`: replace return value `String` with `"xyzzy".into()`
- `ProxyServerSettings::address`: replace return value `String` with `String::new()`
- `ProxyServerSettings::address`: replace return value `String` with `"xyzzy".into()`

### `crates/protocol/src/media_start.rs` (4 missed)

- `MediaDefaults::pick`: replace `<` with `<=` in lower-fallback height filter (`h < wanted`)
- `MediaDefaults::pick`: replace `>` with `>=` in higher-fallback height filter (`h > wanted`)
- `OutputDefaults::selection`: replace `==` with `!=` in `option.outputs.iter().find(|f| f.format == format)` fallback lookup
- `own_language`: replace `&&` with `||` in `!s.auto && same_language(&s.language, &own.language)`
