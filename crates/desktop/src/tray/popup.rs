//! One short-lived Windows menu. Its two panels share focus, keyboard input and dismissal.

mod layout;
#[cfg(windows)]
mod region;

use gpui_kit::accesskit;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Bounds, Context, DisplayId, Div, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, Point, Render,
    ScrollStrategy, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, UniformListScrollHandle, Window, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, div, point, px, size, uniform_list,
};
use layout::{Placement, center, placement};
use tokio::sync::mpsc::UnboundedSender;
use wirecatch_protocol::proxy::ProxyUse;
use wirecatch_shell::tray::TrayAction;
use wirecatch_shell::{host, tray_proxy, tray_speed};

use super::{Choices, Clicked, Entry, Section};
use crate::ui::{Role, Typed as _, tokens};
use crate::{closing, theme};

const HEIGHT: f32 = 29.;
const DIVIDER: f32 = 7.;
const INSET: f32 = 6.;
const VISIBLE_CHOICES: usize = 8;

#[cfg(windows)]
pub(super) fn show(icon: tray_icon::Rect, cx: &mut App) {
    use super::Tray;
    use crate::lifecycle;

    let tray = cx.global::<Tray>();
    if tray.opening {
        return;
    }
    if let Some(panel) = cx.windows().into_iter().find_map(|w| w.downcast::<Panel>()) {
        closing::may_have_closed(panel.update(cx, |_, window, _| window.remove_window()));
        return;
    }
    let cursor = center(icon).cast::<i32>();
    let located =
        wirecatch_shell::appearance::tray_monitor(cursor.x, cursor.y).and_then(|(id, scale)| {
            let display = cx.find_display(DisplayId::new(id))?;
            Some((
                display.id(),
                placement(icon, scale, display.visible_bounds())?,
            ))
        });
    let Some((display, layout)) = located else {
        return fallback(cx);
    };
    let opening = open(
        tray.choices.clone(),
        tray.clicks.clone(),
        display,
        layout,
        cx,
    );
    cx.global_mut::<Tray>().opening = true;
    cx.spawn(async move |cx| {
        let result = opening.await;
        cx.update(|cx| {
            if !super::exists(cx) || lifecycle::is_quitting(cx) {
                if let Ok(panel) = result {
                    closing::may_have_closed(
                        panel.update(cx, |_, window, _| window.remove_window()),
                    );
                }
                return;
            }
            cx.global_mut::<Tray>().opening = false;
            if let Err(error) = result {
                tracing::warn!(%error, "could not open the tray window");
                fallback(cx);
            }
        });
    })
    .detach();
}

// TrackPopupMenu runs a nested event loop. Release the app borrow before entering it.
#[cfg(windows)]
fn fallback(cx: &mut App) {
    cx.spawn(async |cx| {
        let icon = cx.update(|cx| {
            if crate::lifecycle::is_quitting(cx) {
                return None;
            }
            cx.try_global::<super::Tray>().map(|tray| tray.icon.clone())
        });
        if let Some(icon) = icon {
            icon.show_menu();
        }
    })
    .detach();
}

fn open(
    choices: Entity<Choices>,
    clicks: UnboundedSender<Clicked>,
    display: DisplayId,
    layout: Placement,
    cx: &mut App,
) -> Task<gpui_kit::Result<WindowHandle<Panel>>> {
    let options = WindowOptions {
        display_id: Some(display),
        window_bounds: Some(WindowBounds::Windowed(layout.window)),
        #[cfg(windows)]
        show: false,
        kind: WindowKind::PopUp,
        window_background: WindowBackgroundAppearance::Transparent,
        titlebar: None,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        ..WindowOptions::default()
    };
    cx.open_window(options, move |window, cx| {
        window.set_window_title(host::CHANNEL.name());
        closing::on_close(window, cx, |_, _| true);
        cx.new(|cx| Panel::new(choices, clicks, layout, window, cx))
    })
}

