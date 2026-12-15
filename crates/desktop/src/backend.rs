//! The download manager behind every window: opened on a Tokio runtime of its own, since GPUI's
//! executor is not Tokio's, and reached from the interface through [`Backend::run`]. Once the
//! library is listening, it also serves the browser bridge.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::{AnyWindowHandle, App, Global};
use tokio::sync::Notify;
use wirecatch_core::{KnownFolders, Manager, ManagerConfig};
use wirecatch_ipc::Listener;
use wirecatch_protocol::wire::ProtocolError;
use wirecatch_shell::host::{self, Core, Unopened};
use wirecatch_shell::launch::Launch;
use wirecatch_shell::{bridge, quit};

/// The manager this process hosts and the runtime its work runs on.
pub struct Backend {
    runtime: tokio::runtime::Runtime,
    core: Arc<Core>,
    /// The bridge must wait for the library's event receiver, not just an open manager (D103).
    pub(crate) library_subscribed: Arc<Notify>,
    /// Serves the browser, and holds the endpoint a second launch looks for.
    serving: Option<tokio::task::JoinHandle<()>>,
}

impl Global for Backend {}

impl Backend {
    /// The runtime the manager's work runs on.
    ///
    /// # Errors
    ///
    /// The system refused threads.
    pub fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("wirecatch-core")
            .build()
    }

    /// Begins opening the manager in the background, so the first window never waits on the
    /// data folder or the database, then serves the browser on `listener`; registers the bridge
    /// with the browsers.
    pub fn start(
        runtime: tokio::runtime::Runtime,
        listener: Option<Listener>,
        launch: Launch,
    ) -> Self {
        let core = Arc::new(Core::preparing(|| {
            let config = config();
            bridge::register_on_start(&config.data_dir);
            config
        }));
        let library_subscribed = Arc::new(Notify::new());
        let serving = runtime.spawn(serve(
            Arc::clone(&core),
            Arc::clone(&library_subscribed),
            listener,
            launch,
        ));
        Self {
            runtime,
            core,
            library_subscribed,
            serving: Some(serving),
        }
    }

    /// A test backend with the usual workers and no manager open yet.
    #[cfg(test)]
    pub fn unopened() -> Self {
        Self::unopened_on(Self::runtime().expect("a test runtime"))
    }

    /// A test backend on the supplied runtime, without starting the manager.
    #[cfg(test)]
    pub fn unopened_on(runtime: tokio::runtime::Runtime) -> Self {
        Self {
            runtime,
            core: Arc::new(Core::preparing(config)),
            library_subscribed: Arc::default(),
            serving: None,
        }
    }

    /// Stops serving the browser; the returned future ends once the endpoint is free for a new
    /// copy of the app to claim.
    pub fn free_endpoint(cx: &mut App) -> impl Future<Output = ()> + use<> {
        let serving = cx.global_mut::<Self>().serving.take();
        async move {
            if let Some(serving) = serving {
                serving.abort();
                // Ends once the task, and the listener it holds, is dropped.
                if let Err(ended) = serving.await
                    && ended.is_panic()
                {
                    tracing::warn!("serving the browser panicked: {ended}");
                }
            }
        }
    }

    /// The manager if it has opened, and the runtime its work runs on, for work that cannot
    /// wait for it.
    pub fn now(cx: &App) -> (Option<Manager>, tokio::runtime::Handle) {
        let backend = cx.global::<Self>();
        (
            backend.core.get().cloned(),
            backend.runtime.handle().clone(),
        )
    }

    /// Stops the manager so every download continues next time, waiting for one still opening.
    pub fn stop(cx: &App) -> tokio::task::JoinHandle<()> {
        let backend = cx.global::<Self>();
        let core = Arc::clone(&backend.core);
        backend
            .runtime
            .spawn(async move { quit::stop(&core).await })
    }

    /// Runs `work` with the manager on the runtime, once it has opened; its result comes back
    /// to whichever executor awaits the handle.
    pub fn run<T, F, Fut>(cx: &App, work: F) -> tokio::task::JoinHandle<Result<T, Unopened>>
    where
        T: Send + 'static,
        F: FnOnce(Manager) -> Fut + Send + 'static,
        Fut: Future<Output = T> + Send + 'static,
    {
        let backend = cx.global::<Self>();
        let core = Arc::clone(&backend.core);
        backend.runtime.spawn(async move {
            let manager = core.opened().await?.clone();
            Ok(work(manager).await)
        })
    }
}

