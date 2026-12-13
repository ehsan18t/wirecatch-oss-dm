//! Adding downloads by hand: links pasted or typed, one per line, then the file name for a single
//! link, where they are saved, in which queue (Automatic, where the rules send each, unless one is
//! picked), and whether they start now. A link to a video page is read for its qualities (D51).

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogId;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::select::{Select, SelectItem, SelectState};
use gpui_kit::component::{Disableable as _, IndexPath, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, WeakEntity, Window, px,
};
use wirecatch_protocol::QueueId;
use wirecatch_protocol::app::{AddRequest, Queue, Setting};
use wirecatch_protocol::rules::{LinkTrial, RuleMatch};
use wirecatch_shell::api;
use wirecatch_sites::video_sites::video_site_for;

use crate::backend::Backend;
use crate::library::Library;
use crate::ui::{Callout, Field, FolderRow, Sentence};
use crate::{files, links, text};

/// Said when the box holds no link to send.
/// Where links go with no folder picked and no queue folder.
const FOLDER_BY_TYPE: &str = "By file type (from Settings)";

const NO_LINK: &str =
    "Paste at least one link that starts with https://, http://, ftp://, ftps:// or ftpes://.";

/// Said under Automatic when the links go to queues with different folders.
const FOLDER_BY_QUEUE: &str = "Set by each queue";

/// One entry of the queue list: Automatic, or a queue.
#[derive(Clone)]
struct QueueChoice {
    title: SharedString,
    queue: Option<QueueId>,
}

impl SelectItem for QueueChoice {
    type Value = Option<QueueId>;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.queue
    }
}

/// The form inside the dialog.
pub struct AddForm {
    library: Entity<Library>,
    links: Entity<TextareaState>,
    file_name: Entity<InputState>,
    queue: Entity<SelectState<Vec<QueueChoice>>>,
    folder: Option<String>,
    /// Why the links cannot be sent as they are.
    invalid: Option<String>,
    /// What went wrong sending them: a title and the reason.
    problem: Option<(String, String)>,
    busy: bool,
    /// An exit transition can keep a dismissed form alive.
    owner: Option<DialogId>,
    /// Where Automatic sends the links, once the rules were tried on them.
    routes: Vec<Route>,
    read_links: links::Kept,
    /// Bumped on each change of the links, so an older trial's answer is dropped.
    tried: u64,
    _subscriptions: Vec<Subscription>,
}

/// The draft as it was when the user pressed Download. The dialog remains editable.
struct Submission {
    text: SharedString,
    urls: Vec<String>,
    name: SharedString,
}

/// Where the rules send one link: its queue's name and the rule that sends it there.
struct Route {
    queue: String,
    rule: Option<String>,
    /// The queue's own folder; `None` when it sorts by file type.
    folder: Option<String>,
}

/// Links tried against the rules at most, for the hint under Automatic.
const MAX_TRIED: usize = 20;

/// Opens the Add dialog in `window`, with `urls` already in it and `queue` picked; the form, while
/// the dialog is open.
pub fn open(
    library: Entity<Library>,
    urls: &[String],
    queue: Option<QueueId>,
    window: &mut Window,
    cx: &mut App,
) -> WeakEntity<AddForm> {
    let form = cx.new(|cx| AddForm::new(library, urls, queue, window, cx));
    let opened = form.clone();
    let links = form.read(cx).links.clone();
    let empty = urls.is_empty();
    let counted = form.clone();
    let title = move |cx: &App| -> SharedString {
        match counted.read(cx).link_count(cx) {
            count if count > 1 => format!("{count} new downloads").into(),
            _ => "New download".into(),
        }
    };
    let owner = crate::ui::dialog::open(window, cx, title, move |dialog, _, cx| {
        let count = form.read(cx).link_count(cx);
        let send = form.clone();
        let paused = form.clone();
        let busy = form.read(cx).busy;
        let confirmed = form.clone();
        let dismissed = form.clone();
        dialog
            .w(px(560.))
            .child(form.clone())
            .on_close(move |_, _, cx| {
                dismissed.update(cx, |form, _| form.owner = None);
            })
            .on_ok(move |_, window, cx| {
                confirmed.update(cx, |form, cx| form.submit(true, window, cx));
                false
            })
            .footer(
                h_flex()
                    .w_full()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("add-paused")
                            .label(text::DOWNLOAD_LATER)
                            .disabled(busy)
                            .on_click(move |_, window, cx| {
                                paused.update(cx, |form, cx| form.submit(false, window, cx));
                            }),
                    )
                    .child(
                        Button::new("add-now")
                            .primary()
                            .label(if count > 1 {
                                format!("Download {count}")
                            } else {
                                "Download".to_owned()
                            })
                            .loading(busy)
                            .on_click(move |_, window, cx| {
                                send.update(cx, |form, cx| form.submit(true, window, cx));
                            }),
                    ),
            )
    });
    opened.update(cx, |form, _| form.owner = Some(owner));
    // With links in it, the dialog keeps the keyboard so Enter downloads them.
    if empty {
        crate::ui::dialog::focus_after_opening(&links, window, cx);
    }
    opened.downgrade()
}

