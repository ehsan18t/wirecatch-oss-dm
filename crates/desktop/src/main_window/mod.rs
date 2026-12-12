//! The main window: the title bar, the navigation of views and queues, the download list and the
//! status bar (D36, D91).

mod applies;
pub(crate) use applies::can_refresh_link;
mod backup_dialog;
mod command_bar;
pub mod confirm;
mod details;
mod drag;
mod empty;
pub mod fixes;
mod keymap;
mod laid;
mod leaving;
mod link_trial;
mod list;
mod notices_bar;
mod order;
mod palette;
mod proxy_dialog;
mod queue_delete;
mod queue_editor;
mod queue_header;
mod queue_proxy;
mod queue_rules;
mod rail;
mod refresh_window;
mod row_menu;
mod selection;
mod settings;
mod sidebar;
mod sort;
mod title_bar;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, ExternalPaths, FocusHandle,
    Focusable as _, Global, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity,
    Window, WindowBounds, WindowOptions, actions, div, px, size,
};
use wirecatch_protocol::DownloadId;
use wirecatch_protocol::QueueId;
use wirecatch_protocol::app::{DownloadStatus, DownloadSummary};
use wirecatch_protocol::desktop::Reveal;

use self::selection::Step;
use crate::library::{Asked, Library};
use crate::ui::speed_graph::SpeedHistory;
use crate::ui::{Role, Typed as _, layout};
use crate::{add_dialog, lifecycle, links, theme};

actions!(
    main_window,
    [
        NewDownload,
        PasteLinks,
        Dismiss,
        FocusSearch,
        ToggleSettings,
        CursorUp,
        CursorDown,
        ExtendUp,
        ExtendDown,
        CursorPageUp,
        CursorPageDown,
        CursorFirst,
        CursorLast,
        SelectAll,
        PauseOrResume,
        OpenSelected,
        ShowDetails,
        RemoveSelected,
        SearchToList,
        OpenMenu,
        NudgeUp,
        NudgeDown,
        OpenPalette,
        ShowShortcuts,
        NextRegion,
        PreviousRegion
    ]
);

/// The main window's key context.
const KEY_CONTEXT: &str = "MainWindow";

/// Small enough to share a 1440-logical-pixel workspace with a browser (D268).
const MIN_WIDTH: f32 = 720.;
const MIN_HEIGHT: f32 = 600.;

/// The search field's context, where Down leaves the field for the list.
const SEARCH_CONTEXT: &str = "MainSearch";

const ALL_PLACEHOLDER: &str = "Search downloads or paste links";

/// Said when Ctrl+V finds no link to add.
const NO_LINK_PASTED: &str =
    "There is no link in what you pasted. Copy the full address, starting with https://.";

/// The main window's shortcuts. Call once at start.
pub fn bind_keys(cx: &mut App) {
    keymap::bind(cx);
}

/// Where a download's row sits in the list, in the order the groups show.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Group {
    Attention,
    Downloading,
    UpNext,
    Paused,
    Finished,
    Cancelled,
}

impl Group {
    pub const ALL: [Self; 6] = [
        Self::Attention,
        Self::Downloading,
        Self::UpNext,
        Self::Paused,
        Self::Finished,
        Self::Cancelled,
    ];

    pub fn of(status: DownloadStatus) -> Self {
        match status {
            DownloadStatus::Failed => Self::Attention,
            DownloadStatus::Connecting
            | DownloadStatus::Downloading
            | DownloadStatus::Processing => Self::Downloading,
            DownloadStatus::Queued => Self::UpNext,
            DownloadStatus::Paused => Self::Paused,
            DownloadStatus::Completed => Self::Finished,
            DownloadStatus::Cancelled => Self::Cancelled,
        }
    }

    /// Its place in [`Self::ALL`].
    pub const fn place(self) -> usize {
        match self {
            Self::Attention => 0,
            Self::Downloading => 1,
            Self::UpNext => 2,
            Self::Paused => 3,
            Self::Finished => 4,
            Self::Cancelled => 5,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Attention => "Needs attention",
            Self::Downloading => "Downloading",
            Self::UpNext => "Up next",
            Self::Paused => "Paused",
            Self::Finished => "Finished",
            Self::Cancelled => "Cancelled",
        }
    }

    /// Work that is over: it has left its queue's line.
    fn is_over(self) -> bool {
        matches!(self, Self::Finished | Self::Cancelled)
    }
}

/// What fills the window beside the navigation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    Downloads,
    /// A queue's own page, where its settings are changed (D255).
    QueuePage,
    Settings,
    Shortcuts,
    About,
}

/// The page on screen, and the navigation over it.
struct Page {
    screen: Screen,
    /// The full navigation is open over the list, from the rail of a narrow window.
    drawer: bool,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            screen: Screen::Downloads,
            drawer: false,
        }
    }
}

