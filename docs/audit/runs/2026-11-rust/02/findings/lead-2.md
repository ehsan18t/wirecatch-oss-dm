# lead-2 [P2] Other persisted enums in `AppSettings` and `QueueSettings` lack `known_or_default`, risking full settings/queue load failure on unknown future variants

- Where: `crates/protocol/src/proxy.rs`, `ProxySettings::proxy`; `crates/protocol/src/app.rs`, `QueueSettings::proxy`, `QueueSettings::add_downloads`, `Schedule::days`
- Scope: chunk
- Category: bug
- Failure: While `SavedOutputDefaults::format` and 14 enum fields in `AppSettings`/`QueueSettings` use `known_or_default`, `ProxySettings::proxy` (`ProxyUse`), `QueueSettings::proxy` (`Setting<ProxyUse>`), `QueueSettings::add_downloads` (`AddDownloads`), and `Schedule::days` (`Vec<Weekday>`) do not tolerate unknown future variants during deserialization, potentially causing `AppSettings` or `QueueSettings` loads to fail on older builds when a newer build wrote a new variant.
- Evidence: Reported in `verdicts/correctness-3.md` (`Also here`). Note: check carefully whether `ProxyUse` (`NoProxy` vs `System` vs `Server(id)`), `AddDownloads`, and `Schedule::days` can safely fall back via `known_or_default` (for example, failing safe vs downgrading `NoProxy`/`Server` to `System` or altering schedule days!).
- Confidence: likely
- Fix direction: Handle unknown enum variants gracefully where fail-safe defaults exist, or preserve unknown/kept state without silently lowering security or schedule safety.
- Gate check idea: none
