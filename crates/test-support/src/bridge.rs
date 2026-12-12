//! The `wirecatch-bridge` executable built with its `test-overrides` feature, for tests that start it the way a browser does, pointed at a private endpoint and a stand-in app.
//!
//! The gate names the bridge its workspace test build already made, which has that feature, in [`BRIDGE_VARIABLE`]. Without it, the first call in a process runs `cargo build -p wirecatch-bridge --features test-overrides` into the target folder the test was built in: cargo cannot build another package's binary for an integration test on stable (artifact dependencies are unstable). That build resolves features apart from the workspace's and so relinks the executable the bridge's own tests run, which is harmless one test binary at a time but not while other processes run it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use wirecatch_product::BRIDGE_EXECUTABLE;
pub use wirecatch_protocol::launch::{ENDPOINT_VAR, LAUNCH_VAR, START_BUDGET_VAR};

/// Names a bridge already built with `test-overrides` to use instead of building one. The gate reads this line and sets it (`scripts/gate/rust.mjs`).
pub const BRIDGE_VARIABLE: &str = "WIRECATCH_TEST_BRIDGE";

/// The path of a bridge built with `test-overrides`, building it on first use unless [`BRIDGE_VARIABLE`] names one.
#[must_use]
pub fn bridge_exe() -> &'static Path {
    static BRIDGE: OnceLock<PathBuf> = OnceLock::new();
    BRIDGE.get_or_init(|| match std::env::var_os(BRIDGE_VARIABLE) {
        Some(path) => PathBuf::from(path),
        None => build_bridge(),
    })
}

fn build_bridge() -> PathBuf {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let mut command = Command::new(cargo);
    command
        .args([
            "build",
            "-p",
            "wirecatch-bridge",
            "--features",
            "test-overrides",
            "--locked",
            "--message-format",
            "json-render-diagnostics",
            "--manifest-path",
        ])
        .arg(&manifest)
        .stdin(Stdio::null());
    if let Ok(exe) = std::env::current_exe()
        && let Some((target_dir, release)) = target_for(&exe)
    {
        command.arg("--target-dir").arg(target_dir);
        if release {
            command.arg("--release");
        }
    }
    let output = command
        .output()
        .unwrap_or_else(|e| panic!("could not run cargo to build {BRIDGE_EXECUTABLE}: {e}"));
    assert!(
        output.status.success(),
        "building {BRIDGE_EXECUTABLE} with test-overrides failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == BRIDGE_EXECUTABLE)
        .find_map(|m| m["executable"].as_str().map(PathBuf::from))
        .unwrap_or_else(|| panic!("cargo built no {BRIDGE_EXECUTABLE} executable:\n{stdout}"))
}

/// Cargo puts tests under `<target>/[<triple>/]<profile>/`, either directly
/// in `deps` or in `build/<package>/<hash>/out`.
fn target_for(exe: &Path) -> Option<(&Path, bool)> {
    let dir = exe.parent()?;
    let profile = if dir.ends_with("deps") {
        dir.parent()?
    } else {
        let build = dir.ancestors().nth(3)?;
        if !dir.ends_with("out") || !build.ends_with("build") {
            return None;
        }
        build.parent()?
    };
    let release = profile.file_name()? == "release";
    profile
        .ancestors()
        .skip(1)
        .take(2)
        .find(|dir| dir.join("CACHEDIR.TAG").is_file())
        .map(|dir| (dir, release))
}

#[test]
fn bridge_build_reuses_the_test_target_and_profile() -> crate::TestResult {
    let target = crate::private_dir("bridge-target")?;
    let root = target.path();
    std::fs::write(root.join("CACHEDIR.TAG"), "")?;

    let legacy = root.join("debug/deps/check");
    let current = root.join("x86_64-unknown-linux-gnu/release/build/e2e/abc/out/check");
    assert_eq!(target_for(&legacy), Some((root, false)));
    assert_eq!(target_for(&current), Some((root, true)));
    assert_eq!(
        target_for(&root.join("release/other/e2e/abc/out/check")),
        None
    );
    Ok(())
}
