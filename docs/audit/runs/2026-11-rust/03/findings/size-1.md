# size-1 [P3] Generator paths in exported.rs that no constant uses

- Where: `crates/protocol/src/exported.rs`, `Constant::json_naming`, `branded`, `impl Exported for crate::QueueId`, `impl Exported for &str`, `exported_numbers!(u8, u16, u32, u64, usize, i64)`
- Scope: chunk
- Category: dead code
- Failure: every constant the generator writes is a `u32`, `u64`, `usize`, `&[&str]` or `&[Accent]`, and every `Constant::json` call passes no named fields. So the named-field branch of `Constant::json_naming` (about 40 lines), the branded-id writer `branded` with its `QueueId` impl (about 15 lines), `Exported for &str` (9 lines), the `u8`, `u16` and `i64` arms of `exported_numbers!`, and the two tests that only exercise these paths (`a_branded_id_is_written_with_its_type`, `a_field_naming_a_constant_is_written_as_that_constant_only_when_it_holds_it`, about 30 lines) run for no generated output. About 95 lines in all, read on every pass over the generator.
- Evidence: the types of all 27 constants in `exported_consts!` blocks (app, wire, frame, extension, page_read, secrets, shell, version) are `&[Accent]`, `u64`, `usize`, `&[&str]` and `u32`; `git grep "json_naming\|Constant::of\|Constant::number"` outside `exported.rs` finds nothing, and the six `Constant::json` calls (`version::since_tables`, `shell::name_tables`, `DEFAULT_MEDIA_TABLES`) go through `json`, which calls `json_naming(..., &[])`. `json_naming` and the `QueueId` impl served a default settings constant holding `DEFAULT_QUEUE_ID`, whose TypeScript D295 removed.
- Confidence: certain
- Fix direction: fold `json_naming` back into `json` without the named branch, delete `branded`, the `QueueId` and `&str` impls, the unused number arms and their two tests; add a path back when a constant needs it.
- Gate check idea: none
