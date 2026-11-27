# compat-2 [P3] UnixMillis uses the branded-ID TypeScript pattern, causing isUnixMillis to reject valid negative i64 timestamps

- Where: `crates/protocol/src/lib.rs`, `UnixMillis` and `packages/protocol/scripts/validators.mjs`, `intersectionCheck`
- Scope: chunk (with generator logic in `packages/protocol`)
- Category: wrong implementation
- Failure: Passing a negative `UnixMillis` timestamp (such as `-1000` for a pre-1970 file modification time in `FileExistsQuestion::saved_at`) to the generated `isUnixMillis` validator or any composite guard that calls it (`isFileExistsQuestion`, `isDownloadSummary`, `isProxyTestRun`, `isSettingsFile`, `isSuffixListInfo`, `isWaitReason`) returns `false`, even though `UnixMillis` wraps a signed `i64` in Rust.
- Evidence: `crates/protocol/src/lib.rs::UnixMillis` is declared as `pub struct UnixMillis(#[ts(type = "number & { readonly __brand: \"UnixMillis\" }")] pub i64);`. `packages/protocol/scripts/validators.mjs::intersectionCheck` treats every type intersecting `{ readonly __brand: ... }` as a non-negative auto-incremented ID and emits `typeof value === "number" && Number.isSafeInteger(value) && value >= 0`, which appears verbatim in `packages/protocol/src/generated/validators.ts::isUnixMillis`. Checked `packages/protocol` tests (`pnpm --filter @wirecatch/protocol test` passed 12/12 + 135/135), where `validators.test.mjs` only tests `DownloadId` for non-negative integers.
- Confidence: certain
- Fix direction: Update `packages/protocol/scripts/validators.mjs::intersectionCheck` (or `UnixMillis`'s TS annotation) so signed timestamps check `typeof value === "number" && Number.isSafeInteger(value)` without requiring `>= 0`, and add a negative-timestamp case to `packages/protocol/scripts/validators.test.mjs`.
- Gate check idea: none
