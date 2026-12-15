//! The browser side: serving the bridge on the per-user endpoint (D14), and registering the
//! bridge with the browsers on every start (D19).

use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use tokio::task::JoinSet;
use wirecatch_core::Manager;
use wirecatch_ipc::{Connection, IpcError, Listener};
use wirecatch_server::serve_connection;

/// File name of the bridge, installed next to the app. The bridge starts the app from its own
/// folder, so both must sit side by side (D19).
pub use wirecatch_product::BRIDGE_FILE_NAME;

/// Why the bridge could not be found, registered or run. Each message says what to do.
#[derive(Debug, thiserror::Error)]
enum BridgeError {
    #[error("Could not find the browser bridge next to the app.")]
    NoFolder,
    #[error("The browser bridge is in a temporary folder ({}), so it is not registered. Install {app}, or run it from a permanent folder.", .0.display(), app = crate::host::CHANNEL.name())]
    Temporary(PathBuf),
    #[error("The browser bridge is missing ({}). Reinstall {app} so browser downloads reach it.", .0.display(), app = crate::host::CHANNEL.name())]
    Missing(PathBuf),
    #[error("Could not run {} ({source}).", .bridge.display())]
    Start {
        bridge: PathBuf,
        source: std::io::Error,
    },
    #[error("{} {subcommand} failed ({status}): {output}", .bridge.display())]
    Failed {
        bridge: PathBuf,
        subcommand: String,
        status: std::process::ExitStatus,
        /// What the bridge wrote to its standard output and error output.
        output: String,
    },
    #[cfg(unix)]
    #[error(transparent)]
    PrivateCopy(#[from] crate::appimage::AppImageError),
}

/// Pause after a failed accept, so a persistent error cannot spin.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// Most connections served at once; the next client waits until one ends.
const MAX_CONNECTIONS: usize = 64;

/// Logs a failed accept and pauses before the next one, unless the failure concerned only
/// that client.
async fn after_failed_accept(error: &IpcError) {
    tracing::warn!("refused a browser connection: {error}");
    if let Some(pause) = backoff_after(error) {
        tokio::time::sleep(pause).await;
    }
}

/// How long to wait after a failed accept. A refused client (another account, a sandboxed
/// program) says nothing about the next one, so the next accept starts at once; any other
/// failure may repeat, and a pause keeps it from spinning.
fn backoff_after(error: &IpcError) -> Option<Duration> {
    match error {
        IpcError::PeerRefused { .. } => None,
        _ => Some(ACCEPT_BACKOFF),
    }
}

/// Starts listening on this build's endpoint, named with the endpoint key the listener keeps in
/// its channel's [key folder](wirecatch_ipc::key_folder), where [`crate::host::endpoint`] and the
/// bridge read it (D41.4). Must run inside the async runtime.
///
/// # Errors
///
/// [`IpcError::AlreadyInUse`] means another Wirecatch already serves this user; this process
/// must then not open a second manager on the same database. Any other error means this
/// user's endpoint cannot be found or listened on.
pub fn bind() -> Result<Listener, IpcError> {
    Listener::bind_keyed(
        crate::host::CHANNEL,
        &wirecatch_ipc::Folders::of_user(crate::host::CHANNEL)?,
    )
}

/// Serves every client that connects (the bridge, later the CLI) until the task is stopped.
pub async fn serve(listener: Listener, manager: Manager) {
    tracing::info!("serving browser connections at {}", listener.endpoint());
    let mut listener = listener;
    accept_loop(&mut listener, move |connection| {
        serve_connection(manager.clone(), connection)
    })
    .await;
}

/// `serve_unavailable` with `reason` until the app is ready, then [`serve`].
pub async fn serve_once_opened<'a>(
    ready: impl Future<Output = &'a Manager>,
    mut listener: Listener,
    reason: String,
) {
    let manager = tokio::select! {
        () = serve_unavailable(&mut listener, reason) => return,
        manager = ready => manager,
    };
    serve(listener, manager.clone()).await;
}

