//! A queue's proxy (D73.2): the global one or its own, with New proxy; and while a proxy is in
//! use, the hosts it reaches directly: the global list, or its own pick of the system's bypass
//! list, the global hosts and hosts of its own (D73.7).

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, Window, div,
};
use wirecatch_protocol::app::Setting;
use wirecatch_protocol::proxy::{ProxySettings, ProxyUse, QueueExceptions};

use super::proxy_dialog;
use crate::library::Library;
use crate::text;
use crate::ui::picker::{Choice, SearchSelect, Single, list_search};
use crate::ui::{Control, Field, FormSized as _, Role, Typed as _, choice};

/// How the hosts that skip the proxy are typed, in Settings and in a queue's proxy.
pub(super) const BYPASS_HELP: &str = "One per line. A host covers its subdomains. IP addresses and ranges (10.0.0.0/8) work too. Add <local> to reach names without a dot directly, such as a printer or router.";

/// Emitted when any proxy or exception control changes.
pub(super) struct Changed;

pub struct ProxyForm {
    library: Entity<Library>,
    proxy: Setting<ProxyUse>,
    exceptions: Setting<QueueExceptions>,
    choices: Single<Choice<Setting<ProxyUse>>>,
    hosts: Entity<TextareaState>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Changed> for ProxyForm {}

impl ProxyForm {
    pub fn new(
        library: Entity<Library>,
        proxy: Setting<ProxyUse>,
        exceptions: Setting<QueueExceptions>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let mut listed = library.read(cx).revisions;
        let mut items = proxy_choices(&library, cx);
        let search = list_search(items.len(), "Search proxies");
        let choices = SearchSelect::single(items.clone(), Some(&proxy), search, window, cx);
        let own_hosts = exceptions
            .own_ref()
            .map_or_default(|own| own.hosts.join("\n"));
        let hosts = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 6)
                .placeholder("intranet.example.com")
                .default_value(own_hosts)
        });
        let picking = choices.on_confirm(cx, |form, picked, cx| {
            form.proxy = *picked;
            Self::changed(cx);
        });
        // A background proxy test changes the revision but not the choices. Replacing
        // unchanged items would clear a search in progress.
        let listing = cx.observe_in(
            &library,
            window,
            move |form: &mut Self, library, window, cx| {
                let read = library.read(cx).revisions;
                if (listed.proxies, listed.settings) == (read.proxies, read.settings) {
                    return;
                }
                listed = read;
                let next = proxy_choices(&library, cx);
                if items != next {
                    items.clone_from(&next);
                    form.choices.replace(next, Some(&form.proxy), window, cx);
                }
            },
        );
        let typing = cx.subscribe(&hosts, |_: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                Self::changed(cx);
            }
        });
        Self {
            library,
            proxy,
            exceptions,
            choices,
            hosts,
            _subscriptions: vec![picking, listing, typing],
        }
    }

    pub fn proxy(&self) -> Setting<ProxyUse> {
        self.proxy
    }

    /// The queue's exceptions, its own hosts read from their field.
    pub fn exceptions(&self, cx: &App) -> Setting<QueueExceptions> {
        match &self.exceptions {
            Setting::Global => Setting::Global,
            Setting::Own(own) => Setting::Own(QueueExceptions {
                hosts: text::filled_lines(&self.hosts.read(cx).value()),
                ..own.clone()
            }),
        }
    }

    fn app_proxy(&self, cx: &App) -> ProxySettings {
        self.library
            .read(cx)
            .settings
            .as_ref()
            .map_or_default(|settings| settings.proxy.clone())
    }

    fn changed(cx: &mut Context<'_, Self>) {
        cx.emit(Changed);
        cx.notify();
    }

    fn new_proxy(&self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let form = cx.entity().downgrade();
        let use_it: proxy_dialog::Created = Rc::new(move |id, window, cx| {
            crate::closing::may_have_closed(form.update(cx, |form, cx| {
                form.proxy = Setting::Own(ProxyUse::Server(id));
                let picked = form.proxy;
                form.choices.state.update(cx, |state, cx| {
                    state.set_selected_value(&picked, window, cx);
                });
                Self::changed(cx);
            }));
        });
        proxy_dialog::open(&self.library, None, Some(use_it), window, cx);
    }

    fn edit_exceptions(
        &mut self,
        edit: impl FnOnce(&mut QueueExceptions),
        cx: &mut Context<'_, Self>,
    ) {
        if let Setting::Own(own) = &mut self.exceptions {
            edit(own);
            Self::changed(cx);
        }
    }
}

impl Render for ProxyForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let app = self.app_proxy(cx);
        let resulting = match self.proxy {
            Setting::Global => app.proxy,
            Setting::Own(proxy) => proxy,
        };
        let picker = h_flex()
            .gap_2()
            .child(div().flex_1().min_w_0().child(self.choices.field("Proxy")))
            .child(
                Button::new("queue-new-proxy")
                    .form_size(Control::Button)
                    .outline()
                    .icon(IconName::Plus)
                    .label("New proxy")
                    .on_click(cx.listener(|form, _, window, cx| form.new_proxy(window, cx))),
            );
        v_flex()
            .child(
                v_flex().px_4().py_3().child(
                    Field::new("Proxy", picker)
                        .note("Downloads already running keep the connection they started with."),
                ),
            )
            .when(resulting != ProxyUse::Direct, |form| {
                form.child(self.exceptions_row(&app, cx))
            })
    }
}