struct Panel {
    choices: Entity<Choices>,
    clicks: UnboundedSender<Clicked>,
    focus: FocusHandle,
    section: Option<Section>,
    active: SharedString,
    scroll: UniformListScrollHandle,
    layout: Placement,
    pending: Option<(Entry, Task<()>)>,
    #[cfg(windows)]
    mask: region::Mask,
    _appearance: Subscription,
    _activation: Subscription,
    _changes: Subscription,
}

impl Entry {
    fn id(self) -> &'static str {
        match self {
            Self::Action(a) => a.id(),
            Self::Submenu(section) => section.label(),
        }
    }

    fn enabled(self, choices: &Choices) -> bool {
        match self {
            Self::Action(_) => true,
            Self::Submenu(section) => !section.items(choices).is_empty(),
        }
    }

    fn icon(self) -> Lucide {
        match self {
            Self::Action(TrayAction::Open) => Lucide::AppWindow,
            Self::Action(TrayAction::NewDownload) => Lucide::Plus,
            Self::Action(TrayAction::OpenFolder) => Lucide::FolderOpen,
            Self::Action(TrayAction::PauseAll) => Lucide::Pause,
            Self::Action(TrayAction::ResumeAll) => Lucide::Play,
            Self::Action(TrayAction::Quit) => Lucide::Power,
            Self::Submenu(Section::Queues) => Lucide::ListOrdered,
            Self::Submenu(Section::Speed) => Lucide::Gauge,
            Self::Submenu(Section::Proxy) => Lucide::Network,
        }
    }
}

impl Section {
    fn summary(self, choices: &Choices) -> Option<String> {
        let items = self.items(choices);
        if self == Self::Queues {
            let running = items.iter().filter(|item| item.checked).count();
            return Some(format!("{running}/{}", items.len()));
        }
        let selected = items.iter().find(|item| item.checked)?;
        if self == Self::Proxy {
            return Some(
                match tray_proxy::proxy_of(&selected.id)? {
                    ProxyUse::System => "System",
                    ProxyUse::Direct => "Off",
                    ProxyUse::Server(_) => "Saved profile",
                }
                .to_owned(),
            );
        }
        Some(
            selected
                .label
                .trim_end_matches(tray_speed::CUSTOM_SUFFIX)
                .to_owned(),
        )
    }
}

impl Panel {
    fn new(
        choices: Entity<Choices>,
        clicks: UnboundedSender<Clicked>,
        layout: Placement,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        #[cfg(not(windows))]
        window.defer(cx, |window, _| window.activate_window());
        Self {
            _appearance: theme::follow_system(window, cx),
            _activation: cx.observe_window_activation(window, |_, window, _| {
                if !window.is_window_active() {
                    window.remove_window();
                }
            }),
            _changes: cx.observe(&choices, |panel, choices, cx| {
                let choices = choices.read(cx);
                if let Some(section) = panel.section {
                    let items = section.items(choices);
                    if items.is_empty() {
                        panel.section = None;
                    }
                    if !items.iter().any(|item| item.id == panel.active.as_ref()) {
                        panel.active = section.label().into();
                    }
                }
                cx.notify();
            }),
            choices,
            clicks,
            focus,
            section: None,
            active: TrayAction::Open.id().into(),
            scroll: UniformListScrollHandle::new(),
            layout,
            pending: None,
            #[cfg(windows)]
            mask: region::Mask::default(),
        }
    }

    fn current(&self, choices: &Choices) -> Option<Entry> {
        Entry::ALL
            .into_iter()
            .find(|entry| entry.id() == self.active.as_ref() && entry.enabled(choices))
    }

    fn back(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(section) = self.section.take() {
            self.active = section.label().into();
            cx.notify();
        }
    }