/// Runs `work` once the manager has opened, however late; this alone does not open it.
pub fn once_opened<F, Fut>(cx: &App, work: F)
where
    F: FnOnce(Manager) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let backend = cx.global::<Backend>();
    let core = Arc::clone(&backend.core);
    // Ends with the runtime, as the app quits.
    drop(backend.runtime.spawn(async move {
        let manager = core.when_opened().await.clone();
        work(manager).await;
    }));
}

/// Lets the next use of the manager open it again, after an open failed.
pub fn try_opening_again(cx: &App) {
    cx.global::<Backend>().core.try_again();
}

/// What a [`Backend::run`] of a command comes to.
pub type Done<T> = Result<Result<Result<T, ProtocolError>, Unopened>, tokio::task::JoinError>;

/// What the manager answered, or why it could not; `None` when the work stopped before it could.
pub fn answer<T>(done: Done<T>) -> Option<Result<T, ProtocolError>> {
    match done {
        Ok(Ok(answered)) => Some(answered),
        Ok(Err(unopened)) => Some(Err(unopened.reason)),
        Err(e) => {
            tracing::error!("work on the manager stopped unexpectedly: {e}");
            None
        }
    }
}

/// [`answer`], with a refusal in the words to show.
pub fn said<T>(done: Done<T>) -> Option<Result<T, String>> {
    answer(done).map(|answered| answered.map_err(|refused| refused.message))
}

/// Runs a command on the manager; a refusal shows as a notification in `window`.
pub fn command<F, Fut>(window: AnyWindowHandle, cx: &mut App, work: F)
where
    F: FnOnce(Manager) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), ProtocolError>> + Send + 'static,
{
    command_saying(window, cx, work, |()| None);
}

/// [`command`], with what `say` makes of the answer shown as a notification too.
pub fn command_saying<T, F, Fut>(
    window: AnyWindowHandle,
    cx: &mut App,
    work: F,
    say: impl FnOnce(T) -> Option<String> + 'static,
) where
    T: Send + 'static,
    F: FnOnce(Manager) -> Fut + Send + 'static,
    Fut: Future<Output = Result<T, ProtocolError>> + Send + 'static,
{
    let done = Backend::run(cx, work);
    cx.spawn(async move |cx| {
        let told = match said(done.await) {
            Some(Ok(answered)) => say(answered),
            Some(Err(refused)) => Some(refused),
            None => None,
        };
        let Some(refused) = told else {
            return;
        };
        crate::closing::may_have_closed(
            window.update(cx, |_, window, cx| window.push_notification(refused, cx)),
        );
    })
    .detach();
}

/// The window to tell something in. None is active while the app is in the background, as when a
/// system dialog has just closed. Only Kit roots host notifications, not the tray popup.
#[must_use]
pub fn window_in_front(cx: &App) -> Option<AnyWindowHandle> {
    let hosts_notifications =
        |window: &AnyWindowHandle| window.downcast::<gpui_kit::base::Root>().is_some();
    cx.active_window()
        .filter(hosts_notifications)
        .or_else(|| cx.windows().into_iter().find(hosts_notifications))
}

/// [`command`] for work that does not wait.
pub fn act(
    window: AnyWindowHandle,
    cx: &mut App,
    work: impl FnOnce(&Manager) -> Result<(), ProtocolError> + Send + 'static,
) {
    command(window, cx, move |manager| async move { work(&manager) });
}

async fn ready_to_serve<'a>(core: &'a Core, subscribed: &Notify) -> &'a Manager {
    subscribed.notified().await;
    core.when_opened().await
}

/// Serves the browser once the library is listening, or tells it why the manager could not open.
async fn serve(
    core: Arc<Core>,
    subscribed: Arc<Notify>,
    listener: Option<Listener>,
    launch: Launch,
) {
    let ready = ready_to_serve(&core, &subscribed);
    match core.opened().await {
        Ok(_) => {
            if let Some(listener) = listener {
                bridge::serve(listener, ready.await.clone()).await;
            }
        }
        // Past the endpoint beside an elevated copy, whose pipe keeps the probe out (D41.8).
        Err(unopened) if unopened.another_copy => {
            tracing::error!("{}; this copy exits", unopened.reason);
            drop(listener);
            if let Err(failed) =
                tokio::task::spawn_blocking(move || launch.say_already_running()).await
            {
                tracing::warn!("could not say another copy is running: {failed}");
            }
            std::process::exit(0);
        }
        Err(unopened) => {
            if let Some(listener) = listener {
                bridge::serve_once_opened(ready, listener, unopened.reason.message.clone()).await;
            }
        }
    }
}

