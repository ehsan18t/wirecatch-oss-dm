//! The tray icon (D104): its menu (Open, New download, the downloads folder, Pause all, Resume
//! all, Queues, Speed limit, Proxy, Quit), a left click that opens the window, and a tooltip with
//! the live speed or why the download list could not open.

#[cfg(any(windows, test))]
mod popup;

use gpui_kit::{App, AppContext as _, Entity, Global};
use tokio::sync::mpsc::error::SendError;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use wirecatch_core::Manager;
use wirecatch_download_list::Group;
use wirecatch_protocol::wire::{ErrorCode, ProtocolError};
use wirecatch_shell::activity::tooltip;
use wirecatch_shell::api;
use wirecatch_shell::tray::{Choice, Shell, TrayAction, perform, problem_tooltip, still_starting};
use wirecatch_shell::tray_proxy;
use wirecatch_shell::tray_queues;
use wirecatch_shell::tray_speed;

use crate::backend::Backend;
use crate::library::{Asked, Library, Loaded, Revisions};
use crate::{lifecycle, links, main_window, notices};

const ICON_PNG: &[u8] = include_bytes!("../assets/icons/32x32.png");
const NO_DEFAULT_FOLDER: &str =
    "Your download folder cannot be found. Choose another in Settings > Files.";

/// The icon in the tray, with what it shows now, so it is changed only when that changes.
struct Tray {
    icon: TrayIcon,
    library: Entity<Library>,
    tooltip: String,
    choices: Entity<Choices>,
    #[cfg(windows)]
    clicks: tokio::sync::mpsc::UnboundedSender<Clicked>,
    #[cfg(windows)]
    opening: bool,
    /// What `choices` were read from.
    read_from: Option<Revisions>,
}

/// The menu's submenus, empty until the manager has opened.
#[derive(Default, PartialEq, Eq)]
struct Choices {
    queues: Vec<Choice>,
    speeds: Vec<Choice>,
    proxies: Vec<Choice>,
}

impl Global for Tray {}

/// What was clicked, sent from the tray's own thread or window procedure.
enum Clicked {
    Icon,
    Menu(String),
    #[cfg(any(windows, test))]
    Context(tray_icon::dpi::PhysicalPosition<f64>),
}

fn icon_click(event: &TrayIconEvent) -> Option<Clicked> {
    match event {
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } => Some(Clicked::Icon),
        #[cfg(any(windows, test))]
        TrayIconEvent::Click {
            button: MouseButton::Right,
            button_state: MouseButtonState::Up,
            position,
            rect,
            ..
        } => {
            // Keyboard invocation can leave the cursor on another monitor.
            let origin = rect.position;
            let (w, h) = (f64::from(rect.size.width), f64::from(rect.size.height));
            let mut anchor = *position;
            if w > 0.
                && h > 0.
                && (!(origin.x..origin.x + w).contains(&position.x)
                    || !(origin.y..origin.y + h).contains(&position.y))
            {
                anchor.x = origin.x + w / 2.;
                anchor.y = origin.y + h / 2.;
            }
            Some(Clicked::Context(anchor))
        }
        _ => None,
    }
}

/// Puts the icon in the tray, following `library`. Without one, closing the window quits.
pub fn start(library: &Entity<Library>, cx: &mut App) {
    let icon = match build() {
        Ok(icon) => icon,
        Err(e) => {
            tracing::warn!("no tray icon, so closing the window quits: {e}");
            return;
        }
    };
    let (clicks, mut clicked) = tokio::sync::mpsc::unbounded_channel();
    let menu_clicks = clicks.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        app_may_be_quitting(&menu_clicks.send(Clicked::Menu(event.id.0)));
    }));
    #[cfg(windows)]
    let commands = clicks.clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let Some(click) = icon_click(&event) {
            app_may_be_quitting(&clicks.send(click));
        }
    }));
    let choices = cx.new(|_| Choices::default());
    cx.set_global(Tray {
        icon,
        library: library.clone(),
        tooltip: String::new(),
        choices,
        #[cfg(windows)]
        clicks: commands,
        #[cfg(windows)]
        opening: false,
        read_from: None,
    });
    cx.spawn(async move |cx| {
        while let Some(click) = clicked.recv().await {
            cx.update(|cx| on_click(click, cx));
        }
    })
    .detach();
    cx.observe(library, |library, cx| follow(&library, cx))
        .detach();
    follow(library, cx);
}