/// Serves clients while the download manager could not open: every request is answered with
/// `reason`, so the extension tells the person what is wrong instead of waiting in silence.
async fn serve_unavailable(listener: &mut Listener, reason: String) {
    accept_loop(listener, move |connection| {
        let reason = reason.clone();
        async move { answer_unavailable(connection, &reason).await }
    })
    .await;
}

/// Accepts clients and runs `handle` on each, at most [`MAX_CONNECTIONS`] at once. The
/// connections belong to this loop: stopping it ends every one still open.
async fn accept_loop<F, Fut>(listener: &mut Listener, handle: F)
where
    F: Fn(Connection) -> Fut,
    Fut: Future<Output = std::io::Result<()>> + Send + 'static,
{
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => match accepted {
                Ok(connection) => {
                    connections.spawn(handle(connection));
                }
                Err(e) => after_failed_accept(&e).await,
            },
            Some(ended) = connections.join_next() => match ended {
                Ok(Err(e)) => tracing::debug!("a browser connection ended: {e}"),
                Err(e) if e.is_panic() => tracing::error!("a browser connection failed: {e}"),
                Ok(Ok(())) | Err(_) => {}
            },
        }
    }
}

/// Answers every request on `stream` with an "app unavailable" error carrying `reason`, until
/// the client hangs up. Only a request's id is read, so a call this build cannot read whole,
/// such as one from a newer extension, gets the same answer (D32), and a frame that is no
/// request is passed over. Fails when reading from `stream` fails or brings something that is
/// not a frame within the size limit, or when writing the answer fails.
async fn answer_unavailable<S>(mut stream: S, reason: &str) -> std::io::Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    use wirecatch_protocol::wire::{
        Envelope, ErrorCode, Message, MessageKind, Outcome, ProtocolError,
    };
    use wirecatch_protocol::{MIN_PROTOCOL_VERSION, frame};

    let app = crate::host::CHANNEL.name();
    let message = format!(
        "{app} is running but could not open its download list: {reason} Restart {app}; if that does not help, see its tray icon for details."
    );
    loop {
        let Some(body) = frame::read_body_async(&mut stream)
            .await
            .map_err(std::io::Error::other)?
        else {
            return Ok(());
        };
        let Some(Envelope {
            kind: MessageKind::Request,
            id: Some(id),
        }) = Envelope::read(&body)
        else {
            continue;
        };
        let answer = Message::Response {
            id,
            outcome: Outcome::Err(ProtocolError {
                code: ErrorCode::AppUnavailable,
                message: message.clone(),
            }),
        };
        // No version is agreed here, so the answer is one the oldest version has.
        let Some(answer) = answer.as_of(MIN_PROTOCOL_VERSION) else {
            continue;
        };
        frame::write_async(&mut stream, &answer)
            .await
            .map_err(std::io::Error::other)?;
    }
}

/// Where the bridge is: next to the app executable.
#[must_use]
fn bridge_path(app_exe: &Path) -> Option<PathBuf> {
    app_exe.parent().map(|dir| dir.join(BRIDGE_FILE_NAME))
}

/// The bridge bundled with the app at `app_exe`.
fn bundled_bridge(app_exe: &Path) -> Result<PathBuf, BridgeError> {
    bridge_path(app_exe).ok_or(BridgeError::NoFolder)
}

/// The bridge to register for the app installed at `app_exe`: the one next to it, never one in
/// a temporary location. An AppImage registers a private copy instead (`appimage::install_private_bridge`,
/// on Unix only).
fn bridge_to_register(app_exe: &Path) -> Result<PathBuf, BridgeError> {
    let bundled = bundled_bridge(app_exe)?;
    if crate::appimage::is_temporary(&bundled) {
        return Err(BridgeError::Temporary(bundled));
    }
    Ok(bundled)
}

