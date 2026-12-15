//! Stands in for `wirecatch-app --background` in the end-to-end tests: the bridge
//! starts it (through its test launch override) when nothing listens on the test
//! endpoint.
//!
//! ```text
//! wirecatch-e2e-app --endpoint <pipe or socket> --root <folder> [--background]
//! ```
//!
//! It runs the manager with no UI, data in `<root>/data` and downloads under
//! `<root>/home`, serves the endpoint, and exits once its first client has gone
//! away (or after a bounded wait, so a failed test never leaves it running). It
//! creates `<root>/app-stopped` only after serving a client and shutting down.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use wirecatch_core::KnownFolders;
use wirecatch_e2e::app::{APP_STOPPED_MARKER, App};
use wirecatch_ipc::Endpoint;
use wirecatch_protocol::launch::BACKGROUND_FLAG;
use wirecatch_test_support::PATIENCE;

/// The longest this process runs, whatever happens.
const LIFETIME: Duration = Duration::from_secs(2 * PATIENCE.as_secs());

fn main() -> ExitCode {
    let (endpoint, root) = match parse_args() {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!("wirecatch-e2e-app: {e}");
            return ExitCode::FAILURE;
        }
    };
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("wirecatch-e2e-app: could not start: {e}");
            return ExitCode::FAILURE;
        }
    };
    let served = runtime.block_on(async {
        let folders = KnownFolders::under_home(root.join("home"));
        let app = App::start_at(&endpoint, &root.join("data"), folders).await?;
        let mut ended = app.ended();
        let client_ended = tokio::time::timeout(LIFETIME, ended.wait_for(|n| *n >= 1))
            .await
            .map(|result| result.map(|_| ()));
        app.quit().await;
        client_ended??;
        anyhow::Ok(())
    });
    drop(runtime);
    let completed = served.and_then(|()| {
        std::fs::write(root.join(APP_STOPPED_MARKER), b"")?;
        Ok(())
    });
    match completed {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("wirecatch-e2e-app: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn parse_args() -> anyhow::Result<(Endpoint, PathBuf)> {
    let mut endpoint = None;
    let mut root = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--endpoint") => endpoint = args.next().map(Endpoint::from_raw),
            Some("--root") => root = args.next().map(PathBuf::from),
            Some(BACKGROUND_FLAG) => {}
            _ => anyhow::bail!("unknown argument {}", arg.display()),
        }
    }
    let missing = |what: &str| anyhow::anyhow!("{what} is required");
    Ok((
        endpoint.ok_or_else(|| missing("--endpoint"))?,
        root.ok_or_else(|| missing("--root"))?,
    ))
}