    fn enter(&mut self, section: Section, keyboard: bool, cx: &mut Context<'_, Self>) {
        let items = section.items(self.choices.read(cx));
        if items.is_empty() {
            return;
        }
        let index = items.iter().position(|item| item.checked).unwrap_or(0);
        if self.section != Some(section) {
            self.scroll = UniformListScrollHandle::new();
            self.section = Some(section);
        }
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        self.active = if keyboard {
            items[index].id.clone().into()
        } else {
            section.label().into()
        };
        cx.notify();
    }

    fn point_at(&mut self, entry: Entry, cx: &mut Context<'_, Self>) {
        self.pending = None;
        if let Entry::Submenu(section) = entry
            && entry.enabled(self.choices.read(cx))
        {
            self.enter(section, false, cx);
        } else {
            self.section = None;
            self.active = entry.id().into();
            cx.notify();
        }
    }

    fn aiming_at_choices(&self, from: Point<Pixels>, to: Point<Pixels>) -> bool {
        let dx = to.x - from.x;
        if dx.abs() < px(8.) {
            return false;
        }
        let list = self.scroll.0.borrow().base_handle.bounds();
        let edge = if self.layout.left() {
            list.right()
        } else {
            list.left()
        };
        let distance = (edge - from.x) / dx;
        let y = from.y + (to.y - from.y) * distance;
        distance >= 1. && (list.top() - px(INSET)..=list.bottom() + px(INSET)).contains(&y)
    }