impl Page {
    /// Goes to `screen`; opening a page closes the drawer it may have been chosen from.
    fn open(&mut self, screen: Screen) {
        self.screen = screen;
        self.drawer = false;
    }
}

/// What the list shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    All,
    Group(Group),
    Queue(QueueId),
}

impl View {
    fn shows(self, row: &DownloadSummary) -> bool {
        match self {
            Self::All => true,
            Self::Group(group) => Group::of(row.status) == group,
            Self::Queue(queue) => row.queue == queue,
        }
    }
}

/// The main window, once opened; it may have been closed since.
#[derive(Clone)]
struct Shown {
    window: AnyWindowHandle,
    view: WeakEntity<MainWindow>,
}

/// What lives as long as the app, with or without a window: the library, which no window holds
/// at a start in the background, and the main window once opened.
struct Running {
    library: Entity<Library>,
    shown: Option<Shown>,
}

impl Global for Running {}

/// Keeps `library` for the life of the app and brings the main window up whenever it is asked.
pub fn run(library: Entity<Library>, cx: &mut App) {
    cx.subscribe(&library, |_, asked: &Asked, cx| bring_up(asked, cx))
        .detach();
    cx.set_global(Running {
        library,
        shown: None,
    });
}

/// Brings the main window up for `asked`, opening it when it is not open: at a start in the
/// background, or after it was closed.
pub fn bring_up(asked: &Asked, cx: &mut App) {
    if lifecycle::start_again_later(asked, cx) {
        return;
    }
    let running = cx.global::<Running>();
    let (library, shown) = (running.library.clone(), running.shown.clone());
    if shown.is_some_and(|shown| answer_in(&shown, asked, cx)) {
        return;
    }
    match MainWindow::open(library, cx) {
        Ok(shown) => {
            cx.global_mut::<Running>().shown = Some(shown.clone());
            answer_in(&shown, asked, cx);
        }
        Err(e) => {
            tracing::error!("could not open the main window: {e}");
            crate::say_before_exit(&format!(
                "{} could not open its window ({e}) and has closed. Start it again, and if this keeps happening, restart your computer.",
                wirecatch_shell::host::CHANNEL.name()
            ));
            lifecycle::quit(cx);
        }
    }
}

/// Whether the main window is open, whether or not it is in front.
pub fn is_open(cx: &mut App) -> bool {
    let Some(shown) = cx.global::<Running>().shown.clone() else {
        return false;
    };
    shown.window.update(cx, |_, _, _| ()).is_ok()
}

/// The library the main window shows.
fn library(cx: &App) -> Entity<Library> {
    cx.global::<Running>().library.clone()
}

/// Brings the main window up and runs `work` in it.
pub fn bring_up_with(cx: &mut App, work: impl FnOnce(&mut Window, &mut App)) {
    bring_up(&Asked::Window, cx);
    if let Some(shown) = cx.global::<Running>().shown.clone() {
        crate::closing::may_have_closed(shown.window.update(cx, |_, window, cx| work(window, cx)));
    }
}

/// Whether the window in `shown` was still open to answer `asked`.
fn answer_in(shown: &Shown, asked: &Asked, cx: &mut App) -> bool {
    shown
        .window
        .update(cx, |_, window, cx| {
            shown
                .view
                .update(cx, |main, cx| main.answer(asked, window, cx))
                .is_ok()
        })
        .unwrap_or(false)
}

pub struct MainWindow {
    library: Entity<Library>,
    page: Page,
    view: View,
    selected: selection::Selected,
    /// Where a Shift range starts.
    anchor: Option<DownloadId>,
    /// The row the arrow keys move from.
    cursor: Option<DownloadId>,
    /// The selection was built on purpose (Ctrl, Shift, Ctrl+A), so it shows its bar.
    picked: bool,
    sort: sort::Sort,
    frozen: std::cell::RefCell<sort::Frozen>,
    /// The list's last lines, for as long as they hold.
    laid: std::cell::RefCell<laid::Kept>,
    selection_facts: std::cell::RefCell<Option<Rc<selection::Facts>>>,
    nav: rail::Nav,
    /// The Add dialog's form, while it is open.
    add_form: Option<WeakEntity<add_dialog::AddForm>>,
    /// The row menu the keyboard opened, while it shows.
    keyboard_menu: Option<(Entity<PopupMenu>, Subscription)>,
    /// Where the cursor's row was last drawn, for the keyboard's menu.
    cursor_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    folded: HashSet<Group>,
    /// The title bar's search, which narrows the list to names and links holding it.
    search: Entity<InputState>,
    /// The links typed or pasted into the search.
    typed: links::Kept,
    /// Every queue shows in the navigation, not only the first few.
    all_queues: bool,
    /// Each running queue's speeds, for its graph.
    queue_speeds: HashMap<QueueId, SpeedHistory>,
    /// The row under the pointer, which shows its buttons.
    hovered: Option<DownloadId>,
    scroll: list::Scroll,
    settings_on: settings::OpenOn,
    /// The settings pages whose Advanced settings are shown.
    advanced_shown: HashSet<settings::Page>,
    /// The open palette's search, which lights its icon at the sidebar's foot.
    palette: WeakEntity<gpui_kit::component::command::CommandState>,
    /// The queue page's form, while that page is open.
    queue_page: Option<Entity<queue_editor::QueueForm>>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

fn window_options(bounds: Bounds<Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(MIN_WIDTH), px(MIN_HEIGHT))),
        ..crate::window_options()
    }
}