/// Where the manager keeps its data and which folders it saves to. Blocks on the disk: it may
/// move the data folder (`host::data_dir`).
fn config() -> ManagerConfig {
    let local = dirs::data_local_dir().unwrap_or_default();
    let roaming = dirs::data_dir().unwrap_or_else(|| local.clone());
    let data_dir = host::data_dir(&local, &roaming);
    let home = dirs::home_dir().unwrap_or_else(|| data_dir.clone());
    manager_config(data_dir, host::known_folders(&home))
}

fn manager_config(data_dir: PathBuf, folders: KnownFolders) -> ManagerConfig {
    ManagerConfig::new(data_dir, folders)
        .with_official_suffix_list()
        .with_official_app_releases()
        .with_official_proxy_test()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_names_every_official_online_source() {
        let root = wirecatch_test_support::private_dir("app-config").unwrap();
        let data_dir = root.path().join("data");
        let folders = KnownFolders::under_home(&root.path().join("home"));
        let config = manager_config(data_dir.clone(), folders.clone());
        assert_eq!(config.data_dir, data_dir);
        assert_eq!(config.folders, folders.protecting(data_dir));
        assert_eq!(
            config.suffix_list_source.as_ref().map(url::Url::as_str),
            Some(wirecatch_core::PUBLIC_SUFFIX_LIST_URL)
        );
        assert!(config.app_releases.is_some());
        assert_eq!(
            config.proxy_test_url.as_ref().map(url::Url::as_str),
            Some(wirecatch_core::PROXY_TEST_URL)
        );
    }

    #[gpui_kit::test]
    fn a_second_launch_waits_for_the_library_to_subscribe(cx: &mut gpui_kit::TestAppContext) {
        use std::cell::RefCell;
        use std::rc::Rc;

        use wirecatch_core::KnownFolders;
        use wirecatch_test_support::{PATIENCE, private_dir};

        use crate::library::{Asked, Library};

        let dir = private_dir("launch-before-library").unwrap();
        let mut config = ManagerConfig::new(
            dir.path().join("data"),
            KnownFolders::under_home(dir.path()),
        );
        config.addon_sources.ytdlp_releases = None;
        let core = Arc::new(Core::new(config));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let manager = runtime.block_on(core.opened()).unwrap();
        let _other_observer = manager.subscribe();
        let subscribed = Arc::new(Notify::new());
        let mut ready = std::pin::pin!(ready_to_serve(&core, &subscribed));
        runtime.block_on(async {
            tokio::select! {
                biased;
                _ = &mut ready => panic!("the library is not listening yet"),
                () = std::future::ready(()) => {}
            }
        });

        let asked = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&asked);
        let library = cx.update(|cx| {
            cx.set_global(Backend {
                runtime,
                core: Arc::clone(&core),
                library_subscribed: Arc::clone(&subscribed),
                serving: None,
            });
            let library = Library::new(cx);
            crate::download_windows::init(&library, cx);
            cx.subscribe(&library, move |_, request: &Asked, _| match request {
                Asked::Links(links) => seen.borrow_mut().extend(links.iter().cloned()),
                Asked::Window => seen.borrow_mut().push("window".to_owned()),
                _ => panic!("unexpected request"),
            })
            .detach();
            library.downgrade()
        });
        // Send both commands before GPUI has processed the first snapshot.
        cx.update(|cx| {
            cx.global::<Backend>().runtime.block_on(async {
                let manager = tokio::time::timeout(PATIENCE, ready).await.unwrap();
                manager.request_links(vec!["https://example.test/file".to_owned()]);
                manager.request_window();
            });
        });
        cx.run_until_parked();
        // Release the windows' library and wake its listener here, before the database
        // thread can wake it by dropping the last sender.
        let backend = cx.update(|cx| {
            let backend = cx.remove_global::<Backend>();
            cx.clear_globals();
            backend
        });
        assert!(library.upgrade().is_none());
        manager.request_window();
        cx.run_until_parked();
        backend.runtime.block_on(quit::stop(&core));
        assert_eq!(*asked.borrow(), ["https://example.test/file", "window"]);
    }
}