/// A click that comes after the app stopped reading clicks, while it quits, has nothing to do.
fn app_may_be_quitting(sent: &Result<(), SendError<Clicked>>) {
    let (Ok(()) | Err(_)) = sent;
}

/// Whether the icon is in the tray.
pub fn exists(cx: &App) -> bool {
    cx.has_global::<Tray>()
}

/// Takes the icon out of the tray.
pub fn remove(cx: &mut App) {
    if exists(cx) {
        cx.remove_global::<Tray>();
    }
}

fn build() -> Result<TrayIcon, String> {
    let menu = menu(&Choices::default()).map_err(|e| e.to_string())?;
    TrayIconBuilder::new()
        .with_icon(icon()?)
        .with_tooltip(tooltip(0, 0))
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_menu_on_right_click(!cfg!(windows))
        .build()
        .map_err(|e| e.to_string())
}

fn icon() -> Result<Icon, String> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(ICON_PNG))
        .read_info()
        .map_err(|e| e.to_string())?;
    let size = reader
        .output_buffer_size()
        .ok_or("the tray icon is too large")?;
    let mut rgba = vec![0; size];
    let frame = reader.next_frame(&mut rgba).map_err(|e| e.to_string())?;
    if frame.color_type != png::ColorType::Rgba || frame.bit_depth != png::BitDepth::Eight {
        return Err("the tray icon is not 8-bit RGBA".to_owned());
    }
    rgba.truncate(frame.buffer_size());
    Icon::from_rgba(rgba, frame.width, frame.height).map_err(|e| e.to_string())
}

/// A name as the menu shows it: a lone `&` would mark the next letter as the item's access key.
fn menu_text(name: &str) -> String {
    name.replace('&', "&&")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Queues,
    Speed,
    Proxy,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Self::Queues => "Queues",
            Self::Speed => "Speed limit",
            Self::Proxy => "Proxy",
        }
    }

    fn items(self, choices: &Choices) -> &[Choice] {
        match self {
            Self::Queues => &choices.queues,
            Self::Speed => &choices.speeds,
            Self::Proxy => &choices.proxies,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    Action(TrayAction),
    Submenu(Section),
}

impl Entry {
    const ALL: [Self; 9] = [
        Self::Action(TrayAction::Open),
        Self::Action(TrayAction::NewDownload),
        Self::Action(TrayAction::OpenFolder),
        Self::Action(TrayAction::PauseAll),
        Self::Action(TrayAction::ResumeAll),
        Self::Submenu(Section::Queues),
        Self::Submenu(Section::Speed),
        Self::Submenu(Section::Proxy),
        Self::Action(TrayAction::Quit),
    ];

    fn starts_group(self) -> bool {
        matches!(
            self,
            Self::Action(TrayAction::PauseAll | TrayAction::Quit) | Self::Submenu(Section::Speed)
        )
    }
}

/// The system menu, also kept attached on Windows as a fallback.
fn menu(choices: &Choices) -> tray_icon::menu::Result<Menu> {
    let menu = Menu::new();
    for entry in Entry::ALL {
        if entry.starts_group() {
            menu.append(&PredefinedMenuItem::separator())?;
        }
        match entry {
            Entry::Action(a) => menu.append(&MenuItem::with_id(a.id(), a.label(), true, None))?,
            Entry::Submenu(section) => {
                let items = section.items(choices);
                let submenu = Submenu::new(section.label(), !items.is_empty());
                for item in items {
                    submenu.append(&CheckMenuItem::with_id(
                        item.id.as_str(),
                        menu_text(&item.label),
                        true,
                        item.checked,
                        None,
                    ))?;
                }
                menu.append(&submenu)?;
            }
        }
    }
    Ok(menu)
}

/// Shows the library's speed, or why it could not open, and its queues, speed limit and proxies.
fn follow(library: &Entity<Library>, cx: &mut App) {
    let library = library.read(cx);
    let tooltip = match &library.loaded {
        Loaded::Failed(reason) => problem_tooltip(&reason.message),
        Loaded::Loading | Loaded::Ready => {
            let tally = library.downloads.tally();
            tooltip(tally.in_group(Group::Downloading), tally.speed)
        }
    };
    let revisions = library.revisions;
    let Some(tray) = cx.try_global::<Tray>() else {
        return;
    };
    let choices = (tray.read_from != Some(revisions)).then(|| {
        library
            .settings
            .as_ref()
            .map_or_default(|settings| Choices {
                queues: tray_queues::items(&library.queues),
                speeds: tray_speed::items(settings.global_speed_limit),
                proxies: tray_proxy::items(&settings.proxy, &library.proxies),
            })
    });
    let new_tooltip = tray.tooltip != tooltip;
    let new_choices = choices.filter(|choices| tray.choices.read(cx) != choices);
    let tray = cx.global_mut::<Tray>();
    tray.read_from = Some(revisions);
    if new_tooltip {
        if let Err(e) = tray.icon.set_tooltip(Some(&tooltip)) {
            tracing::debug!("could not change the tray tooltip: {e}");
        }
        tray.tooltip = tooltip;
    }
    if let Some(choices) = new_choices {
        match menu(&choices) {
            Ok(menu) => tray.icon.set_menu(Some(Box::new(menu))),
            Err(e) => tracing::debug!("could not change the tray menu: {e}"),
        }
        let model = tray.choices.clone();
        model.update(cx, |current, cx| {
            *current = choices;
            cx.notify();
        });
    }
}

struct AppShell<'a>(&'a mut App);