    fn hover(&mut self, entry: Entry, inside: bool, window: &Window, cx: &mut Context<'_, Self>) {
        if !inside {
            if self.pending.as_ref().is_some_and(|(row, _)| *row == entry) {
                self.pending = None;
            }
            return;
        }
        self.pending = None;
        if self.section.is_none_or(|s| entry == Entry::Submenu(s)) {
            self.point_at(entry, cx);
            return;
        }
        // Sample once per dwell, not on every mouse move. Keep the current
        // choices while a diagonal path still points through their near edge.
        let mut from = window.mouse_position();
        let task = cx.spawn_in(window, async move |panel, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(170))
                    .await;
                let aiming = panel.update_in(cx, |panel, window, cx| {
                    let to = window.mouse_position();
                    if panel.aiming_at_choices(from, to) {
                        from = to;
                        true
                    } else {
                        panel.point_at(entry, cx);
                        false
                    }
                });
                if !matches!(aiming, Ok(true)) {
                    break;
                }
            }
        });
        self.pending = Some((entry, task));
    }

    fn activate(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.pending = None;
        let choices = self.choices.read(cx);
        match self.current(choices) {
            Some(Entry::Submenu(section)) => return self.enter(section, true, cx),
            Some(Entry::Action(_)) => {}
            None if self.section.is_some_and(|s| {
                s.items(choices)
                    .iter()
                    .any(|item| item.id == self.active.as_ref())
            }) => {}
            None => return,
        }
        window.remove_window();
        super::app_may_be_quitting(&self.clicks.send(Clicked::Menu(self.active.to_string())));
    }

    /// A wheel scroll or a reorder can move the active choice off screen. Reveal it
    /// before accepting a key press that would change the queue, limit or proxy.
    fn reveal_hidden_choice(&self, choices: &Choices, window: &Window) -> bool {
        let Some(section) = self.section else {
            return false;
        };
        let items = section.items(choices);
        let Some(index) = items
            .iter()
            .position(|item| item.id == self.active.as_ref())
        else {
            return false;
        };
        // Each row is snapped to device pixels before the list repeats it. At fractional
        // scales the nominal height can be a whole row off by the end of the list.
        let row = window.pixel_snap(px(HEIGHT));
        let handle = self.scroll.0.borrow().base_handle.clone();
        let top = window.pixel_snap(row * index + handle.offset().y);
        if top >= px(0.)
            && window.pixel_snap(top + row) <= window.pixel_snap(handle.bounds().size.height)
        {
            return false;
        }
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        true
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<'_, Self>) {
        let key = event.keystroke.key.as_str();
        if let Some((entry, _)) = self.pending.take()
            && matches!(key, "enter" | "space")
        {
            self.point_at(entry, cx);
            cx.stop_propagation();
            return;
        }
        let choices = self.choices.read(cx);
        match key {
            "escape" if self.section.is_none() => window.remove_window(),
            "left" | "escape" => self.back(cx),
            "right" if matches!(self.current(choices), Some(Entry::Submenu(_))) => {
                self.activate(window, cx);
            }
            "enter" | "space" if !event.is_held => {
                if self.reveal_hidden_choice(choices, window) {
                    cx.notify();
                } else {
                    self.activate(window, cx);
                }
            }
            "up" | "down" | "home" | "end" | "tab" => {
                let previous = key == "up" || (key == "tab" && event.keystroke.modifiers.shift);
                let step = |index: usize, count: usize| match key {
                    "home" => 0,
                    "end" => count - 1,
                    _ if previous => (index + count - 1) % count,
                    _ => (index + 1) % count,
                };
                if let Some(section) = self.section
                    && self.current(choices).is_none()
                {
                    let items = section.items(choices);
                    let Some(current) = items
                        .iter()
                        .position(|item| item.id == self.active.as_ref())
                    else {
                        return;
                    };
                    let index = step(current, items.len());
                    self.active = items[index].id.clone().into();
                    self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
                } else {
                    self.section = None;
                    let entries: Vec<_> = Entry::ALL
                        .into_iter()
                        .filter(|e| e.enabled(choices) || e.id() == self.active.as_ref())
                        .collect();
                    let current = entries
                        .iter()
                        .position(|e| e.id() == self.active.as_ref())
                        .unwrap_or(0);
                    self.active = entries[step(current, entries.len())].id().into();
                }
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Panel {
    fn row(
        &self,
        id: SharedString,
        label: SharedString,
        icon: Lucide,
        enabled: bool,
        keyboard: bool,
        cx: &Context<'_, Self>,
    ) -> Stateful<Div> {
        let theme = cx.theme();
        let active = enabled && id == self.active;
        let checked = matches!(icon, Lucide::CircleDot | Lucide::SquareCheck);
        h_flex()
            .id(id.clone())
            .role(accesskit::Role::MenuItem)
            .aria_label(label.clone())
            .w_full()
            .h(px(HEIGHT))
            .flex_shrink_0()
            .px(px(9.))
            .gap(px(9.))
            .rounded(px(5.))
            .text_role(Role::Body, cx)
            .when(active, |row| {
                row.aria_active_descendant().when(keyboard, |row| {
                    row.bg(theme.list_active)
                        .px(px(8.))
                        .border_1()
                        .border_color(theme.list_active_border)
                })
            })
            .when(!enabled, |row| {
                row.opacity(0.5).aria_description("Unavailable")
            })
            .when(enabled, |row| {
                row.cursor_pointer()
                    .hover(|row| row.bg(theme.list_hover))
                    .on_click(cx.listener(move |panel, _, window, cx| {
                        panel.active = id.clone();
                        panel.activate(window, cx);
                    }))
            })
            .child(
                Icon::new(icon)
                    .with_size(tokens::ICON)
                    .text_color(if checked {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_middle()
                    .child(label),
            )
    }

    fn root_row(
        &self,
        entry: Entry,
        keyboard: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let choices = self.choices.read(cx);
        let enabled = entry.enabled(choices);
        let label = match entry {
            Entry::Action(action) => action.label(),
            Entry::Submenu(section) => section.label().to_owned(),
        };
        let mut row = self
            .row(
                entry.id().into(),
                label.into(),
                entry.icon(),
                enabled,
                keyboard,
                cx,
            )
            .on_hover(cx.listener(move |panel, inside, window, cx| {
                panel.hover(entry, *inside, window, cx);
            }));
        if let Entry::Submenu(section) = entry {
            let expanded = self.section == Some(section);
            row = row.aria_expanded(expanded).when(
                expanded && !(keyboard && self.active.as_ref() == entry.id()),
                |row| row.bg(cx.theme().list_hover),
            );
            if enabled && let Some(hint) = section.summary(choices) {
                row = row
                    .aria_description(hint.clone())
                    .child(div().text_role(Role::Meta, cx).child(hint));
            }
            row = row.child(
                Icon::new(if self.layout.left() {
                    Lucide::ChevronLeft
                } else {
                    Lucide::ChevronRight
                })
                .with_size(tokens::ICON_SMALL)
                .text_color(cx.theme().muted_foreground),
            );
        }
        v_flex()
            .flex_shrink_0()
            .when(entry.starts_group(), |item| item.child(divider(cx)))
            .child(row)
    }

    fn choice_row(
        &self,
        section: Section,
        item: &super::Choice,
        keyboard: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let (role, icon) = if section == Section::Queues {
            (
                accesskit::Role::MenuItemCheckBox,
                if item.checked {
                    Lucide::SquareCheck
                } else {
                    Lucide::Square
                },
            )
        } else {
            (
                accesskit::Role::MenuItemRadio,
                if item.checked {
                    Lucide::CircleDot
                } else {
                    Lucide::Circle
                },
            )
        };
        let hover: SharedString = item.id.clone().into();
        self.row(
            hover.clone(),
            item.label.clone().into(),
            icon,
            true,
            keyboard,
            cx,
        )
        .on_mouse_move(cx.listener(move |panel, _, _, cx| {
            panel.pending = None;
            if panel.active != hover {
                panel.active = hover.clone();
                cx.notify();
            }
        }))
        .role(role)
        .aria_toggled(item.checked.into())
    }
}

fn divider(cx: &App) -> Div {
    div()
        .w_full()
        .h(px(DIVIDER))
        .flex_shrink_0()
        .px(px(6.))
        .flex()
        .items_center()
        .child(div().w_full().h(px(1.)).bg(cx.theme().border))
}

fn panel(bounds: Bounds<Pixels>, cx: &App) -> Div {
    v_flex()
        .absolute()
        .left(bounds.left())
        .top(bounds.top())
        .w(bounds.size.width)
        .h(bounds.size.height)
        .p(px(INSET))
        .bg(cx.theme().popover)
        .rounded(px(11.))
        .border_1()
        .border_color(cx.theme().border)
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = cx.theme();
        window.set_rem_size(theme.font_size);
        let keyboard = window.last_input_was_keyboard();
        let root = panel(self.layout.root, cx)
            .id("tray-menu")
            .role(accesskit::Role::Menu)
            .aria_label(host::CHANNEL.name())
            .children(
                Entry::ALL
                    .into_iter()
                    .map(|entry| self.root_row(entry, keyboard, cx)),
            );
        let flyout = self.section.map(|section| {
            let count = section.items(self.choices.read(cx)).len();
            let height = window.pixel_snap(px(HEIGHT)) * count.min(VISIBLE_CHOICES);
            let bounds = self.layout.flyout(section, height);
            let list = uniform_list(
                "tray-choices",
                count,
                cx.processor(move |panel, range: std::ops::Range<usize>, _, cx| {
                    let items = section.items(panel.choices.read(cx));
                    range
                        .filter_map(|i| items.get(i))
                        .map(|item| panel.choice_row(section, item, keyboard, cx))
                        .collect()
                }),
            )
            .track_scroll(&self.scroll)
            .flex_shrink_0()
            .h(height)
            .w_full();
            let child = panel(bounds, cx)
                .id(("tray-flyout", section as usize))
                .role(accesskit::Role::Menu)
                .aria_label(section.label())
                .child(list);
            (bounds, child)
        });
        let surface = div()
            .id("tray-surface")
            .role(accesskit::Role::Group)
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .font_family(theme.font_family.clone())
            .child(root);
        #[cfg(windows)]
        self.mask.sync(
            self.layout,
            flyout.as_ref().map(|(bounds, _)| *bounds),
            window,
            cx,
        );
        surface.children(flyout.map(|(_, menu)| menu))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tray::{icon_click, tray_speed};
    use gpui_kit::{Modifiers, TestAppContext, VisualTestContext};
    use tray_icon::dpi::{PhysicalPosition, PhysicalSize};
    use tray_icon::{MouseButton, MouseButtonState, Rect, TrayIconEvent, TrayIconId};
    use wirecatch_shell::tray::Choice;

    fn click(button: MouseButton, button_state: MouseButtonState, x: f64) -> Option<Clicked> {
        icon_click(&TrayIconEvent::Click {
            button,
            button_state,
            id: TrayIconId::new("tray"),
            position: PhysicalPosition::new(x, 1575.),
            rect: Rect {
                position: PhysicalPosition::new(-90., 1560.),
                size: PhysicalSize::new(30, 30),
            },
        })
    }

    #[test]
    fn right_release_centers_on_the_icon_even_if_the_cursor_is_elsewhere() {
        assert!(matches!(
            click(MouseButton::Left, MouseButtonState::Up, -70.),
            Some(Clicked::Icon)
        ));
        assert!(click(MouseButton::Right, MouseButtonState::Down, -70.).is_none());
        let work = Bounds::new(point(px(-1920.), px(0.)), size(px(1920.), px(1040.)));
        for x in [-70., 500.] {
            let Some(Clicked::Context(icon)) = click(MouseButton::Right, MouseButtonState::Up, x)
            else {
                panic!("right release must open the context menu");
            };
            assert_eq!(center(icon), PhysicalPosition::new(-75., 1575.));
            let menu = placement(icon, 1.5, work).unwrap();
            assert!(menu.left());
            assert_eq!(menu.window.bottom_right(), work.bottom_right());
        }
    }

    #[test]
    fn menu_meets_the_taskbar_or_the_overflow_icon_at_fractional_scale() {
        let work = Bounds::new(point(px(-1536.), px(0.)), size(px(1536.), px(816.)));
        let menu = |x, y| {
            let menu = placement(
                Rect {
                    position: PhysicalPosition::new(x, y),
                    size: PhysicalSize::new(40, 40),
                },
                1.25,
                work,
            )
            .unwrap();
            Bounds::new(menu.window.origin + menu.root.origin, menu.root.size)
        };
        let bottom = menu(-270., 1020.);
        assert_eq!(bottom.bottom(), work.bottom());
        assert_eq!(bottom.center().x, px(-200.));
        assert_eq!(menu(-270., -40.).top(), work.top());
        assert_eq!(menu(-1960., 480.).left(), work.left());
        assert_eq!(menu(0., 480.).right(), work.right());
        assert_eq!(menu(-270., 900.).bottom(), px(720.));
        assert_eq!(menu(-270., 100.).top(), px(112.));
    }

    #[test]
    fn a_narrow_screen_moves_the_root_only_enough_to_fit_both_panels() {
        let icon = Rect {
            position: PhysicalPosition::new(300., 480.),
            size: PhysicalSize::new(40, 40),
        };
        let work = |width| Bounds::new(point(px(0.), px(0.)), size(px(width), px(480.)));
        let menu = placement(icon, 1., work(640.)).unwrap();
        let child = menu.flyout(Section::Speed, px(HEIGHT) * 8_usize);
        assert_eq!(menu.window.right(), px(640.));
        assert_eq!(menu.window.left(), px(156.));
        assert_eq!(menu.root.right() + px(4.), child.left());
        assert_eq!(child.bottom(), menu.root.bottom());
        assert!(placement(icon, 1., work(484.)).is_some());
        assert!(placement(icon, 1., work(483.)).is_none());
    }

    #[gpui_kit::test]
    fn hovering_keeps_the_root_and_crossing_a_sibling_does_not_steal_the_click(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::component::init);
        let choices = many_queues(cx);
        choices.update(cx, |choices, _| choices.speeds = tray_speed::items(None));
        let (clicks, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = launch(choices, clicks, cx);
        let mut view = VisualTestContext::from_window(handle.into(), cx);
        let pointer = |x, y| point(px(x), px(y));
        view.simulate_mouse_move(pointer(80., 205.), None, Modifiers::none());
        view.run_until_parked();
        assert!(
            handle
                .read_with(&view, |panel, _| panel.section == Some(Section::Speed))
                .unwrap()
        );
        view.simulate_mouse_move(pointer(210., 170.), None, Modifiers::none());
        view.simulate_mouse_move(pointer(320., 209.), None, Modifiers::none());
        view.executor()
            .advance_clock(std::time::Duration::from_millis(250));
        view.run_until_parked();
        view.simulate_click(pointer(320., 209.), Modifiers::none());
        assert!(matches!(rx.try_recv(), Ok(Clicked::Menu(id)) if id == "speed:off"));
    }

    #[gpui_kit::test]
    fn enter_during_hover_grace_never_dispatches_a_previous_choice(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let choices = many_queues(cx);
        choices.update(cx, |choices, _| choices.speeds = tray_speed::items(None));
        let (clicks, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = launch(choices, clicks, cx);
        let mut view = VisualTestContext::from_window(handle.into(), cx);
        view.simulate_keystrokes("end up right");
        view.simulate_mouse_move(point(px(80.), px(172.)), None, Modifiers::none());
        view.simulate_keystrokes("enter");
        assert!(rx.try_recv().is_err());
        assert!(
            handle
                .read_with(&view, |panel, _| panel.section == Some(Section::Queues))
                .unwrap()
        );
        view.simulate_mouse_move(point(px(80.), px(205.)), None, Modifiers::none());
        view.run_until_parked();
        view.executor()
            .advance_clock(std::time::Duration::from_millis(250));
        view.run_until_parked();
        view.simulate_keystrokes("enter enter");
        assert!(matches!(rx.try_recv(), Ok(Clicked::Menu(id)) if id == "speed:off"));
    }

    #[gpui_kit::test]
    fn moving_slowly_across_proxy_to_the_last_speed_keeps_the_speed_choices(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::component::init);
        let choices = cx.new(|_| Choices {
            speeds: tray_speed::items(None),
            proxies: tray_proxy::items(&wirecatch_protocol::proxy::ProxySettings::default(), &[]),
            ..Choices::default()
        });
        let (clicks, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = crate::tests::open_window(cx, |cx| {
            let icon = Rect {
                position: PhysicalPosition::new(310., 450.),
                size: PhysicalSize::new(40, 40),
            };
            let work = Bounds::new(point(px(0.), px(0.)), size(px(736.), px(352.)));
            let display = cx.primary_display().unwrap();
            open(
                choices,
                clicks,
                display.id(),
                placement(icon, 1.25, work).unwrap(),
                cx,
            )
        });
        let mut view = VisualTestContext::from_window(handle.into(), cx);
        view.simulate_scale_factor_change(1.25);
        for step in 0..=35_u16 {
            let t = f32::from(step) / 35.;
            let at = point(px(60. + t * 316.), px(208. + t * 66.));
            view.simulate_mouse_move(at, None, Modifiers::none());
            view.executor()
                .advance_clock(std::time::Duration::from_millis(17));
            view.run_until_parked();
        }
        view.simulate_click(point(px(376.), px(274.)), Modifiers::none());
        assert!(matches!(rx.try_recv(), Ok(Clicked::Menu(id)) if id == "speed:104857600"));
    }

    fn launch(
        choices: Entity<Choices>,
        clicks: UnboundedSender<Clicked>,
        cx: &mut TestAppContext,
    ) -> WindowHandle<Panel> {
        let handle = crate::tests::open_window(cx, |cx| {
            let display = cx.primary_display().unwrap();
            let area = display.visible_bounds();
            open(
                choices,
                clicks,
                display.id(),
                placement(Rect::default(), 1., area).unwrap(),
                cx,
            )
        });
        cx.run_until_parked();
        handle
    }

    #[gpui_kit::test]
    fn escape_backs_out_then_closes_and_a_new_menu_accepts_clicks(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let choices = cx.new(|_| Choices::default());
        let (clicks, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = launch(choices.clone(), clicks.clone(), cx);
        cx.simulate_keystrokes(handle.into(), "end up");
        assert_eq!(
            handle
                .read_with(cx, |panel, _| panel.active.clone())
                .unwrap()
                .as_ref(),
            TrayAction::ResumeAll.id()
        );
        choices.update(cx, |choices, cx| {
            choices.speeds = tray_speed::items(None);
            cx.notify();
        });
        cx.simulate_keystrokes(handle.into(), "down right down escape");
        assert_eq!(
            handle
                .read_with(cx, |panel, _| panel.active.clone())
                .unwrap()
                .as_ref(),
            Section::Speed.label()
        );
        cx.simulate_keystrokes(handle.into(), "escape");
        assert_eq!(cx.windows().len(), 0);
        assert!(rx.try_recv().is_err());

        let handle = launch(choices, clicks, cx);
        let mut view = VisualTestContext::from_window(handle.into(), cx);
        view.simulate_click(point(px(70.), px(51.)), Modifiers::none());
        assert_eq!(cx.windows().len(), 0);
        assert!(
            matches!(rx.try_recv(), Ok(Clicked::Menu(id)) if id == TrayAction::NewDownload.id())
        );
    }

    #[gpui_kit::test]
    fn the_tray_cannot_receive_notifications_and_closes_on_blur(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let choices = cx.new(|_| Choices::default());
        let (clicks, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = launch(choices, clicks, cx);
        assert!(cx.read(crate::backend::window_in_front).is_none());
        let weak = handle.entity(cx).unwrap().downgrade();
        VisualTestContext::from_window(handle.into(), cx).deactivate_window();
        assert_eq!(cx.windows().len(), 0);
        assert!(weak.upgrade().is_none());
        assert!(rx.try_recv().is_err());
    }

    fn many_queues(cx: &mut TestAppContext) -> Entity<Choices> {
        cx.new(|_| Choices {
            queues: (1..=80)
                .map(|id| Choice {
                    id: format!("queue:{id}"),
                    label: format!("Queue {id}"),
                    checked: id == 1,
                })
                .collect(),
            ..Choices::default()
        })
    }

    #[gpui_kit::test]
    fn enter_activates_the_visible_last_queue_at_fractional_scale(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let (clicks, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = launch(many_queues(cx), clicks, cx);
        cx.simulate_window_scale_factor_change(handle.into(), 1.25);
        cx.simulate_keystrokes(handle.into(), "end up right end");
        cx.simulate_keystrokes(handle.into(), "enter");
        assert!(matches!(rx.try_recv(), Ok(Clicked::Menu(id)) if id == "queue:80"));
    }

    #[gpui_kit::test]
    fn a_queue_stays_selected_by_id_when_the_list_changes(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let choices = many_queues(cx);
        let (clicks, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = launch(choices.clone(), clicks, cx);
        cx.simulate_keystrokes(handle.into(), "end up right end");
        choices.update(cx, |choices, cx| {
            choices.queues.swap(0, 79);
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes(handle.into(), "enter");
        assert!(rx.try_recv().is_err(), "reveal the offscreen queue first");
        cx.simulate_keystrokes(handle.into(), "enter");
        assert_eq!(cx.windows().len(), 0);
        assert!(matches!(rx.try_recv(), Ok(Clicked::Menu(id)) if id == "queue:80"));
    }
}
