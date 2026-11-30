# size-6 [P3] Public items and a derive with no caller outside the chunk's own code or tests

- Where: `crates/protocol/src/version.rs`, `VersionRange::contains`; `crates/protocol/src/wire.rs`, `Message::kind`; `crates/protocol/src/frame.rs`, `read_body`; `crates/protocol/src/extension.rs`, `normalize_sites`; `crates/protocol/src/shell.rs`, `OptionChoice`'s `Deserialize`
- Scope: chunk
- Category: dead code
- Failure: each is public API of a crate other crates depend on, and none has a non-test caller outside its module. `VersionRange::contains` (5 lines) is used only by `this_build_speaks_from_the_oldest_to_the_newest_version`; `Message::kind` (10 lines) only by the envelope test; `frame::read_body` only by `frame::read` (the bridge reads headers itself); `normalize_sites` only by `ExtensionSettings::apply`. `OptionChoice` derives `Deserialize` but is only ever built in `wirecatch-core` and serialized into an option's JSON; no type deriving `Deserialize` holds it and nothing parses one. About 20 lines and one derive, and each widens the public surface a refactor must keep.
- Evidence: `git grep` outside `crates/protocol/src`: no `.contains(` on a `VersionRange` (`server` and `shell::launch` use only `THIS_BUILD`, `new`, `agree`, `oldest`, `newest`); no `Message::kind` (the bridge reads `MessageKind` through `Envelope::read`); `read_body` has no hit (`read_body_async` and `read_header` do); `normalize_sites` has no hit; `OptionChoice` appears only in `crates/core/src/manager/options.rs`, as struct literals.
- Confidence: certain
- Fix direction: delete `VersionRange::contains` and `Message::kind` (the test can match on the variant), make `read_body` and `normalize_sites` private, and drop `Deserialize` from `OptionChoice`.
- Gate check idea: none
