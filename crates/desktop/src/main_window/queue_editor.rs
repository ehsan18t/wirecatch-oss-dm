//! A queue's own page in the main window (D255): its icon and name, then its settings under tabs,
//! General (description, its own folder, D94), Rules, Limits, Schedule, Network and Notifications.
//! A limit follows the app's until it is switched on (D72.1). Its rules and its proxy have editors
//! of their own.

mod icon_picker;
mod tabs;

use gpui_kit::component::Size;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::time_field::{TimeFieldEvent, TimeFieldState};
use gpui_kit::{App, AppContext as _, Context, Entity, Subscription, WeakEntity, Window};
use jiff::civil::Time;
use wirecatch_protocol::QueueId;
use wirecatch_protocol::app::{
    MAX_CONCURRENT_DOWNLOADS, MAX_CONNECTIONS_PER_DOWNLOAD, PortablePath, Queue, QueueNotify,
    QueueSettings, Schedule, Setting, TimeOfDay, Weekday,
};
use wirecatch_protocol::rules::AddDownloads;
use wirecatch_shell::api;

use super::queue_proxy::{self, ProxyForm};
use super::queue_rules::{self, RulesForm};
use super::{MainWindow, queue_header};
use crate::backend::{Backend, said};
use crate::library::Library;
use crate::{files, text};
use icon_picker::{IconPicked, IconPicker};

/// The queue name is the page title. Large buttons alone are shorter than a large input.
const HEADER_SIZE: Size = Size::Large;
/// What a speed limit switched on starts at when the app has none.
const FIRST_SPEED_LIMIT: u64 = 2 * Unit::Mb.bytes();
/// A schedule switched on starts as one night.
const FIRST_START: TimeOfDay = TimeOfDay { hour: 1, minute: 0 };
const FIRST_STOP: TimeOfDay = TimeOfDay { hour: 7, minute: 0 };
const WEEK: [(Weekday, &str); 7] = [
    (Weekday::Mon, "Mon"),
    (Weekday::Tue, "Tue"),
    (Weekday::Wed, "Wed"),
    (Weekday::Thu, "Thu"),
    (Weekday::Fri, "Fri"),
    (Weekday::Sat, "Sat"),
    (Weekday::Sun, "Sun"),
];
const FOLDER_BY_TYPE: &str = "By file type, as Settings sorts them";

/// A setting of the queue's own, off until switched on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Own {
    Concurrent,
    Speed,
    Connections,
    Schedule,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Unit {
    Kb,
    Mb,
}

impl Unit {
    const fn bytes(self) -> u64 {
        match self {
            Self::Kb => 1024,
            Self::Mb => 1024 * 1024,
        }
    }

    fn of(bytes: u64) -> Self {
        if bytes >= Self::Mb.bytes() {
            Self::Mb
        } else {
            Self::Kb
        }
    }

    fn step(self) -> f64 {
        match self {
            Self::Kb => 50.,
            Self::Mb => 0.5,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Editing,
    Saving,
}

/// A tab of the page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Section {
    General,
    Rules,
    Limits,
    Schedule,
    Network,
    Notifications,
}

impl Section {
    const ALL: [Self; 6] = [
        Self::General,
        Self::Rules,
        Self::Limits,
        Self::Schedule,
        Self::Network,
        Self::Notifications,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Rules => "Rules",
            Self::Limits => "Limits",
            Self::Schedule => "Schedule",
            Self::Network => "Network",
            Self::Notifications => "Notifications",
        }
    }

    fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|section| *section == self)
            .unwrap_or_default()
    }
}

/// What the form cannot save, and the tab to show it on.
type Problem = (Section, String);

pub struct QueueForm {
    library: Entity<Library>,
    main: WeakEntity<MainWindow>,
    /// The baseline for unsaved edits, including later sidebar switches. None for a new queue.
    original: Option<Queue>,
    section: Section,
    icon: Entity<IconPicker>,
    name: Entity<InputState>,
    description: Entity<InputState>,
    folder: Option<String>,
    /// The settings switched on to be the queue's own.
    own: Vec<Own>,
    concurrent: Entity<InputState>,
    limit: Entity<InputState>,
    /// The limit the field opened on, kept exact while its shown value stays.
    opened_limit: u64,
    unit: Unit,
    connections: Entity<InputState>,
    start: Entity<TimeFieldState>,
    until_empty: bool,
    stop: Entity<TimeFieldState>,
    /// The days pressed: all seven for every day.
    days: Vec<Weekday>,
    notify: QueueNotify,
    /// Why the form cannot be saved, or why saving failed.
    problem: Option<String>,
    stage: Stage,
    rules: Entity<RulesForm>,
    proxy: Entity<ProxyForm>,
    _subscriptions: Vec<Subscription>,
}