impl Shell for AppShell<'_> {
    fn open_window(&mut self) {
        main_window::bring_up(&Asked::Window, self.0);
    }

    fn quit(&mut self) {
        lifecycle::quit(self.0);
    }

    fn new_download(&mut self) {
        let copied = self
            .0
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        main_window::bring_up(&Asked::Links(links::pasted(&copied)), self.0);
    }

    fn open_folder(&mut self, folder: &std::path::Path) {
        // Opening a file "with the system" runs it: only a folder is opened. Checked off the
        // main thread, as a folder on an unreachable share holds the check for seconds.
        let folder = folder.to_path_buf();
        let checked = self
            .0
            .background_executor()
            .spawn(async move { folder.is_dir().then_some(folder) });
        self.0
            .spawn(async move |cx| {
                if let Some(folder) = checked.await {
                    cx.update(|cx| cx.open_with_system(&folder));
                } else {
                    tracing::warn!("the default download folder is not a folder on this computer");
                    cx.update(|cx| notices::could_not(api::failed(NO_DEFAULT_FOLDER), cx));
                }
            })
            .detach();
    }
}

fn on_click(click: Clicked, cx: &mut App) {
    if !exists(cx) || lifecycle::is_quitting(cx) {
        return;
    }
    let id = match click {
        #[cfg(windows)]
        Clicked::Context(anchor) => return popup::show(anchor, cx),
        #[cfg(all(test, not(windows)))]
        Clicked::Context(_) => return,
        Clicked::Icon => return main_window::bring_up(&Asked::Window, cx),
        Clicked::Menu(id) => id,
    };
    let (manager, runtime) = Backend::now(cx);
    // Pausing and resuming start and stop downloads, which run on the manager's runtime.
    let _inside = runtime.enter();
    if let Some(answer) = choose(&id, manager.as_ref()) {
        // The menu flips a ticked item itself before it tells the app.
        put_ticks_back(cx);
        if let Err(refused) = answer {
            tell(refused, cx);
        }
        return;
    }
    let Some(action) = TrayAction::from_id(&id) else {
        return;
    };
    if let Err(refused) = perform(action, manager.as_ref(), &mut AppShell(cx)) {
        tell(refused, cx);
    }
}

/// Carries out menu item `id` if it is one of the submenus' choices.
fn choose(id: &str, manager: Option<&Manager>) -> Option<Result<(), ProtocolError>> {
    let ready = || manager.ok_or_else(still_starting);
    if let Some(proxy) = tray_proxy::proxy_of(id) {
        return Some(ready().and_then(|manager| tray_proxy::switch(manager, proxy)));
    }
    if let Some(limit) = tray_speed::limit_of(id) {
        return Some(ready().and_then(|manager| tray_speed::switch(manager, limit)));
    }
    let queue = tray_queues::queue_of(id)?;
    Some(ready().and_then(|manager| tray_queues::toggle(manager, queue)))
}

