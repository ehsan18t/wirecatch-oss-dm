# Temporary Rust dependency patches

`node scripts/prepare-rust-backports.mjs` verifies the pinned crates.io archives, applies the patches, and makes the resulting crates available to Cargo. The generated source lives under `.cache/rust-backports` in directories named for the exact archive, patch, and licence inputs. After editing a patch, run setup and use the printed directory in the Cargo override and workspace exclusion.

- `gpui-pre-windows` 0.3.16 comes from Zed revision [344bcda](https://github.com/zed-industries/zed/tree/344bcda06a42124147911e689684d48a8853ef6b/crates/gpui_windows). Upstream detaches the activation and visibility callbacks before hiding the window. The patch also stops queued activation, drawing and UI Automation requests once closing starts. The redraw thread can still hold the window list after the platform is gone, so each window waits for its last redraw before teardown. [Upstream issue](https://github.com/zed-industries/zed/issues/67282)
- `accesskit_windows` 0.35.3 comes from AccessKit revision [6d0a5fe](https://github.com/AccessKit/accesskit/tree/6d0a5fef47a2b4a4395b8689eb6db9d35874f7f8/adapters/windows). The patch returns the UI Automation element-unavailable error for a closed window. The licence texts come from the same revision. [Crate release](https://crates.io/crates/accesskit_windows/0.35.3)

Once a compatible release contains a fix, remove its patch, its entry in the preparation script, and its Cargo override and workspace exclusion. Remove its extra Windows test command from `scripts/gate/rust.mjs` as well.