/// What the page opens on.
pub(super) enum Opening {
    /// A queue that exists.
    Queue(QueueId),
    /// A queue not made yet.
    New,
}

impl Opening {
    /// The queue as it is, if it exists, and the settings the form starts from.
    fn read(self, library: &Library) -> (Option<Queue>, QueueSettings) {
        match self {
            Self::Queue(id) => {
                let original = library.queue(id).cloned();
                let opened = original
                    .as_ref()
                    .map_or_else(|| QueueSettings::new(""), |queue| queue.settings.clone());
                (original, opened)
            }
            Self::New => (None, QueueSettings::new("")),
        }
    }
}

impl QueueForm {
    pub(super) fn new(
        library: Entity<Library>,
        opening: Opening,
        main: WeakEntity<MainWindow>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let (original, opened) = opening.read(library.read(cx));
        let queue = original.as_ref().map(|queue| queue.id);
        let app = library.read(cx).settings.clone();

        let name =
            crate::ui::dialog::text_field(&opened.name, "For example: Overnight", window, cx);
        let description = crate::ui::dialog::text_field(
            &opened.description,
            "For example: Large files, overnight",
            window,
            cx,
        );
        let concurrent = number_field(
            opened.max_concurrent.own().unwrap_or_else(|| {
                app.as_ref()
                    .map_or(1, |s| s.max_concurrent_downloads.saturating_sub(1).max(1))
            }),
            MAX_CONCURRENT_DOWNLOADS,
            window,
            cx,
        );
        let connections = number_field(
            u32::from(
                opened
                    .connections
                    .own()
                    .unwrap_or_else(|| app.as_ref().map_or(1, |s| s.connections_per_download)),
            ),
            u32::from(MAX_CONNECTIONS_PER_DOWNLOAD),
            window,
            cx,
        );
        let limit_bytes = opened
            .speed_limit
            .own()
            .or(app.as_ref().and_then(|s| s.global_speed_limit))
            .unwrap_or(FIRST_SPEED_LIMIT);
        let unit = Unit::of(limit_bytes);
        let limit = limit_field(limit_bytes, unit, window, cx);
        let schedule = opened.schedule.as_ref();
        let start = time_field(schedule.map_or(FIRST_START, |s| s.start), window, cx);
        let stop = time_field(
            schedule.and_then(|s| s.stop).unwrap_or(FIRST_STOP),
            window,
            cx,
        );
        let icon = cx.new(|cx| IconPicker::new(opened.icon.clone(), window, cx));
        let (rules, proxy) = editors(&library, queue, &name, &opened, window, cx);
        let mut subscriptions = forget_problem_on_edit(
            [&name, &description, &concurrent, &limit, &connections],
            [&start, &stop],
            (&icon, &rules, &proxy),
            cx,
        );
        subscriptions.extend(Self::watch_rules_switch(&library, &opened, cx));
        Self {
            library,
            main,
            rules,
            proxy,
            icon,
            name,
            description,
            folder: opened.folder.own_ref().map(|folder| folder.0.clone()),
            own: owned(&opened),
            concurrent,
            limit,
            opened_limit: limit_bytes,
            unit,
            connections,
            start,
            until_empty: schedule.is_some_and(|s| s.stop.is_none()),
            stop,
            days: pressed_days(schedule),
            notify: opened.notify,
            problem: None,
            stage: Stage::Editing,
            original,
            section: Section::General,
            _subscriptions: subscriptions,
        }
    }

    /// A sidebar switch is already saved. Follow it without replacing any unsaved rule values.
    fn watch_rules_switch(
        library: &Entity<Library>,
        opened: &QueueSettings,
        cx: &mut Context<'_, Self>,
    ) -> Option<Subscription> {
        if !matches!(opened.add_downloads, AddDownloads::Auto(_)) {
            return None;
        }
        let mut revision = library.read(cx).revisions.queues;
        Some(cx.observe(library, move |form, library, cx| {
            let library = library.read(cx);
            if revision == library.revisions.queues {
                return;
            }
            revision = library.revisions.queues;
            if let Some(original) = &mut form.original
                && let AddDownloads::Auto(before) = &mut original.settings.add_downloads
                && let Some(on) = library.queue(original.id).and_then(queue_header::rules_on)
                && before.enabled != on
            {
                before.enabled = on;
                form.rules.update(cx, |rules, cx| rules.set_on(on, cx));
            }
        }))
    }