impl ProxyForm {
    fn exceptions_row(&self, app: &ProxySettings, cx: &mut Context<'_, Self>) -> AnyElement {
        let own = self.exceptions.own_ref().cloned();
        let from_app = QueueExceptions {
            system: app.exceptions.system,
            app_hosts: app.exceptions.use_hosts,
            use_hosts: false,
            hosts: Vec::new(),
        };
        let source = choice::one_of(
            "queue-exceptions",
            &["Same as global", "Custom"],
            usize::from(own.is_some()),
            cx.listener(move |form, picked: &usize, _, cx| {
                form.exceptions = if *picked == 1 {
                    Setting::Own(from_app.clone())
                } else {
                    Setting::Global
                };
                Self::changed(cx);
            }),
            cx,
        );
        let global_hosts = match app.exceptions.hosts.len() {
            0 => "Global hosts (empty)".to_owned(),
            n => format!("Global hosts ({n})"),
        };
        let border = cx.theme().border;
        v_flex()
            .px_4()
            .py_3()
            .gap_3()
            .border_t_1()
            .border_color(border)
            .child(
                h_flex()
                    .gap_4()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_role(Role::Strong, cx).child("Hosts that skip the proxy"))
                            .child(div().text_role(Role::Meta, cx).child(
                                "Hosts this queue connects to directly. Same as global uses the list in Settings, Network.",
                            )),
                    )
                    .child(source),
            )
            .when_some(own, |row, own| row.child(self.own_list(&own, global_hosts, cx)))
            .into_any_element()
    }
}

impl ProxyForm {
    /// The lists a queue of its own picks from, and its own hosts.
    fn own_list(
        &self,
        own: &QueueExceptions,
        global_hosts: String,
        cx: &mut Context<'_, Self>,
    ) -> gpui_kit::Div {
        v_flex()
            .gap_3()
            .child(
                Checkbox::new("queue-system-exceptions")
                    .label("System proxy exceptions")
                    .checked(own.system)
                    .on_click(cx.listener(|form, on: &bool, _, cx| {
                        let on = *on;
                        form.edit_exceptions(|own| own.system = on, cx);
                    })),
            )
            .child(
                Checkbox::new("queue-app-hosts")
                    .label(global_hosts)
                    .checked(own.app_hosts)
                    .on_click(cx.listener(|form, on: &bool, _, cx| {
                        let on = *on;
                        form.edit_exceptions(|own| own.app_hosts = on, cx);
                    })),
            )
            .child(
                Checkbox::new("queue-own-hosts")
                    .label("This queue's hosts")
                    .checked(own.use_hosts)
                    .on_click(cx.listener(|form, on: &bool, _, cx| {
                        let on = *on;
                        form.edit_exceptions(|own| own.use_hosts = on, cx);
                    })),
            )
            .when(own.use_hosts, |list| {
                list.child(
                    v_flex()
                        .pl_6()
                        .gap_1p5()
                        .child(Textarea::new(&self.hosts))
                        .child(div().text_role(Role::Meta, cx).child(BYPASS_HELP)),
                )
            })
    }
}

/// Every proxy a queue may use, the global one first, named after what it is now.
fn proxy_choices(library: &Entity<Library>, cx: &App) -> Vec<Choice<Setting<ProxyUse>>> {
    let read = library.read(cx);
    let global = read
        .settings
        .as_ref()
        .map_or(ProxyUse::System, |s| s.proxy.proxy);
    let choices = proxy_dialog::choices(read.proxies.iter());
    let name = choices
        .iter()
        .find(|choice| choice.value == global)
        .map_or("A deleted proxy", |choice| choice.title.as_ref());
    let mut items = vec![Choice {
        title: format!("Global proxy ({name})").into(),
        value: Setting::Global,
    }];
    items.extend(choices.into_iter().map(|choice| Choice {
        title: choice.title,
        value: Setting::Own(choice.value),
    }));
    items
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use wirecatch_protocol::ProxyServerId;
    use wirecatch_protocol::proxy::{ProxyServer, ProxyServerSettings};

    use super::*;

    #[gpui_kit::test]
    fn a_proxy_search_survives_a_background_update_and_commits_only_on_enter(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::component::init);
        let library = cx.update(|cx| {
            cx.new(|_| {
                let mut library = Library::empty();
                library.proxies = (1..=20)
                    .map(|id| ProxyServer {
                        id: ProxyServerId(id),
                        settings: ProxyServerSettings {
                            name: format!("Office {id}"),
                            ..Default::default()
                        },
                        has_password: false,
                        last_test: None,
                    })
                    .collect();
                library
            })
        });
        let (form, cx) = cx.add_window_view(|window, cx| {
            ProxyForm::new(
                library.clone(),
                Setting::Global,
                Setting::Global,
                window,
                cx,
            )
        });
        let field = form.read_with(cx, |form, _| form.choices.state.clone());
        cx.update(|window, cx| field.update(cx, |state, cx| state.focus(window, cx)));
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.simulate_input("13");
        cx.simulate_keystrokes("escape");
        assert_eq!(form.read_with(cx, |form, _| form.proxy()), Setting::Global);

        cx.simulate_keystrokes("enter");
        cx.simulate_input("17");
        library.update(cx, |library, cx| {
            library.revisions.proxies += 1;
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert_eq!(
            form.read_with(cx, |form, _| form.proxy()),
            Setting::Own(ProxyUse::Server(ProxyServerId(17)))
        );
    }
}