fn put_ticks_back(cx: &mut App) {
    let Some(tray) = cx.try_global::<Tray>() else {
        return;
    };
    match menu(tray.choices.read(cx)) {
        Ok(menu) => cx.global_mut::<Tray>().icon.set_menu(Some(Box::new(menu))),
        Err(e) => tracing::debug!("could not change the tray menu: {e}"),
    }
}

/// Tells the person what failed. While no manager opened, why it did not is the answer: it is not
/// still starting then.
fn tell(refused: ProtocolError, cx: &mut App) {
    tracing::warn!("a tray action failed: {refused}");
    let failed = cx
        .try_global::<Tray>()
        .and_then(|tray| match &tray.library.read(cx).loaded {
            Loaded::Failed(reason) if refused.code == ErrorCode::AppUnavailable => {
                Some(reason.clone())
            }
            _ => None,
        });
    notices::could_not(failed.unwrap_or(refused), cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_shows_its_ampersand() {
        assert_eq!(menu_text("Work & play"), "Work && play");
        assert_eq!(menu_text("Plain"), "Plain");
    }

    fn isolated(dir: &std::path::Path) -> wirecatch_core::ManagerConfig {
        use wirecatch_core::{ComputerProxy, KnownFolders, ManagerConfig};

        let mut config = ManagerConfig::new(dir.join("data"), KnownFolders::under_home(dir))
            .with_computer_proxy(ComputerProxy::Given(None));
        config.addon_sources.ytdlp_releases = None;
        config
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_proxy_choice_preserves_concurrent_exception_and_ftp_edits() {
        use std::sync::Arc;
        use tokio::sync::Barrier;
        use wirecatch_core::SettingEdit;
        use wirecatch_protocol::proxy::ProxyUse;

        let dir = wirecatch_test_support::private_dir("tray-proxy").unwrap();
        let manager = Manager::open(isolated(dir.path())).await.unwrap();
        let menu = tray_proxy::items(&manager.get_settings().proxy, &[]);
        let direct = menu.iter().find(|item| item.label == "No proxy").unwrap();
        let start = Arc::new(Barrier::new(2));
        let settings = manager.clone();
        let ready = start.clone();
        let edits = tokio::spawn(async move {
            ready.wait().await;
            for edit in [
                SettingEdit::SystemExceptions(false),
                SettingEdit::UseGlobalHosts(false),
                SettingEdit::GlobalHosts(vec!["media.example".into()]),
                SettingEdit::FtpBypass(true),
            ] {
                api::edit_setting(&settings, edit).unwrap();
            }
        });
        start.wait().await;
        choose(&direct.id, Some(&manager)).unwrap().unwrap();
        edits.await.unwrap();

        let saved = manager.get_settings().proxy;
        assert_eq!(saved.proxy, ProxyUse::Direct);
        assert!(!saved.exceptions.system);
        assert!(!saved.exceptions.use_hosts);
        assert_eq!(saved.exceptions.hosts, ["media.example"]);
        assert!(saved.ftp_bypass_proxy);
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn choosing_a_high_speed_limit_saves_the_exact_rate_and_checks_only_that_preset() {
        let dir = wirecatch_test_support::private_dir("tray-speed").unwrap();
        let config = isolated(dir.path());
        let mut manager = Manager::open(config.clone()).await.unwrap();
        for (label, bytes) in [("50.0 MB/s", 52_428_800), ("100 MB/s", 104_857_600)] {
            let menu = tray_speed::items(manager.get_settings().global_speed_limit);
            let preset = menu.iter().find(|item| item.label == label).unwrap();
            choose(&preset.id, Some(&manager)).unwrap().unwrap();
            manager.shutdown().await;
            drop(manager);
            manager = Manager::open(config.clone()).await.unwrap();
            let saved = manager.get_settings().global_speed_limit;
            assert_eq!(saved, Some(bytes));
            let checked: Vec<_> = tray_speed::items(saved)
                .into_iter()
                .filter(|item| item.checked)
                .map(|item| item.label)
                .collect();
            assert_eq!(checked, [label]);
        }
        manager.shutdown().await;
    }

    #[test]
    fn a_choice_before_the_manager_opens_is_refused_and_other_items_are_not_choices() {
        assert!(choose("open", None).is_none());
        assert!(matches!(choose("queue:1", None), Some(Err(_))));
        assert!(matches!(choose("proxy:direct", None), Some(Err(_))));
    }
}