    /// The id of the queue being edited, or `None` when creating a new queue.
    pub(super) fn editing_queue(&self) -> Option<QueueId> {
        self.original.as_ref().map(|queue| queue.id)
    }

    /// Gives the keyboard to the name of `form`'s queue.
    pub(super) fn focus_name(form: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let name = form.read(cx).name.clone();
        name.update(cx, |name, cx| name.focus(window, cx));
    }

    pub(super) fn close_icon_picker(form: &Entity<Self>, cx: &mut App) -> bool {
        let icon = form.read(cx).icon.clone();
        icon.update(cx, IconPicker::close)
    }

    #[cfg(test)]
    pub(super) fn name_focused(&self, window: &Window, cx: &App) -> bool {
        use gpui_kit::Focusable as _;
        self.name.read(cx).focus_handle(cx).is_focused(window)
    }

    #[cfg(test)]
    pub(super) fn open_icon_picker(form: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let icon = form.read(cx).icon.clone();
        icon.update(cx, |picker, cx| picker.set_open(true, window, cx));
    }

    #[cfg(test)]
    pub(super) fn icon_picker_open(&self, cx: &App) -> bool {
        self.icon.read(cx).is_open()
    }

    /// Whether leaving would lose something: an edit to the queue, or anything set for a new one.
    pub(super) fn has_changes(&self, cx: &App) -> bool {
        let before = self
            .original
            .as_ref()
            .map_or_else(|| QueueSettings::new(""), |queue| queue.settings.clone());
        !self.typed(cx).is_ok_and(|typed| typed == before)
    }

    fn read(&self, cx: &App) -> Result<QueueSettings, Problem> {
        let settings = self.typed(cx)?;
        if settings.name.is_empty() {
            return Err((self.section, "Give the queue a name.".to_owned()));
        }
        Ok(settings)
    }

    /// The queue as the form has it, its name maybe empty.
    fn typed(&self, cx: &App) -> Result<QueueSettings, Problem> {
        let name = self.name.read(cx).value().trim().to_owned();
        let mut settings = self
            .original
            .as_ref()
            .map_or_else(|| QueueSettings::new(""), |queue| queue.settings.clone());
        settings.name = name;
        self.description
            .read(cx)
            .value()
            .trim()
            .clone_into(&mut settings.description);
        settings.folder = own_if(self.folder.is_some(), || {
            PortablePath(self.folder.clone().unwrap_or_default())
        });
        settings.icon = self.icon.read(cx).selected();
        let limits = |problem: String| (Section::Limits, problem);
        settings.max_concurrent = if self.is_own(Own::Concurrent) {
            Setting::Own(whole(&self.concurrent, MAX_CONCURRENT_DOWNLOADS, cx).ok_or_else(
                || limits(format!("Downloads at the same time must be between 1 and {MAX_CONCURRENT_DOWNLOADS}.")),
            )?)
        } else {
            Setting::Global
        };
        settings.connections = if self.is_own(Own::Connections) {
            let most = u32::from(MAX_CONNECTIONS_PER_DOWNLOAD);
            let typed = whole(&self.connections, most, cx).and_then(|n| u8::try_from(n).ok());
            Setting::Own(typed.ok_or_else(|| {
                limits(format!(
                    "Connections per download must be between 1 and {most}."
                ))
            })?)
        } else {
            Setting::Global
        };
        settings.speed_limit = if self.is_own(Own::Speed) {
            Setting::Own(
                limit_from(&self.limit.read(cx).value(), self.unit, self.opened_limit).ok_or_else(
                    || limits("Enter a speed limit above zero, or turn the limit off.".to_owned()),
                )?,
            )
        } else {
            Setting::Global
        };
        settings.schedule = if self.is_own(Own::Schedule) {
            Some(
                self.schedule(cx)
                    .map_err(|problem| (Section::Schedule, problem))?,
            )
        } else {
            None
        };
        settings.notify = self.notify;
        let draft = self.rules.read(cx).add_downloads(cx);
        // An empty automatic queue switched off in the sidebar still has a switch.
        if !matches!((&settings.add_downloads, &draft), (AddDownloads::Auto(saved), AddDownloads::Manual)
            if !saved.enabled && !queue_rules::has_rules(saved))
        {
            settings.add_downloads = draft;
        }
        settings.proxy = self.proxy.read(cx).proxy();
        settings.exceptions = self.proxy.read(cx).exceptions(cx);
        Ok(settings)
    }