impl MainWindow {
    /// Opens the main window on `library`.
    ///
    /// # Errors
    ///
    /// The system would not open a window.
    fn open(library: Entity<Library>, cx: &mut App) -> gpui_kit::Result<Shown> {
        let bounds = gpui_kit::Bounds::centered(None, size(px(1280.), px(800.)), cx);
        let options = window_options(bounds);
        let (window, view) = gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| Self::new(library, window, cx))
        })?;
        Ok(Shown {
            window,
            view: view.downgrade(),
        })
    }

    /// Answers `asked`: brings this window to the front, with the Add dialog holding the links,
    /// on the browser settings, or on the downloads a notification is about.
    fn answer(&mut self, asked: &Asked, window: &mut Window, cx: &mut Context<'_, Self>) {
        window.activate_window();
        match asked {
            Asked::Window => {}
            Asked::Links(links) => self.new_download(links, window, cx),
            Asked::BrowserSettings => self.open_settings(settings::Page::Browser, window, cx),
            Asked::Reveal(reveal) => {
                let reveal = reveal.clone();
                self.leave_queue_page_then(window, cx, move |main, window, cx| {
                    main.reveal(&reveal, window, cx);
                });
            }
        }
    }

    fn open_settings(
        &mut self,
        page: settings::Page,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.leave_queue_page_then(window, cx, move |main, _, cx| {
            main.settings_on = settings::OpenOn {
                opening: main.settings_on.opening + 1,
                page: Some(page),
            };
            main.page.open(Screen::Settings);
            cx.notify();
        });
    }

    /// Shows `reveal`'s downloads selected in their queue, the first in view and its details open
    /// when asked, or in every download when the queue is gone (D98); or the settings page it names.
    fn reveal(&mut self, reveal: &Reveal, window: &mut Window, cx: &mut Context<'_, Self>) {
        if reveal.proxy_settings {
            return self.open_settings(settings::Page::Network, window, cx);
        }
        self.page.screen = Screen::Downloads;
        let library = self.library.read(cx);
        let view = reveal
            .queue
            .filter(|queue| library.queue(*queue).is_some())
            .map_or(View::All, View::Queue);
        let groups: Vec<Group> = library
            .downloads
            .iter()
            .filter(|row| reveal.ids.contains(&row.id))
            .map(|row| Group::of(row.status))
            .collect();
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.show_now(view, window, cx);
        for group in groups {
            self.folded.remove(&group);
        }
        *self.selected = reveal.ids.iter().copied().collect();
        self.anchor = reveal.ids.first().copied();
        self.cursor = self.anchor;
        self.picked = reveal.ids.len() > 1;
        if let Some(first) = reveal.ids.first() {
            self.scroll_to_row(*first, cx);
            if reveal.details {
                details::open(self.library.clone(), *first, window, cx);
            }
        }
    }

    fn new(library: Entity<Library>, window: &mut Window, cx: &mut Context<'_, Self>) -> Self {
        let follow_system = theme::follow_system(window, cx);
        let redraw = cx.observe_in(&library, window, |this, _, _, cx| {
            this.keep_queue_speeds(cx);
            cx.notify();
        });
        let closing = library.downgrade();
        crate::closing::on_close(window, cx, move |_, cx| {
            let close_to_tray = closing
                .read_with(cx, |library, _| {
                    library.settings.as_ref().map(|s| s.close_to_tray)
                })
                .ok()
                .flatten();
            lifecycle::window_closing(close_to_tray, cx);
            true
        });
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(ALL_PLACEHOLDER)
                .clean_on_escape()
        });
        let searched = cx.subscribe_in(
            &search,
            window,
            |this: &mut Self, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.download_typed(window, cx),
                _ => {}
            },
        );
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let focus_lost = cx.on_focus_lost(window, |this, window, cx| {
            list_takes_lost_focus(&this.focus, window, cx);
        });
        let updates = Self::follow_updates(cx);
        Self {
            library,
            page: Page::default(),
            view: View::All,
            selected: selection::Selected::default(),
            anchor: None,
            cursor: None,
            picked: false,
            keyboard_menu: None,
            add_form: None,
            nav: rail::Nav::default(),
            sort: sort::Sort::default(),
            frozen: std::cell::RefCell::default(),
            laid: std::cell::RefCell::default(),
            selection_facts: std::cell::RefCell::default(),
            cursor_bounds: Rc::default(),
            folded: HashSet::new(),
            hovered: None,
            scroll: list::Scroll::default(),
            settings_on: settings::OpenOn::default(),
            advanced_shown: HashSet::new(),
            palette: WeakEntity::new_invalid(),
            queue_page: None,
            all_queues: false,
            queue_speeds: HashMap::new(),
            focus,
            search,
            typed: links::Kept::default(),
            _subscriptions: vec![follow_system, redraw, searched, updates, focus_lost],
        }
    }

    /// Samples each running queue's speed, and forgets the speeds of a queue that stopped.
    fn keep_queue_speeds(&mut self, cx: &App) {
        let rows = &self.library.read(cx).downloads;
        let now = Instant::now();
        self.queue_speeds
            .retain(|queue, _| !rows.tally_of(*queue).running.is_empty());
        for (queue, tally) in rows.queue_tallies() {
            if !tally.running.is_empty() {
                self.queue_speeds
                    .entry(queue)
                    .or_default()
                    .keep(tally.speed, now);
            }
        }
    }

    /// Redraws when the app's own update moves on, for its banner and its settings row.
    fn follow_updates(cx: &mut Context<'_, Self>) -> Subscription {
        cx.observe(&crate::app_update::entity(cx), |_, _, cx| cx.notify())
    }

    fn show(&mut self, view: View, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.leave_queue_page_then(window, cx, move |main, window, cx| {
            main.show_now(view, window, cx);
        });
    }

    fn show_now(&mut self, view: View, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.view = view;
        self.page.screen = Screen::Downloads;
        self.page.drawer = false;
        self.queue_page = None;
        self.clear_selection();
        let title = self.title(cx);
        self.name_search(view, &title, window, cx);
        cx.notify();
    }

    fn name_search(
        &mut self,
        view: View,
        title: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let placeholder = search_placeholder(view, title);
        self.search.update(cx, |search, cx| {
            search.set_placeholder(placeholder, window, cx);
        });
    }

    pub(super) fn open_screen(
        &mut self,
        screen: Screen,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.leave_queue_page_then(window, cx, move |main, _, cx| {
            main.page.open(screen);
            cx.notify();
        });
    }

    /// Ctrl+,: Settings, or back to the downloads from there.
    fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let screen = if self.page.screen == Screen::Settings {
            Screen::Downloads
        } else {
            Screen::Settings
        };
        self.open_screen(screen, window, cx);
    }

    /// The full navigation over the list, beside the rail; it closes on a choice or a click
    /// beside it.
    fn drawer(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .absolute()
            .top(gpui_kit::component::TITLE_BAR_HEIGHT)
            .bottom_0()
            .left(px(rail::WIDTH))
            .right_0()
            .child(
                div()
                    .id("drawer-scrim")
                    .absolute()
                    .size_full()
                    .bg(theme.overlay)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.page.drawer = false;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .absolute()
                    .h_full()
                    .shadow_lg()
                    .child(self.sidebar(cx)),
            )
    }

    /// F6 and Shift+F6: the keyboard moves between the search and the list.
    fn next_region(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.page.screen == Screen::QueuePage && self.queue_page.is_some() {
            return self.leave_queue_page_then(window, cx, |main, window, cx| {
                main.next_region(window, cx);
            });
        }
        self.page.screen = Screen::Downloads;
        if self.search.read(cx).focus_handle(cx).is_focused(window) {
            self.focus.focus(window, cx);
            if self.cursor.is_none() {
                self.step(Step::First, false, cx);
            }
        } else {
            self.focus_search(window, cx);
        }
        cx.notify();
    }

    /// The downloads, with the keyboard in the search.
    fn search_list(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.leave_queue_page_then(window, cx, |this, window, cx| {
            this.page.screen = Screen::Downloads;
            this.focus_search(window, cx);
        });
    }

    /// The selection's bar gives the row back, since the field sits under it.
    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.selection_held(cx) {
            self.clear_selection();
        }
        self.search
            .update(cx, |search, cx| search.focus(window, cx));
        cx.notify();
    }

    /// Escape outside a field goes back to the downloads, else clears the selection; a dialog
    /// closes on its own Escape first. On the queue page it is Cancel.
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.page.screen == Screen::Downloads {
            self.clear_selection();
            cx.notify();
        } else if self.page.screen == Screen::QueuePage {
            if self
                .queue_page
                .as_ref()
                .is_some_and(|form| queue_editor::QueueForm::close_icon_picker(form, cx))
            {
                return;
            }
            self.close_queue_page(window, cx);
        } else {
            self.open_screen(Screen::Downloads, window, cx);
        }
    }

    /// Opens the Add dialog, on the queue shown when a queue is; links while it is open join it.
    fn new_download(&mut self, urls: &[String], window: &mut Window, cx: &mut Context<'_, Self>) {
        if let Some(open) = self.add_form.as_ref().and_then(WeakEntity::upgrade)
            && open.read(cx).is_open()
        {
            if !urls.is_empty() {
                open.update(cx, |form, cx| form.add_links(urls, window, cx));
            }
            return;
        }
        let queue = self.active_queue(cx);
        self.add_form = Some(add_dialog::open(
            self.library.clone(),
            urls,
            queue,
            window,
            cx,
        ));
    }

    /// Opens the page of `queue`, shown in the navigation, or a new queue page when `None`.
    fn edit_queue(
        &mut self,
        queue: Option<QueueId>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match queue {
            Some(id) if self.library.read(cx).queue(id).is_some() => {
                self.leave_queue_page_then(window, cx, move |main, window, cx| {
                    main.show_now(View::Queue(id), window, cx);
                    main.open_queue_page(queue_editor::Opening::Queue(id), window, cx);
                });
            }
            Some(_) => {}
            None => self.leave_queue_page_then(window, cx, |main, window, cx| {
                main.open_queue_page(queue_editor::Opening::New, window, cx);
            }),
        }
    }

    /// The queue currently on screen (its downloads or its editor), or `None` elsewhere
    /// (including while creating a new queue).
    pub(super) fn active_queue(&self, cx: &App) -> Option<QueueId> {
        match self.view {
            View::Queue(id) if self.is_current_view(View::Queue(id), cx) => Some(id),
            View::Queue(_) | View::All | View::Group(_) => None,
        }
    }

    /// Whether `view` is the navigation item currently shown: its downloads, or the queue page
    /// editing that queue (never while creating a new queue).
    pub(super) fn is_current_view(&self, view: View, cx: &App) -> bool {
        match self.page.screen {
            Screen::Downloads => self.view == view,
            Screen::QueuePage => {
                matches!(view, View::Queue(id) if self
                    .queue_page
                    .as_ref()
                    .is_some_and(|form| form.read(cx).editing_queue() == Some(id)))
            }
            Screen::Settings | Screen::Shortcuts | Screen::About => false,
        }
    }

    /// Shows the queue page; Cancel leads back to the view shown now.
    fn open_queue_page(
        &mut self,
        opening: queue_editor::Opening,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let new = matches!(opening, queue_editor::Opening::New);
        let (library, main) = (self.library.clone(), cx.entity().downgrade());
        let form = cx.new(|cx| queue_editor::QueueForm::new(library, opening, main, window, cx));
        if new {
            queue_editor::QueueForm::focus_name(&form, window, cx);
        }
        self.queue_page = Some(form);
        self.page.open(Screen::QueuePage);
        cx.notify();
    }

    /// Back to the downloads from the queue page.
    fn close_queue_page(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.show(self.view, window, cx);
    }

    /// Queue `id` was saved as `name`: its downloads show.
    fn leave_queue_page(
        &mut self,
        id: QueueId,
        name: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.show_now(View::Queue(id), window, cx);
        // The library may not hold the new queue or its new name yet.
        self.name_search(View::Queue(id), name, window, cx);
    }

    /// Asks before deleting queue `id`, its name typed to confirm.
    fn delete_queue(&mut self, id: QueueId, window: &mut Window, cx: &mut Context<'_, Self>) {
        queue_delete::ask(&self.library, id, cx.entity().downgrade(), window, cx);
    }

    /// Keeps the window off a queue that was just deleted. While another screen or a new-queue
    /// draft is open, only the return view changes so that screen stays open.
    pub(super) fn queue_deleted(
        &mut self,
        id: QueueId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.view != View::Queue(id) {
            return;
        }
        if !self.is_current_view(View::Queue(id), cx) {
            self.view = View::All;
            self.clear_selection();
            let title = self.title(cx);
            self.name_search(View::All, &title, window, cx);
            cx.notify();
            return;
        }
        self.show_now(View::All, window, cx);
    }

    /// Ctrl+V outside a text field: the links in what was copied go to the Add dialog.
    fn paste_links(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        let pasted = links::pasted(&copied);
        if pasted.is_empty() {
            window.push_notification(NO_LINK_PASTED, cx);
        } else {
            self.new_download(&pasted, window, cx);
        }
    }

    /// The list's keys, while the downloads show.
    fn list_keys(
        window: gpui_kit::Stateful<gpui_kit::Div>,
        cx: &mut Context<'_, Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        window
            .on_action(cx.listener(|this, _: &NudgeUp, window, cx| this.nudge(true, window, cx)))
            .on_action(cx.listener(|this, _: &NudgeDown, window, cx| this.nudge(false, window, cx)))
            .on_action(cx.listener(|this, _: &OpenMenu, window, cx| {
                this.open_keyboard_menu(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SearchToList, window, cx| {
                this.focus.focus(window, cx);
                this.step(Step::Down, false, cx);
            }))
            .on_action(cx.listener(|this, _: &CursorUp, _, cx| this.step(Step::Up, false, cx)))
            .on_action(cx.listener(|this, _: &CursorDown, _, cx| this.step(Step::Down, false, cx)))
            .on_action(cx.listener(|this, _: &ExtendUp, _, cx| this.step(Step::Up, true, cx)))
            .on_action(cx.listener(|this, _: &ExtendDown, _, cx| this.step(Step::Down, true, cx)))
            .on_action(cx.listener(|this, _: &CursorPageUp, _, cx| {
                this.step(Step::PageUp, false, cx);
            }))
            .on_action(cx.listener(|this, _: &CursorPageDown, _, cx| {
                this.step(Step::PageDown, false, cx);
            }))
            .on_action(cx.listener(|this, _: &CursorFirst, _, cx| {
                this.step(Step::First, false, cx);
            }))
            .on_action(cx.listener(|this, _: &CursorLast, _, cx| this.step(Step::Last, false, cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &PauseOrResume, window, cx| {
                this.pause_or_resume(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSelected, window, cx| {
                this.open_selected(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowDetails, window, cx| {
                this.details_of_cursor(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RemoveSelected, window, cx| {
                this.remove_selected(window, cx);
            }))
    }

    fn title(&self, cx: &App) -> SharedString {
        match self.view {
            View::All => "All downloads".into(),
            View::Group(group) => group.label().into(),
            View::Queue(id) => self.library.read(cx).queue(id).map_or_else(
                || "Queue".into(),
                |queue| queue.settings.name.clone().into(),
            ),
        }
    }
}

/// The search's placeholder in `view`, whose title is `title`.
fn search_placeholder(view: View, title: &str) -> String {
    match view {
        View::All => ALL_PLACEHOLDER.to_owned(),
        View::Group(_) | View::Queue(_) => format!("Search in {title} or paste links"),
    }
}

/// The element holding focus left the window, which leaves the window's keys out of reach (D182). An open dialog keeps the keyboard from the list behind it, and takes focus itself: GPUI reports a loss only from a frame with focus, so focus lost now would go unreported when the dialog closes.
fn list_takes_lost_focus(list: &FocusHandle, window: &mut Window, cx: &mut App) {
    if !window.has_active_dialog(cx) {
        list.focus(window, cx);
    } else if let Some(holder) = window
        .focus_lost_restore_target(cx)
        .filter(|holder| holder != list)
    {
        holder.focus(window, cx);
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let rail = self.shows_rail(window.viewport_size().width);
        let navigation = if rail {
            self.rail(cx).into_any_element()
        } else {
            self.sidebar(cx).into_any_element()
        };
        let background = cx.theme().background;
        v_flex()
            .id("main-window")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NewDownload, window, cx| {
                this.new_download(&[], window, cx);
            }))
            .on_action(cx.listener(|this, _: &PasteLinks, window, cx| this.paste_links(window, cx)))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.dismiss(window, cx)))
            .on_action(
                cx.listener(|this, _: &FocusSearch, window, cx| this.search_list(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleSettings, window, cx| {
                this.toggle_settings(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &OpenPalette, window, cx| this.open_palette(window, cx)),
            )
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.drop_paths(paths, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowShortcuts, window, cx| {
                this.open_screen(Screen::Shortcuts, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextRegion, window, cx| this.next_region(window, cx)))
            .on_action(
                cx.listener(|this, _: &PreviousRegion, window, cx| this.next_region(window, cx)),
            )
            .when(self.page.screen == Screen::Downloads, |window| {
                Self::list_keys(window, cx)
            })
            .size_full()
            .bg(background)
            .text_role(Role::Body, cx)
            .child(self.title_bar(cx))
            .child(match self.page.screen {
                Screen::Downloads => layout::body(
                    navigation,
                    if self.selection_held(cx) {
                        self.selection_bar(window, cx)
                    } else {
                        self.command_bar(cx).into_any_element()
                    },
                    v_flex()
                        .flex_1()
                        .min_h_0()
                        .children(self.banner_stack(cx))
                        .children(self.queue_header(cx))
                        .child(list::forget_cursor_place(self.cursor_bounds.clone()))
                        .child(self.list(cx)),
                ),
                Screen::QueuePage => layout::body(
                    navigation,
                    div(),
                    div().flex_1().min_h_0().children(self.queue_page.clone()),
                ),
                Screen::Settings => self.settings(cx),
                Screen::Shortcuts => {
                    layout::body(navigation, div(), settings::shortcuts_screen(cx))
                }
                Screen::About => {
                    layout::body(navigation, div(), settings::about_screen(&self.library, cx))
                }
            })
            .when(
                rail && self.page.drawer && self.page.screen != Screen::Settings,
                |window| window.child(self.drawer(cx)),
            )
            .when_some(self.keyboard_menu.as_ref(), |window, (menu, _)| {
                window.child(row_menu::keyboard_menu(menu, self.keyboard_menu_at()))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_main_window_fits_beside_a_browser_in_a_1440_logical_pixel_workspace() {
        let workspace = Bounds::new(gpui_kit::point(px(0.), px(0.)), size(px(1440.), px(900.)));
        let options = window_options(workspace);
        let minimum = options
            .window_min_size
            .expect("a main window has a minimum size");
        assert!(options.is_resizable);
        assert!(minimum.width <= workspace.size.width / 2.);
        assert!(minimum.height <= workspace.size.height);
    }

    #[test]
    fn the_search_names_the_queue_it_was_given() {
        assert_eq!(
            search_placeholder(View::Queue(QueueId(7)), "Videos"),
            "Search in Videos or paste links"
        );
        assert_eq!(search_placeholder(View::All, "Videos"), ALL_PLACEHOLDER);
    }

    #[test]
    fn opening_a_page_closes_the_drawer() {
        for screen in [Screen::Settings, Screen::Shortcuts, Screen::About] {
            let mut page = Page {
                screen: Screen::Downloads,
                drawer: true,
            };
            page.open(screen);
            assert_eq!(page.screen, screen);
            assert!(!page.drawer);
        }
    }

    fn window_with_queues(
        cx: &mut gpui_kit::TestAppContext,
    ) -> (Entity<MainWindow>, &mut gpui_kit::VisualTestContext) {
        use wirecatch_protocol::app::{Queue, QueueSettings, QueueStatus};

        let (window, main) = cx
            .update(|cx| {
                gpui_kit::component::init(cx);
                let library = cx.new(|_| {
                    let mut library = Library::empty();
                    library.queues = vec![
                        Queue {
                            id: QueueId(1),
                            is_default: true,
                            settings: QueueSettings::new("Main"),
                            status: QueueStatus::default(),
                        },
                        Queue {
                            id: QueueId(2),
                            is_default: false,
                            settings: QueueSettings::new("Videos"),
                            status: QueueStatus::default(),
                        },
                    ];
                    library
                });
                crate::app_update::start(&library, cx);
                gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |window, cx| {
                    cx.new(|cx| MainWindow::new(library, window, cx))
                })
            })
            .unwrap();
        let cx = gpui_kit::VisualTestContext::from_window(window, cx).into_mut();
        cx.run_until_parked();
        (main, cx)
    }

    #[gpui_kit::test]
    fn launches_do_not_join_a_dismissed_add_dialog(cx: &mut gpui_kit::TestAppContext) {
        let (main, cx) = window_with_queues(cx);
        cx.update(|_, cx| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            cx.set_global(crate::backend::Backend::unopened_on(runtime));
        });
        let launch = |cx: &mut gpui_kit::VisualTestContext, url: &str| {
            main.update_in(cx, |main, window, cx| {
                main.new_download(&[url.to_owned()], window, cx);
            });
            cx.run_until_parked();
        };
        launch(cx, "https://example.test/first");
        // Keep the closing form alive as it would be during the exit transition.
        let _closing = main.read_with(cx, |main, _| {
            main.add_form.as_ref().unwrap().upgrade().unwrap()
        });
        cx.simulate_keystrokes("escape");
        assert!(!cx.update(Window::has_active_dialog));
        launch(cx, "https://example.test/second");
        assert!(cx.update(Window::has_active_dialog));
    }

    #[gpui_kit::test]
    fn edit_queue_new_focuses_name_and_marks_no_queue_current(cx: &mut gpui_kit::TestAppContext) {
        let (main, cx) = window_with_queues(cx);
        main.update_in(cx, |main, window, cx| {
            main.show_now(View::Queue(QueueId(2)), window, cx);
            main.edit_queue(None, window, cx);
        });
        cx.run_until_parked();

        assert!(main.read_with(cx, |main, cx| {
            main.page.screen == Screen::QueuePage
                && !main.is_current_view(View::Queue(QueueId(1)), cx)
                && !main.is_current_view(View::Queue(QueueId(2)), cx)
        }));
        assert!(cx.update(|window, cx| {
            main.read(cx)
                .queue_page
                .as_ref()
                .is_some_and(|form| form.read(cx).name_focused(window, cx))
        }));

        main.update_in(cx, |main, window, cx| {
            main.edit_queue(Some(QueueId(2)), window, cx);
        });
        cx.run_until_parked();
        assert!(main.read_with(cx, |main, cx| {
            main.is_current_view(View::Queue(QueueId(2)), cx)
                && !main.is_current_view(View::Queue(QueueId(1)), cx)
        }));
    }

    #[gpui_kit::test]
    fn deleting_background_queue_during_new_queue_keeps_draft_and_retargets_cancel(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (main, cx) = window_with_queues(cx);
        main.update_in(cx, |main, window, cx| {
            main.show_now(View::Queue(QueueId(2)), window, cx);
            main.edit_queue(None, window, cx);
        });
        cx.run_until_parked();

        let draft = main.read_with(cx, |main, _| main.queue_page.clone().unwrap());
        main.update_in(cx, |main, window, cx| {
            main.queue_deleted(QueueId(2), window, cx);
        });
        cx.run_until_parked();

        assert!(main.read_with(cx, |main, _| {
            main.page.screen == Screen::QueuePage
                && main.view == View::All
                && main.queue_page.as_ref().map(Entity::entity_id) == Some(draft.entity_id())
        }));

        // Deleting the queue currently being edited still closes its editor.
        main.update_in(cx, |main, window, cx| {
            main.edit_queue(Some(QueueId(2)), window, cx);
            main.queue_deleted(QueueId(2), window, cx);
        });
        cx.run_until_parked();
        assert!(main.read_with(cx, |main, _| {
            main.page.screen == Screen::Downloads
                && main.view == View::All
                && main.queue_page.is_none()
        }));
    }

    #[gpui_kit::test]
    fn dismiss_closes_open_icon_picker_before_leaving_queue_page(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (main, cx) = window_with_queues(cx);
        main.update_in(cx, |main, window, cx| {
            main.edit_queue(None, window, cx);
            if let Some(form) = main.queue_page.clone() {
                queue_editor::QueueForm::open_icon_picker(&form, window, cx);
            }
        });
        cx.run_until_parked();

        main.update_in(cx, MainWindow::dismiss);
        cx.run_until_parked();
        assert!(main.read_with(cx, |main, cx| {
            main.page.screen == Screen::QueuePage
                && main
                    .queue_page
                    .as_ref()
                    .is_some_and(|form| !form.read(cx).icon_picker_open(cx))
        }));

        main.update_in(cx, MainWindow::dismiss);
        cx.run_until_parked();
        assert!(main.read_with(cx, |main, _| {
            main.page.screen == Screen::Downloads && main.queue_page.is_none()
        }));
    }

    #[gpui_kit::test]
    fn new_queue_draft_uses_automatic_for_new_downloads_and_hides_selection_palette_commands(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (main, cx) = window_with_queues(cx);
        main.update_in(cx, |main, window, cx| {
            main.library.update(cx, |library, _| {
                let mut row = wirecatch_test_support::downloads::download(1);
                row.queue = QueueId(2);
                library.downloads.replace(vec![row]);
            });
            main.show_now(View::Queue(QueueId(2)), window, cx);
            main.selected.insert(DownloadId(1));
        });
        cx.run_until_parked();

        assert_eq!(
            main.read_with(cx, MainWindow::active_queue),
            Some(QueueId(2))
        );
        assert!(main.read_with(cx, |main, cx| {
            main.palette_headings(cx).contains(&"Selected downloads")
        }));

        main.update_in(cx, |main, window, cx| main.edit_queue(None, window, cx));
        cx.run_until_parked();

        assert_eq!(main.read_with(cx, MainWindow::active_queue), None);
        assert!(main.read_with(cx, |main, cx| {
            !main.palette_headings(cx).contains(&"Selected downloads")
        }));
    }

    #[gpui_kit::test]
    fn leaving_an_unchanged_queue_page_for_another_screen_clears_it(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (main, cx) = window_with_queues(cx);

        main.update_in(cx, |main, window, cx| {
            main.edit_queue(Some(QueueId(2)), window, cx);
        });
        cx.run_until_parked();
        assert!(main.read_with(cx, |main, _| main.queue_page.is_some()));

        main.update_in(cx, |main, window, cx| {
            main.open_screen(Screen::Shortcuts, window, cx);
        });
        cx.run_until_parked();
        assert!(main.read_with(cx, |main, _| {
            main.page.screen == Screen::Shortcuts && main.queue_page.is_none()
        }));

        main.update_in(cx, |main, window, cx| {
            main.edit_queue(None, window, cx);
            main.open_settings(settings::Page::Browser, window, cx);
        });
        cx.run_until_parked();
        assert!(main.read_with(cx, |main, _| {
            main.page.screen == Screen::Settings && main.queue_page.is_none()
        }));
    }

    #[gpui_kit::test]
    fn failed_queue_delete_keeps_draft_return_view_until_confirmed(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (main, cx) = window_with_queues(cx);
        main.update_in(cx, |main, window, cx| {
            main.show_now(View::Queue(QueueId(2)), window, cx);
            main.edit_queue(None, window, cx);
        });
        cx.run_until_parked();

        let weak = main.downgrade();
        cx.update(|window, cx| {
            queue_delete::finish_delete(
                Some(Err("Queue could not be deleted.".to_owned())),
                QueueId(2),
                &weak,
                window,
                cx,
            );
        });
        cx.run_until_parked();
        assert!(main.read_with(cx, |main, _| {
            main.page.screen == Screen::QueuePage
                && main.view == View::Queue(QueueId(2))
                && main.queue_page.is_some()
        }));

        cx.update(|window, cx| {
            queue_delete::finish_delete(Some(Ok(0)), QueueId(2), &weak, window, cx);
        });
        cx.run_until_parked();
        assert!(main.read_with(cx, |main, _| {
            main.page.screen == Screen::QueuePage
                && main.view == View::All
                && main.queue_page.is_some()
        }));
    }
}