impl AddForm {
    fn new(
        library: Entity<Library>,
        urls: &[String],
        queue: Option<QueueId>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let links = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .placeholder("https://example.com/file.zip")
        });
        links.update(cx, |state, cx| state.set_value(urls.join("\n"), window, cx));
        let file_name = cx.new(|cx| InputState::new(window, cx));
        let mut choices = vec![QueueChoice {
            title: "Automatic".into(),
            queue: None,
        }];
        choices.extend(library.read(cx).queues.iter().map(|q| QueueChoice {
            title: q.settings.name.clone().into(),
            queue: Some(q.id),
        }));
        let picked = choices
            .iter()
            .position(|choice| choice.queue == queue)
            .unwrap_or(0);
        let queue = cx.new(|cx| {
            SelectState::new(choices, Some(IndexPath::default().row(picked)), window, cx)
        });
        let edited = cx.subscribe_in(
            &links,
            window,
            |form: &mut Self, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    form.invalid = None;
                    form.route(cx);
                    cx.notify();
                }
                InputEvent::PressEnter {
                    secondary: true, ..
                } => form.submit(true, window, cx),
                _ => {}
            },
        );
        let redraw = cx.observe(&queue, |_, _, cx| cx.notify());
        let mut form = Self {
            library,
            links,
            file_name,
            queue,
            folder: None,
            invalid: None,
            problem: None,
            busy: false,
            owner: None,
            routes: Vec::new(),
            read_links: links::Kept::default(),
            tried: 0,
            _subscriptions: vec![edited, redraw],
        };
        form.route(cx);
        form
    }

    pub fn is_open(&self) -> bool {
        self.owner.is_some()
    }

    /// Adds what brings links not in the box yet: from a second launch while it is open.
    pub fn add_links(&mut self, urls: &[String], window: &mut Window, cx: &mut Context<'_, Self>) {
        let all = links::joined(&self.links.read(cx).value(), urls);
        self.links
            .update(cx, |state, cx| state.set_value(all, window, cx));
        self.route(cx);
        cx.notify();
    }

    /// Tries the links against the queues' rules, for the hint under Automatic.
    fn route(&mut self, cx: &mut Context<'_, Self>) {
        self.tried += 1;
        let tried = self.tried;
        let urls: Vec<String> = self.urls(cx).into_iter().take(MAX_TRIED).collect();
        let matched = Backend::run(cx, move |manager| async move {
            urls.iter()
                .map(|url| {
                    api::try_link(
                        &manager,
                        &LinkTrial {
                            url: url.clone(),
                            draft: None,
                        },
                    )
                    .ok()
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |form, cx| {
            let Ok(Ok(matched)) = matched.await else {
                return;
            };
            crate::closing::may_have_closed(form.update(cx, |form, cx| {
                if form.tried != tried {
                    return;
                }
                form.routes = matched
                    .into_iter()
                    .map(|found| form.route_of(found.and_then(|m| m.matched), cx))
                    .collect();
                cx.notify();
            }));
        })
        .detach();
    }

    /// The queue a rule match names, or the default queue when none matched.
    fn route_of(&self, matched: Option<RuleMatch>, cx: &App) -> Route {
        let library = self.library.read(cx);
        let (id, rule) = matched.map_or((None, None), |found| {
            (found.queue, Some(text::rule_phrase(&found.rule)))
        });
        let queue = id
            .and_then(|id| library.queue(id))
            .or_else(|| library.queues.first());
        Route {
            queue: queue.map_or_else(String::new, |queue| queue.settings.name.clone()),
            rule,
            folder: queue.and_then(own_folder),
        }
    }

    /// Under Automatic: where the links go.
    fn automatic_hint(&self, cx: &App) -> Sentence {
        let tried = self.routes.as_slice();
        let all_tried = self.found(cx).urls.len() <= MAX_TRIED;
        match if all_tried { tried } else { &[] } {
            [] => Sentence::new()
                .text("Each link goes to the queue whose rules it matches, or the default queue."),
            [only] => {
                let goes = Sentence::new().text("Goes to ").queue(&only.queue);
                match &only.rule {
                    Some(rule) => goes.text(&format!(": {rule}.")),
                    None => goes.text(", the default queue."),
                }
            }
            routes => {
                let mut queues: Vec<&str> = Vec::new();
                for route in routes {
                    if !queues.contains(&route.queue.as_str()) {
                        queues.push(&route.queue);
                    }
                }
                match queues.as_slice() {
                    [one] => Sentence::new().text("All go to ").queue(one).text("."),
                    many => Sentence::new()
                        .text(&format!("They go to {} queues: ", many.len()))
                        .queues(many.iter().copied())
                        .text("."),
                }
            }
        }
    }

    fn urls(&self, cx: &App) -> Vec<String> {
        self.found(cx).urls.clone()
    }

    fn found(&self, cx: &App) -> Rc<links::Found> {
        self.read_links.of(&self.links.read(cx).value())
    }

    fn link_count(&self, cx: &App) -> usize {
        self.found(cx).urls.len()
    }

    fn picked_queue(&self, cx: &App) -> Option<QueueId> {
        self.queue.read(cx).selected_value().copied().flatten()
    }

    fn choose_folder(cx: &mut Context<'_, Self>) {
        let picked = files::choose_folder(cx);
        cx.spawn(async move |form, cx| {
            let Some(folder) = picked.await else {
                return;
            };
            crate::closing::may_have_closed(form.update(cx, |form, cx| {
                form.folder = Some(folder);
                cx.notify();
            }));
        })
        .detach();
    }

    fn submission(&self, cx: &App) -> Submission {
        Submission {
            text: self.links.read(cx).value(),
            urls: self.urls(cx),
            name: self.file_name.read(cx).value(),
        }
    }

    /// Sends every link, started now or paused. Links that fail stay in the box with why.
    fn submit(&mut self, start: bool, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.busy || !self.is_open() {
            return;
        }
        let batch = self.submission(cx);
        let urls = &batch.urls;
        if urls.is_empty() {
            self.invalid = Some(NO_LINK.to_owned());
            cx.notify();
            return;
        }
        let name = batch.name.trim().to_owned();
        let file_name = (urls.len() == 1 && !name.is_empty()).then_some(name);
        let queue = self.picked_queue(cx);
        let folder = self.folder.clone();
        let video_sites = self
            .library
            .read(cx)
            .settings
            .as_ref()
            .map_or_default(|settings| settings.extension.video_sites.clone());
        let requests: Vec<AddRequest> = urls
            .iter()
            .map(|url| AddRequest {
                url: url.as_str().into(),
                queue,
                folder: folder.clone(),
                file_name: file_name.clone(),
                start,
            })
            .collect();
        self.busy = true;
        self.problem = None;
        cx.notify();
        let sent = Backend::run(cx, move |manager| async move {
            let mut failed = Vec::new();
            let mut added = 0_usize;
            for request in requests {
                let url = request.url.as_str().to_owned();
                let done = if video_site_for(&url, &video_sites).is_some() {
                    api::add_video_page(&manager, request).map(|_| ())
                } else {
                    api::add_download(&manager, request)
                        .await
                        .map(|_| added += 1)
                };
                if let Err(error) = done {
                    failed.push((url, error.message));
                }
            }
            (added, failed)
        });
        cx.spawn_in(window, async move |form, cx| {
            let (added, failed) = match sent.await {
                Ok(Ok(result)) => result,
                Ok(Err(unopened)) => (
                    0,
                    batch
                        .urls
                        .iter()
                        .map(|url| (url.clone(), unopened.reason.message.clone()))
                        .collect(),
                ),
                Err(_) => return,
            };
            crate::closing::may_have_closed(form.update_in(cx, |form, window, cx| {
                form.sent(&batch, added, &failed, window, cx);
            }));
        })
        .detach();
    }

    /// Keep failures and any later edits or second launches for an explicit next submission.
    fn sent(
        &mut self,
        batch: &Submission,
        added: usize,
        failed: &[(String, String)],
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let form = self;
        form.busy = false;
        let Some(owner) = form.owner else {
            return;
        };
        if added > 0 {
            window.push_notification(
                if added == 1 {
                    "Download added.".to_owned()
                } else {
                    format!("{added} downloads added.")
                },
                cx,
            );
        }
        let current = form.links.read(cx).value();
        let mut left: Vec<_> = failed.iter().map(|(url, _)| url.as_str()).collect();
        let edits;
        if current != batch.text {
            // A second launch appends to the original paste. Leave its prose behind too.
            let draft = current
                .strip_prefix(batch.text.as_ref())
                .and_then(|tail| tail.strip_prefix('\n'))
                .unwrap_or(&current);
            edits = links::unsent(draft, &batch.urls);
            if !edits.is_empty() {
                left.push(&edits);
            }
        }
        if left.is_empty() {
            form.owner = None;
            window.close_dialog_by_id(owner, cx);
            return;
        }
        let sent = batch.urls.len();
        let retry = sent == 1 && failed.len() == 1 && left.len() == 1;
        if !retry && !batch.name.is_empty() && form.file_name.read(cx).value() == batch.name {
            form.file_name
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        form.links
            .update(cx, |state, cx| state.set_value(left.join("\n"), window, cx));
        form.route(cx);
        cx.notify();
        let Some((_, first)) = failed.first() else {
            return;
        };
        form.problem = Some(if sent == 1 {
            ("Could not add the link".to_owned(), first.clone())
        } else {
            (
                format!("Could not add {} of {sent} links", failed.len()),
                format!(
                    "{first} {} here to try again.",
                    if failed.len() == 1 {
                        "The link stays"
                    } else {
                        "The links stay"
                    }
                ),
            )
        });
    }
}

impl Render for AddForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let folder_row = self.folder_row(cx);
        let found = self.found(cx);
        let urls = &found.urls;
        let hint = links_hint(&found);
        let queue_hint = if self.picked_queue(cx).is_none() {
            self.automatic_hint(cx)
        } else {
            Sentence::new().text("For this add only.")
        };
        v_flex()
            .gap_4()
            .text_sm()
            .pb_1()
            .when_some(self.problem.clone(), |form, (title, message)| {
                form.child(Callout::danger(message).title(title))
            })
            .child(
                Field::new("Links", Textarea::new(&self.links).aria_label("Links"))
                    .note(self.invalid.clone().unwrap_or(hint))
                    .wrong(self.invalid.is_some()),
            )
            .when(urls.len() <= 1, |form| {
                form.child(
                    Field::new("File name", Input::new(&self.file_name))
                        .note("Leave empty for the name the server gives."),
                )
            })
            .child(Field::new("Save to", folder_row))
            .child(Field::new("Queue", Select::new(&self.queue)).note(queue_hint))
    }
}

impl AddForm {
    /// Where the links are saved: the folder picked, or the one the app picks, the queue's own
    /// folder or the folder by file type (D94).
    fn folder_row(&self, cx: &mut Context<'_, Self>) -> FolderRow {
        let library = self.library.read(cx);
        let fallback = match self.picked_queue(cx).and_then(|id| library.queue(id)) {
            Some(queue) => own_folder(queue).unwrap_or_else(|| FOLDER_BY_TYPE.to_owned()),
            None if self.found(cx).urls.len() > MAX_TRIED => FOLDER_BY_QUEUE.to_owned(),
            None => folder_of_routes(&self.routes, library.queues.first().and_then(own_folder)),
        };
        FolderRow::new(
            self.folder.clone(),
            fallback,
            cx.listener(|_, _, _, cx| Self::choose_folder(cx)),
            cx.listener(|form, _, _, cx| {
                form.folder = None;
                cx.notify();
            }),
        )
    }
}

/// What the links box says of its text. Words after a link come first: the link may have been
/// meant to hold them, and a shorter address would be downloaded.
fn links_hint(found: &links::Found) -> String {
    match (found.lines_with_text_after, found.lines_without_links) {
        (1, _) => "A link ends at a space. One line has text after its link, which is left out."
            .to_owned(),
        (n @ 2.., _) => {
            format!(
                "A link ends at a space. {n} lines have text after their link, which is left out."
            )
        }
        (0, 0) => "One link per line, or paste several at once.".to_owned(),
        (0, 1) => "One line has no link in it and is left out.".to_owned(),
        (0, n) => format!("{n} lines have no link in them and are left out."),
    }
}

/// The folder `queue` keeps for itself, as shown.
fn own_folder(queue: &Queue) -> Option<String> {
    match &queue.settings.folder {
        Setting::Own(folder) => Some(text::folder(&folder.0)),
        Setting::Global => None,
    }
}

/// Where the links under Automatic are saved; before any link is known, in the default queue's
/// folder, `default`.
fn folder_of_routes(routes: &[Route], default: Option<String>) -> String {
    let Some((first, rest)) = routes.split_first() else {
        return default.unwrap_or_else(|| FOLDER_BY_TYPE.to_owned());
    };
    if rest.iter().any(|route| route.folder != first.folder) {
        return FOLDER_BY_QUEUE.to_owned();
    }
    first
        .folder
        .clone()
        .unwrap_or_else(|| FOLDER_BY_TYPE.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(folder: Option<&str>) -> Route {
        Route {
            queue: String::new(),
            rule: None,
            folder: folder.map(str::to_owned),
        }
    }

    #[test]
    fn automatic_says_the_folder_of_the_queue_the_links_go_to() {
        let own = Some("D:\\Videos");
        assert_eq!(folder_of_routes(&[route(own)], None), "D:\\Videos");
        assert_eq!(folder_of_routes(&[route(None)], None), FOLDER_BY_TYPE);
        assert_eq!(
            folder_of_routes(&[route(own), route(own)], None),
            "D:\\Videos"
        );
        assert_eq!(
            folder_of_routes(&[route(own), route(None)], None),
            FOLDER_BY_QUEUE
        );
    }

    #[test]
    fn before_any_link_automatic_says_the_default_queues_folder() {
        assert_eq!(folder_of_routes(&[], Some("D:\\All".to_owned())), "D:\\All");
        assert_eq!(folder_of_routes(&[], None), FOLDER_BY_TYPE);
    }

    #[test]
    fn the_box_warns_of_text_after_a_link_first() {
        let hint = |text| links_hint(&links::Kept::default().of(text));
        assert!(hint("https://example.com/a b.zip\nnotes").contains("One line has text after"));
        assert!(hint("https://example.com/a b\nhttps://example.com/c d").contains("2 lines"));
        assert!(hint("notes").contains("no link"));
    }

    #[test]
    fn the_no_link_message_names_every_scheme() {
        use wirecatch_engine::url::{FTP_SCHEMES, WEB_SCHEMES};
        for scheme in WEB_SCHEMES.iter().chain(&FTP_SCHEMES) {
            assert!(NO_LINK.contains(&format!("{scheme}://")), "{scheme}");
        }
    }

    fn open_add(
        first: String,
        cx: &mut gpui_kit::TestAppContext,
    ) -> (Entity<AddForm>, &mut gpui_kit::VisualTestContext) {
        struct Host;
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
                gpui_kit::Empty
            }
        }

        cx.update(|cx| {
            gpui_kit::component::init(cx);
            // No worker runs. Each test delivers the answer itself.
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            cx.set_global(Backend::unopened_on(runtime));
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let host = cx.new(|_| Host);
            gpui_kit::component::Root::new(host, window, cx)
        });
        let form = cx.update(|window, cx| {
            let library = cx.new(|_| Library::empty());
            open(library, &[first], None, window, cx)
        });
        cx.run_until_parked();
        (form.upgrade().unwrap(), cx)
    }

    #[gpui_kit::test]
    fn a_successful_add_closes_only_its_own_dialog(cx: &mut gpui_kit::TestAppContext) {
        let (form, cx) = open_add("https://example.test/one.zip".to_owned(), cx);
        let batch = form.update(cx, |form, cx| {
            form.busy = true;
            form.submission(cx)
        });
        let upper = cx.update(|window, cx| {
            crate::ui::dialog::open_headless(window, cx, |dialog, _, _| {
                dialog.child("Second dialog")
            })
        });
        cx.run_until_parked();

        form.update_in(cx, |form, window, cx| form.sent(&batch, 1, &[], window, cx));
        cx.run_until_parked();
        assert!(!form.read_with(cx, |form, _| form.is_open()));
        assert!(cx.update(Window::has_active_dialog));
        cx.update(|window, cx| window.close_dialog_by_id(upper, cx));
        assert!(!cx.update(Window::has_active_dialog));
    }

    #[gpui_kit::test]
    fn a_second_launch_keeps_its_links_in_the_open_dialog(cx: &mut gpui_kit::TestAppContext) {
        let first = "https://example.test/one.zip".to_owned();
        let second = "https://example.test/two.zip".to_owned();
        let (form, cx) = open_add(first.clone(), cx);
        form.update_in(cx, |form, window, cx| {
            form.file_name
                .update(cx, |name, cx| name.set_value("custom.zip", window, cx));
            let batch = form.submission(cx);
            form.submit(false, window, cx);
            form.add_links(&[first, second.clone()], window, cx);
            form.sent(&batch, 1, &[], window, cx);
        });
        cx.run_until_parked();
        assert!(cx.update(Window::has_active_dialog));
        form.read_with(cx, |form, cx| {
            assert_eq!(form.urls(cx), [second]);
            assert!(form.file_name.read(cx).value().is_empty());
            assert!(!form.busy);
        });
    }
}