    fn schedule(&self, cx: &App) -> Result<Schedule, String> {
        let start = time_of_day(self.start.read(cx).time());
        let stop = (!self.until_empty).then(|| time_of_day(self.stop.read(cx).time()));
        if stop == Some(start) {
            return Err(
                "The start and stop times are the same. Pick a different stop time.".to_owned(),
            );
        }
        if self.days.is_empty() {
            return Err("Pick at least one day.".to_owned());
        }
        Ok(Schedule {
            start,
            stop,
            days: saved_days(&self.days),
        })
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.stage == Stage::Saving {
            return;
        }
        let settings = match self.read(cx) {
            Ok(settings) => settings,
            Err((section, problem)) => {
                self.section = section;
                self.problem = Some(problem);
                cx.notify();
                return;
            }
        };
        let id = self.editing_queue();
        let opened_rules = self.original.as_ref().and_then(queue_header::rules_on);
        let name = settings.name.clone();
        self.stage = Stage::Saving;
        self.problem = None;
        cx.notify();
        let saved = Backend::run(cx, move |manager| async move {
            match id {
                Some(id) => api::edit_queue(&manager, id, settings, opened_rules).map(|()| id),
                None => api::create_queue(&manager, settings).map(|queue| queue.id),
            }
        });
        let main = self.main.clone();
        cx.spawn_in(window, async move |form, cx| {
            let Some(outcome) = said(saved.await) else {
                return;
            };
            crate::closing::may_have_closed(form.update_in(cx, |form, window, cx| {
                form.stage = Stage::Editing;
                match outcome {
                    Ok(saved) => {
                        let shown = cx.entity_id();
                        crate::closing::may_have_closed(main.update(cx, |main, cx| {
                            // The person may have left the page while it saved.
                            if main.queue_page.as_ref().map(Entity::entity_id) == Some(shown) {
                                main.leave_queue_page(saved, &name, window, cx);
                            }
                        }));
                    }
                    Err(problem) => {
                        form.problem = Some(problem);
                        cx.notify();
                    }
                }
            }));
        })
        .detach();
    }

    /// Back to the downloads, asking first when something is not saved.
    fn cancel(&self, window: &mut Window, cx: &mut App) {
        let main = self.main.clone();
        // Deferred: leaving reads this form, which is being updated now.
        window.defer(cx, move |window, cx| {
            crate::closing::may_have_closed(
                main.update(cx, |main, cx| main.close_queue_page(window, cx)),
            );
        });
    }

    /// Asks before deleting the queue; the page closes once it is deleted.
    fn delete(&self, window: &mut Window, cx: &mut App) {
        let Some(id) = self.original.as_ref().map(|queue| queue.id) else {
            return;
        };
        crate::closing::may_have_closed(
            self.main
                .update(cx, |main, cx| main.delete_queue(id, window, cx)),
        );
    }

    fn choose_folder(cx: &mut Context<'_, Self>) {
        let picked = files::choose_folder(cx);
        cx.spawn(async move |form, cx| {
            let Some(folder) = picked.await else {
                return;
            };
            crate::closing::may_have_closed(form.update(cx, |form, cx| {
                form.set_folder(Some(folder), cx);
            }));
        })
        .detach();
    }

    fn set_folder(&mut self, folder: Option<String>, cx: &mut Context<'_, Self>) {
        self.folder = folder;
        self.problem = None;
        cx.notify();
    }

    fn set_until_empty(&mut self, until_empty: bool, cx: &mut Context<'_, Self>) {
        self.until_empty = until_empty;
        self.problem = None;
        cx.notify();
    }

    fn set_notify(&mut self, notify: QueueNotify, cx: &mut Context<'_, Self>) {
        self.notify = notify;
        self.problem = None;
        cx.notify();
    }

    fn is_own(&self, setting: Own) -> bool {
        self.own.contains(&setting)
    }