/// Whether this build registers the bridge on start. Debug builds never do: they serve their
/// own endpoint, which the registered bridge does not use, and registering them would point
/// every browser at a source checkout instead of the installed app.
#[must_use]
fn registers_on_start() -> bool {
    !crate::host::DEV_BUILD
}

/// Runs `<bridge> install` on a thread of its own, so startup never waits on it. The command
/// is idempotent: it writes the same manifests and registry values each time, which also
/// repairs a registration that a browser update or a moved install broke. Under a per-machine
/// install it writes nothing for the account, and only removes the account's own registration
/// and any that names a bridge which no longer exists, since those would hide the machine one.
/// Failures are logged.
///
/// `find` picks the bridge to register, on that thread (under an AppImage it copies one out
/// first, see [`crate::appimage`]); `None` registers nothing.
fn register_in_background(find: impl FnOnce() -> Option<PathBuf> + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("register-bridge".into())
        .spawn(move || {
            let Some(bridge) = find() else {
                return;
            };
            match run_bridge(&bridge, "install") {
                Ok(()) => tracing::info!("registered the browser bridge {}", bridge.display()),
                Err(e) => tracing::warn!("{e}"),
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("could not register the browser bridge: {e}");
    }
}

/// Registers the bridge beside the running app, in the background, unless this is a debug build
/// (`registers_on_start`). Under an AppImage a private copy in `data_dir` is registered.
pub fn register_on_start(data_dir: &Path) {
    if !registers_on_start() {
        tracing::info!("debug build: not registering the browser bridge");
        return;
    }
    #[cfg(unix)]
    let private_dir = data_dir.join("bin");
    #[cfg(not(unix))]
    let _ = data_dir;
    register_in_background(move || {
        let app_exe = std::env::current_exe()
            .map_err(|e| tracing::warn!("could not find the app's own file: {e}"))
            .ok()?;
        // An AppImage's bundled bridge sits in a mount that goes away when the app exits.
        #[cfg(unix)]
        let chosen = match crate::appimage::running_appimage() {
            Some(appimage) => bundled_bridge(&app_exe).and_then(|bundled| {
                crate::appimage::install_private_bridge(&bundled, &appimage, &private_dir)
                    .map_err(BridgeError::from)
            }),
            None => bridge_to_register(&app_exe),
        };
        #[cfg(not(unix))]
        let chosen = bridge_to_register(&app_exe);
        chosen.map_err(|e| tracing::warn!("{e}")).ok()
    });
}

/// Runs the bridge with one subcommand (`install` or `uninstall`) and waits for it.
fn run_bridge(bridge: &Path, subcommand: &str) -> Result<(), BridgeError> {
    if !bridge.is_file() {
        return Err(BridgeError::Missing(bridge.to_owned()));
    }
    let mut command = Command::new(bridge);
    command
        .arg(subcommand)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command.output().map_err(|source| BridgeError::Start {
        bridge: bridge.to_owned(),
        source,
    })?;
    if output.status.success() {
        return Ok(());
    }
    Err(BridgeError::Failed {
        bridge: bridge.to_owned(),
        subcommand: subcommand.to_owned(),
        status: output.status,
        output: what_it_said(&output.stdout, &output.stderr),
    })
}

/// A failed step of `install` is written to standard output as part of its report, and anything
/// else to standard error, so a failure's reason may be in either.
fn what_it_said(stdout: &[u8], stderr: &[u8]) -> String {
    let (stdout, stderr) = (
        String::from_utf8_lossy(stdout),
        String::from_utf8_lossy(stderr),
    );
    [stdout.trim(), stderr.trim()]
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use wirecatch_protocol::frame;
    use wirecatch_protocol::wire::{Call, Hello, Message, Outcome, Reply};

    async fn request(client: &mut Connection, id: u64, call: Call) -> Outcome {
        frame::write_async(client, &Message::Request { id, call })
            .await
            .unwrap_or_else(|e| panic!("could not write request {id}: {e}"));
        match frame::read_async(client)
            .await
            .unwrap_or_else(|e| panic!("could not read response to {id}: {e}"))
        {
            Some(Message::Response {
                id: received,
                outcome,
            }) if received == id => outcome,
            other => panic!("expected the response to {id}, got {other:?}"),
        }
    }

    async fn check_recovered(endpoint: &wirecatch_ipc::Endpoint, hello: Hello, manager: &Manager) {
        let mut client = wirecatch_ipc::connect(endpoint)
            .await
            .unwrap_or_else(|e| panic!("could not reconnect to the recovered server: {e}"));
        let Outcome::Ok(Reply::Hello(hello)) = request(&mut client, 2, Call::Hello(hello)).await
        else {
            panic!("the recovered server did not accept hello");
        };
        assert_eq!(hello.protocol_version, wirecatch_protocol::PROTOCOL_VERSION);
        let Outcome::Ok(Reply::Queues(queues)) = request(&mut client, 3, Call::ListQueues).await
        else {
            panic!("the recovered server did not return its queues");
        };
        assert_eq!(queues, manager.queue_summaries());
        assert!(
            queues
                .iter()
                .any(|queue| queue.id == wirecatch_protocol::DEFAULT_QUEUE_ID)
        );
    }

    #[test]
    fn a_failed_step_keeps_what_the_bridge_reported_on_either_output() {
        assert_eq!(
            what_it_said(b"Edge: not written\n", b""),
            "Edge: not written"
        );
        assert_eq!(what_it_said(b"", b" boom\n"), "boom");
        assert_eq!(what_it_said(b"Edge\n", b"boom\n"), "Edge\nboom");
    }

    #[test]
    fn a_refused_client_does_not_pause_the_next_accept() {
        let refused = IpcError::PeerRefused {
            peer: "another user account (uid 1001)".into(),
        };
        assert_eq!(backoff_after(&refused), None);
        let failed = IpcError::Io {
            context: "A client failed to connect".into(),
            source: std::io::Error::from(std::io::ErrorKind::BrokenPipe),
        };
        assert_eq!(backoff_after(&failed), Some(ACCEPT_BACKOFF));
    }

    #[test]
    fn the_bridge_sits_next_to_the_app() {
        let app = Path::new("install").join(wirecatch_product::APP_FILE_NAME);
        let bridge = bridge_path(&app).unwrap();
        assert_eq!(bridge, Path::new("install").join(BRIDGE_FILE_NAME));
    }

    #[test]
    fn a_bridge_in_a_temporary_folder_is_never_registered() {
        let in_temp = std::env::temp_dir().join("x").join("wirecatch-app");
        assert!(bridge_to_register(&in_temp).is_err());
        let mount = Path::new("/tmp/.mount_Wirecatch/usr/bin/wirecatch-app");
        assert!(bridge_to_register(mount).is_err());
        let installed = Path::new("/opt/wirecatch/wirecatch-app");
        assert_eq!(
            bridge_to_register(installed).unwrap(),
            Path::new("/opt/wirecatch").join(BRIDGE_FILE_NAME)
        );
    }

    #[cfg(unix)]
    #[test]
    fn under_an_appimage_the_private_copy_is_registered() {
        let dir = tempfile::tempdir().unwrap();
        let mount = dir.path().join(".mount_Wirecatch").join("usr").join("bin");
        std::fs::create_dir_all(&mount).unwrap();
        std::fs::write(mount.join(BRIDGE_FILE_NAME), b"bridge").unwrap();
        let private = dir.path().join("data").join("bin");
        let app_exe = mount.join("wirecatch-app");
        assert!(bridge_to_register(&app_exe).is_err());
        let chosen = crate::appimage::install_private_bridge(
            &bundled_bridge(&app_exe).unwrap(),
            Path::new("/opt/Wirecatch.AppImage"),
            &private,
        )
        .unwrap();
        assert_eq!(chosen, private.join(BRIDGE_FILE_NAME));
    }

    #[tokio::test]
    async fn without_a_manager_every_request_gets_a_clear_error() {
        use wirecatch_protocol::frame;
        use wirecatch_protocol::wire::{
            Call, ClientKind, ErrorCode, Hello, Message, Outcome, ProtocolError,
        };

        let (mut client, server) = tokio::io::duplex(64 * wirecatch_engine::units::KIB_USIZE);
        let serving =
            tokio::spawn(async move { answer_unavailable(server, "The disk is full.").await });
        let hello = Message::Request {
            id: 7,
            call: Call::Hello(Hello {
                client: ClientKind::Extension,
                client_version: "1".into(),
                protocol_version: wirecatch_protocol::MIN_PROTOCOL_VERSION,
                max_protocol_version: Some(wirecatch_protocol::PROTOCOL_VERSION),
                private_session: None,
                start_app: true,
                page_reads: None,
            }),
        };
        frame::write_async(&mut client, &hello).await.unwrap();
        let answer: Option<Message> = frame::read_async(&mut client).await.unwrap();
        match answer {
            Some(Message::Response {
                id: 7,
                outcome: Outcome::Err(ProtocolError { code, message }),
            }) => {
                assert_eq!(code, ErrorCode::AppUnavailable);
                assert!(message.contains("The disk is full."), "{message}");
            }
            other => panic!("expected an error, got {other:?}"),
        }
        drop(client);
        serving.await.unwrap().unwrap();
    }

    /// A request this app cannot read whole, such as a call from a newer extension, still gets
    /// the clear error, and the connection stays for the next one (D32.4).
    #[tokio::test]
    async fn without_a_manager_an_unreadable_request_does_not_end_the_connection() {
        use tokio::io::AsyncWriteExt;
        use wirecatch_protocol::frame;
        use wirecatch_protocol::wire::{Call, ErrorCode, Message, Outcome};

        let (mut client, server) = tokio::io::duplex(64 * wirecatch_engine::units::KIB_USIZE);
        let serving =
            tokio::spawn(async move { answer_unavailable(server, "The disk is full.").await });
        for body in [
            &br#"{"kind":"request","id":3,"call":{"method":"teleport","params":{"to":"mars"}}}"#[..],
            br#"{"kind":"request","id":4,"call":{"method":"add_download","params":{"url":3}}}"#,
            b"not json",
            br#"{"kind":"event","event":{"type":"queues_changed","data":[]}}"#,
        ] {
            let mut framed = frame::length_prefix(body.len()).unwrap().to_vec();
            framed.extend_from_slice(body);
            client.write_all(&framed).await.unwrap();
        }
        frame::write_async(
            &mut client,
            &Message::Request {
                id: 5,
                call: Call::ListQueues,
            },
        )
        .await
        .unwrap();
        for expected in [3, 4, 5] {
            let answer: Option<Message> = frame::read_async(&mut client).await.unwrap();
            match answer {
                Some(Message::Response {
                    id,
                    outcome: Outcome::Err(error),
                }) if id == expected => assert_eq!(error.code, ErrorCode::AppUnavailable),
                other => panic!("expected an error for {expected}, got {other:?}"),
            }
        }
        drop(client);
        serving.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn stopping_the_server_ends_its_open_connections() {
        use tokio::io::AsyncReadExt;
        use wirecatch_ipc::Endpoint;
        use wirecatch_protocol::wire::ErrorCode;
        use wirecatch_test_support::{PATIENCE, private_dir};

        let dir = private_dir("bridge-stop").unwrap();
        let endpoint = Endpoint::from_raw(dir.endpoint_name());
        let listener = Listener::bind(&endpoint).unwrap();
        let serving = tokio::spawn(async move {
            let mut listener = listener;
            serve_unavailable(&mut listener, "The disk is full.".into()).await;
        });
        let mut client = tokio::time::timeout(PATIENCE, async {
            let mut client = wirecatch_ipc::connect(&endpoint).await.unwrap();
            let Outcome::Err(error) = request(&mut client, 1, Call::ListQueues).await else {
                panic!("the running endpoint did not return its unavailable error");
            };
            assert_eq!(error.code, ErrorCode::AppUnavailable);
            client
        })
        .await
        .expect("the endpoint did not serve a client");

        serving.abort();
        assert!(serving.await.unwrap_err().is_cancelled());
        let mut rest = Vec::new();
        let read = tokio::time::timeout(PATIENCE, client.read_to_end(&mut rest))
            .await
            .expect("the connection outlived its server");
        assert_eq!(read.unwrap(), 0, "received data after the response");
    }

    #[tokio::test]
    async fn the_browser_is_served_once_a_failed_open_succeeds() {
        use crate::host::Core;
        use tokio::sync::Notify;
        use wirecatch_core::{KnownFolders, ManagerConfig};
        use wirecatch_ipc::Endpoint;
        use wirecatch_protocol::wire::{ClientKind, ErrorCode};
        use wirecatch_protocol::{MIN_PROTOCOL_VERSION, PROTOCOL_VERSION};
        use wirecatch_test_support::{PATIENCE, private_dir};

        tokio::time::timeout(PATIENCE, async {
            let dir = private_dir("bridge-opens-late").unwrap();
            let data = dir.path().join("data");
            std::fs::write(&data, b"file where the data folder should be").unwrap();
            let mut config = ManagerConfig::new(data.clone(), KnownFolders::under_home(dir.path()));
            config.addon_sources.ytdlp_releases = None;
            let core = Core::new(config);
            let Err(unopened) = core.opened().await else {
                panic!("the data folder could not be opened over an existing file");
            };
            assert!(!unopened.another_copy);

            let endpoint = Endpoint::from_raw(dir.endpoint_name());
            let listener = Listener::bind(&endpoint).unwrap();
            let subscribed = Notify::new();
            let ready = async {
                subscribed.notified().await;
                core.when_opened().await
            };
            let mut serving = std::pin::pin!(serve_once_opened(
                ready,
                listener,
                unopened.reason.message.clone(),
            ));
            let hello = Hello {
                client: ClientKind::Extension,
                client_version: "1".into(),
                protocol_version: MIN_PROTOCOL_VERSION,
                max_protocol_version: Some(PROTOCOL_VERSION),
                private_session: None,
                start_app: true,
                page_reads: None,
            };
            tokio::select! {
                () = &mut serving => panic!("the unavailable server stopped"),
                () = async {
                    let mut client = wirecatch_ipc::connect(&endpoint).await.unwrap();
                    let Outcome::Err(error) =
                        request(&mut client, 1, Call::Hello(hello.clone())).await
                    else {
                        panic!("the browser was not told why opening failed");
                    };
                    assert_eq!(error.code, ErrorCode::AppUnavailable);
                    assert!(error.message.contains(&unopened.reason.message));
                } => {}
            }

            std::fs::remove_file(&data).unwrap();
            core.try_again();
            let manager = core.opened().await.expect("the data folder is available");
            subscribed.notify_one();
            // Poll the ready server before reconnecting, so this client cannot enter the retiring unavailable loop.
            tokio::select! {
                biased;
                () = &mut serving => panic!("the recovered server stopped"),
                () = check_recovered(&endpoint, hello, manager) => {}
            }
            manager.shutdown().await;
        })
        .await
        .expect("the browser did not complete the recovery exchange");
    }

    #[test]
    fn a_missing_bridge_is_reported_plainly() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join(BRIDGE_FILE_NAME);
        let err = run_bridge(&missing, "install").unwrap_err();
        assert!(matches!(err, BridgeError::Missing(_)));
        assert!(err.to_string().contains("missing"));
        assert!(!err.to_string().contains('\u{2014}'));
    }
}