    fn switch(&mut self, setting: Own, on: bool, cx: &mut Context<'_, Self>) {
        self.own.retain(|own| *own != setting);
        if on {
            self.own.push(setting);
        }
        self.problem = None;
        cx.notify();
    }

    /// Types the limit in `unit`, keeping the speed typed.
    fn set_unit(&mut self, unit: Unit, window: &mut Window, cx: &mut Context<'_, Self>) {
        if unit == self.unit {
            return;
        }
        let bytes = limit_from(&self.limit.read(cx).value(), self.unit, self.opened_limit);
        self.unit = unit;
        self.limit.update(cx, |state, cx| {
            if let Some(bytes) = bytes {
                state.set_value(in_unit(bytes, unit), window, cx);
            }
            state.set_step(Some(unit.step().into()), window, cx);
        });
        self.problem = None;
        cx.notify();
    }
}

/// The rules and proxy editors, which keep their own state.
fn editors(
    library: &Entity<Library>,
    queue: Option<QueueId>,
    name: &Entity<InputState>,
    opened: &QueueSettings,
    window: &mut Window,
    cx: &mut Context<'_, QueueForm>,
) -> (Entity<RulesForm>, Entity<ProxyForm>) {
    let rules = cx.new(|cx| {
        RulesForm::new(
            library,
            queue,
            name.clone(),
            &opened.add_downloads,
            window,
            cx,
        )
    });
    let proxy = cx.new(|cx| {
        ProxyForm::new(
            library.clone(),
            opened.proxy,
            opened.exceptions.clone(),
            window,
            cx,
        )
    });
    (rules, proxy)
}

/// Any field, time, icon, rule or proxy change clears the problem the form showed.
fn forget_problem_on_edit(
    fields: [&Entity<InputState>; 5],
    times: [&Entity<TimeFieldState>; 2],
    (icon, rules, proxy): (&Entity<IconPicker>, &Entity<RulesForm>, &Entity<ProxyForm>),
    cx: &mut Context<'_, QueueForm>,
) -> Vec<Subscription> {
    let mut subs: Vec<Subscription> = fields
        .into_iter()
        .map(|field| {
            cx.subscribe(field, |form: &mut QueueForm, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    form.problem = None;
                    cx.notify();
                }
            })
        })
        .collect();
    subs.extend(times.into_iter().map(|time| {
        cx.subscribe(
            time,
            |form: &mut QueueForm, _, event: &TimeFieldEvent, cx| {
                let TimeFieldEvent::Change(_) = event;
                form.problem = None;
                cx.notify();
            },
        )
    }));
    subs.push(
        cx.subscribe(icon, |form: &mut QueueForm, _, _: &IconPicked, cx| {
            form.problem = None;
            cx.notify();
        }),
    );
    subs.push(cx.subscribe(
        rules,
        |form: &mut QueueForm, _, _: &queue_rules::Changed, cx| {
            form.problem = None;
            cx.notify();
        },
    ));
    subs.push(cx.subscribe(
        proxy,
        |form: &mut QueueForm, _, _: &queue_proxy::Changed, cx| {
            form.problem = None;
            cx.notify();
        },
    ));
    subs
}

fn number_field(
    value: u32,
    most: u32,
    window: &mut Window,
    cx: &mut Context<'_, QueueForm>,
) -> Entity<InputState> {
    cx.new(|cx| {
        let mut state = InputState::new(window, cx)
            .step(1.)
            .min(1.)
            .max(f64::from(most));
        state.set_value(value.to_string(), window, cx);
        state
    })
}

fn limit_field(
    bytes: u64,
    unit: Unit,
    window: &mut Window,
    cx: &mut Context<'_, QueueForm>,
) -> Entity<InputState> {
    cx.new(|cx| {
        let mut state = InputState::new(window, cx).min(0.).step(unit.step());
        state.set_value(in_unit(bytes, unit), window, cx);
        state
    })
}

fn time_field(at: TimeOfDay, window: &mut Window, cx: &mut App) -> Entity<TimeFieldState> {
    let time = wirecatch_queues::schedule::to_time(at).unwrap_or_default();
    cx.new(|cx| {
        let mut state = TimeFieldState::new(window, cx).hour_cycle(text::hour_cycle());
        state.set_time(time, window, cx);
        state
    })
}

fn time_of_day(time: Time) -> TimeOfDay {
    TimeOfDay {
        hour: u8::try_from(time.hour()).unwrap_or_default(),
        minute: u8::try_from(time.minute()).unwrap_or_default(),
    }
}

fn own_if<T>(own: bool, value: impl FnOnce() -> T) -> Setting<T> {
    if own {
        Setting::Own(value())
    } else {
        Setting::Global
    }
}

/// A whole number from 1 to `most` typed in `field`.
fn whole(field: &Entity<InputState>, most: u32, cx: &App) -> Option<u32> {
    let typed: u32 = field.read(cx).value().trim().parse().ok()?;
    (1..=most).contains(&typed).then_some(typed)
}

/// A typed speed limit in bytes per second, to the thousandth of `unit`; `None` unless it is a
/// number above zero. A comma reads as a decimal point.
fn speed_limit(typed: &str, unit: Unit) -> Option<u64> {
    let typed = typed.trim().replace(',', ".");
    let (whole, fraction) = typed.split_once('.').unwrap_or((&typed, ""));
    if whole.is_empty() && fraction.is_empty()
        || !whole
            .chars()
            .chain(fraction.chars())
            .all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let whole: u64 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let thousandths: u64 = format!("{:0<3}", &fraction[..fraction.len().min(3)])
        .parse()
        .ok()?;
    let bytes = whole
        .checked_mul(unit.bytes())?
        .checked_add(thousandths * unit.bytes() / 1000)?;
    (bytes > 0).then_some(bytes)
}

/// The limit in the field: `opened` while it still reads as shown, as showing it may round it.
fn limit_from(typed: &str, unit: Unit, opened: u64) -> Option<u64> {
    if typed.trim() == in_unit(opened, unit) {
        return Some(opened);
    }
    speed_limit(typed, unit)
}

/// `bytes` in `unit` to one decimal, without a trailing `.0`.
fn in_unit(bytes: u64, unit: Unit) -> String {
    let tenths = bytes.saturating_mul(10).saturating_add(unit.bytes() / 2) / unit.bytes();
    match tenths % 10 {
        0 => (tenths / 10).to_string(),
        tenth => format!("{}.{tenth}", tenths / 10),
    }
}

fn owned(opened: &QueueSettings) -> Vec<Own> {
    [
        (Own::Concurrent, opened.max_concurrent.own().is_some()),
        (Own::Speed, opened.speed_limit.own().is_some()),
        (Own::Connections, opened.connections.own().is_some()),
        (Own::Schedule, opened.schedule.is_some()),
    ]
    .into_iter()
    .filter_map(|(setting, own)| own.then_some(setting))
    .collect()
}

/// The days to press for a saved schedule, where none means every day.
fn pressed_days(schedule: Option<&Schedule>) -> Vec<Weekday> {
    match schedule.map(|s| s.days.as_slice()) {
        Some(days) if !days.is_empty() => days.to_vec(),
        _ => WEEK.iter().map(|(day, _)| *day).collect(),
    }
}

/// The days a schedule keeps: none for every day.
fn saved_days(pressed: &[Weekday]) -> Vec<Weekday> {
    if pressed.len() == WEEK.len() {
        return Vec::new();
    }
    WEEK.iter()
        .map(|(day, _)| *day)
        .filter(|day| pressed.contains(day))
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::time_field::TimeField;
    use gpui_kit::{IntoElement, Render, TestAppContext};
    use wirecatch_protocol::app::ClockFormat;

    use super::*;

    struct Clock(Entity<TimeFieldState>);

    impl Render for Clock {
        fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
            TimeField::new(&self.0)
        }
    }

    #[gpui_kit::test]
    fn a_schedule_time_is_typed_on_the_chosen_clock(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        text::set_clock(ClockFormat::TwelveHour);
        let (clock, cx) =
            cx.add_window_view(|window, cx| Clock(time_field(FIRST_START, window, cx)));
        let field = clock.read_with(cx, |clock, _| clock.0.clone());
        cx.update(|window, cx| field.update(cx, |field, cx| field.focus(window, cx)));
        cx.run_until_parked();
        cx.simulate_keystrokes("1 3");
        let typed = field.read_with(cx, |field, _| field.time());
        assert_eq!(typed.hour(), 3, "13 is no hour on a 12-hour clock");
    }

    #[test]
    fn a_limit_left_as_shown_is_saved_unchanged() {
        const ROUNDED: u64 = 1075 * 1024;
        assert_eq!(in_unit(ROUNDED, Unit::Mb), "1");
        assert_eq!(limit_from("1", Unit::Mb, ROUNDED), Some(ROUNDED));
        assert_eq!(limit_from(" 1 ", Unit::Mb, ROUNDED), Some(ROUNDED));
        assert_eq!(limit_from("1075", Unit::Kb, ROUNDED), Some(ROUNDED));
        assert_eq!(limit_from("2", Unit::Mb, ROUNDED), Some(2 * 1024 * 1024));
        assert_eq!(limit_from("", Unit::Mb, ROUNDED), None);
    }

    #[test]
    fn a_typed_speed_limit_reads_in_its_unit() {
        assert_eq!(speed_limit("2", Unit::Mb), Some(2 * 1024 * 1024));
        assert_eq!(speed_limit("1,5", Unit::Mb), Some(1_572_864));
        assert_eq!(speed_limit(".5", Unit::Mb), Some(524_288));
        assert_eq!(speed_limit("300", Unit::Kb), Some(300 * 1024));
        assert_eq!(speed_limit("0", Unit::Kb), None);
        assert_eq!(speed_limit("-1", Unit::Kb), None);
        assert_eq!(speed_limit("fast", Unit::Mb), None);
        assert_eq!(in_unit(1_572_864, Unit::Mb), "1.5");
        assert_eq!(in_unit(300 * 1024, Unit::Kb), "300");
        assert_eq!(Unit::of(1_572_864), Unit::Mb);
    }

    #[test]
    fn every_day_is_saved_as_none_and_the_rest_in_week_order() {
        let all: Vec<_> = WEEK.iter().map(|(day, _)| *day).collect();
        assert_eq!(saved_days(&all), Vec::new());
        assert_eq!(
            saved_days(&[Weekday::Sun, Weekday::Mon]),
            vec![Weekday::Mon, Weekday::Sun]
        );
    }

    #[gpui_kit::test]
    fn picking_an_icon_marks_the_form_changed_carries_it_in_settings_and_clears_problem(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::component::init);
        let library = cx.update(|cx| cx.new(|_| Library::empty()));
        let (form, cx) = cx.add_window_view(|window, cx| {
            QueueForm::new(library, Opening::New, WeakEntity::new_invalid(), window, cx)
        });
        assert_eq!(form.read_with(cx, |f, _| f.editing_queue()), None);
        assert!(!form.read_with(cx, QueueForm::has_changes));

        form.update(cx, |f, _| {
            f.problem = Some("Give the queue a name.".to_owned());
        });
        let picker = form.read_with(cx, |f, _| f.icon.clone());
        picker.update(cx, |p, cx| p.pick(Some("film".to_owned()), cx));
        cx.run_until_parked();

        assert!(form.read_with(cx, QueueForm::has_changes));
        assert_eq!(
            form.read_with(cx, |f, cx| f.typed(cx).unwrap().icon)
                .as_deref(),
            Some("film")
        );
        assert_eq!(form.read_with(cx, |f, _| f.problem.clone()), None);

        picker.update(cx, |p, cx| p.pick(None, cx));
        cx.run_until_parked();
        assert!(!form.read_with(cx, QueueForm::has_changes));
    }

    #[gpui_kit::test]
    fn the_sidebar_switch_updates_the_editor_without_dirtying_it(cx: &mut TestAppContext) {
        let id = QueueId(2);
        let library = cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.new(|_| {
                let mut library = Library::empty();
                let mut settings = QueueSettings::new("Music");
                settings.add_downloads =
                    AddDownloads::Auto(wirecatch_protocol::rules::QueueRules {
                        enabled: true,
                        ..Default::default()
                    });
                library.queues.push(Queue {
                    id,
                    is_default: false,
                    settings,
                    status: wirecatch_protocol::app::QueueStatus::default(),
                });
                library
            })
        });
        let (form, cx) = cx.add_window_view(|window, cx| {
            QueueForm::new(
                library.clone(),
                Opening::Queue(id),
                WeakEntity::new_invalid(),
                window,
                cx,
            )
        });
        library.update(cx, |library, cx| {
            if let AddDownloads::Auto(saved) = &mut library.queues[0].settings.add_downloads {
                saved.enabled = false;
            }
            library.revisions.queues += 1;
            cx.notify();
        });
        cx.run_until_parked();
        let rules = form.read_with(cx, |form, cx| {
            assert!(!form.rules.read(cx).is_on());
            assert!(!form.has_changes(cx));
            form.rules.clone()
        });
        rules.update(cx, |rules, cx| rules.set_on(true, cx));
        assert!(form.read_with(cx, QueueForm::has_changes));
    }

    #[gpui_kit::test]
    fn enter_in_name_submits_only_when_creating_a_new_queue(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let library = cx.update(|cx| {
            cx.new(|_| {
                let mut library = Library::empty();
                library.queues.push(Queue {
                    id: QueueId(2),
                    is_default: false,
                    settings: QueueSettings::new("Videos"),
                    status: wirecatch_protocol::app::QueueStatus::default(),
                });
                library
            })
        });

        let (new_form, cx) = cx.add_window_view(|window, cx| {
            QueueForm::new(
                library.clone(),
                Opening::New,
                WeakEntity::new_invalid(),
                window,
                cx,
            )
        });
        cx.update(|window, cx| QueueForm::focus_name(&new_form, window, cx));
        cx.run_until_parked();
        assert!(cx.update(|window, cx| new_form.read(cx).name_focused(window, cx)));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            new_form.read_with(cx, |f, _| f.problem.clone()).as_deref(),
            Some("Give the queue a name.")
        );

        let (edit_form, cx) = cx.add_window_view(|window, cx| {
            QueueForm::new(
                library,
                Opening::Queue(QueueId(2)),
                WeakEntity::new_invalid(),
                window,
                cx,
            )
        });
        edit_form.update_in(cx, |f, window, cx| {
            f.name.update(cx, |name, cx| name.set_value("", window, cx));
        });
        cx.update(|window, cx| QueueForm::focus_name(&edit_form, window, cx));
        cx.run_until_parked();
        assert!(cx.update(|window, cx| edit_form.read(cx).name_focused(window, cx)));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(edit_form.read_with(cx, |f, _| f.problem.clone()), None);
    }

    #[gpui_kit::test]
    fn editing_non_text_controls_clears_validation_problem(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let library = cx.update(|cx| cx.new(|_| Library::empty()));
        let (form, cx) = cx.add_window_view(|window, cx| {
            QueueForm::new(library, Opening::New, WeakEntity::new_invalid(), window, cx)
        });
        let set_problem = |cx: &mut gpui_kit::VisualTestContext| {
            form.update(cx, |f, _| {
                f.problem = Some("Give the queue a name.".to_owned());
            });
        };

        // Folder pick and clear.
        set_problem(cx);
        form.update(cx, |f, cx| {
            f.set_folder(Some("/tmp/downloads".to_owned()), cx);
        });
        assert_eq!(form.read_with(cx, |f, _| f.problem.clone()), None);
        set_problem(cx);
        form.update(cx, |f, cx| f.set_folder(None, cx));
        assert_eq!(form.read_with(cx, |f, _| f.problem.clone()), None);

        // Schedule "Stops" and time fields.
        set_problem(cx);
        form.update(cx, |f, cx| f.set_until_empty(true, cx));
        assert_eq!(form.read_with(cx, |f, _| f.problem.clone()), None);

        let start = form.read_with(cx, |f, _| f.start.clone());
        form.update(cx, |f, cx| {
            f.section = Section::Schedule;
            f.switch(Own::Schedule, true, cx);
        });
        cx.run_until_parked();
        set_problem(cx);
        cx.update(|window, cx| start.update(cx, |field, cx| field.focus(window, cx)));
        cx.run_until_parked();
        cx.simulate_keystrokes("2");
        cx.run_until_parked();
        assert_eq!(form.read_with(cx, |f, _| f.problem.clone()), None);

        // Notifications ("Tell me when").
        set_problem(cx);
        form.update(cx, |f, cx| f.set_notify(QueueNotify::WhenDone, cx));
        assert_eq!(form.read_with(cx, |f, _| f.problem.clone()), None);

        // RulesForm and ProxyForm edits.
        let (rules, proxy) = form.read_with(cx, |f, _| (f.rules.clone(), f.proxy.clone()));
        set_problem(cx);
        rules.update(cx, |_, cx| cx.emit(queue_rules::Changed));
        cx.run_until_parked();
        assert_eq!(form.read_with(cx, |f, _| f.problem.clone()), None);

        set_problem(cx);
        proxy.update(cx, |_, cx| cx.emit(queue_proxy::Changed));
        cx.run_until_parked();
        assert_eq!(form.read_with(cx, |f, _| f.problem.clone()), None);
    }
}
