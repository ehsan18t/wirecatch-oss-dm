//! The tray menu's Proxy submenu (D73.4): the app's proxy, switched with one click.

use wirecatch_core::{Manager, SettingEdit};
use wirecatch_protocol::ProxyServerId;
use wirecatch_protocol::proxy::{ProxyServer, ProxySettings, ProxyUse};

use crate::api::{self, CommandResult};
use crate::tray::Choice;

const ID_PREFIX: &str = "proxy:";

/// The submenu's entries: the computer's proxy, no proxy and each saved profile, the app's
/// own checked.
#[must_use]
pub fn items(app: &ProxySettings, profiles: &[ProxyServer]) -> Vec<Choice> {
    let fixed = [
        (ProxyUse::System, "System proxy".to_owned()),
        (ProxyUse::Direct, "No proxy".to_owned()),
    ];
    let saved = profiles
        .iter()
        .map(|p| (ProxyUse::Server(p.id), p.settings.shown_name()));
    fixed
        .into_iter()
        .chain(saved)
        .map(|(proxy, label)| Choice {
            id: id_of(proxy),
            label,
            checked: proxy == app.proxy,
        })
        .collect()
}

fn id_of(proxy: ProxyUse) -> String {
    match proxy {
        ProxyUse::System => format!("{ID_PREFIX}system"),
        ProxyUse::Direct => format!("{ID_PREFIX}direct"),
        ProxyUse::Server(id) => format!("{ID_PREFIX}{}", id.0),
    }
}

/// The proxy a menu id picks, or `None` for an id that is not one of the submenu's.
#[must_use]
pub fn proxy_of(id: &str) -> Option<ProxyUse> {
    match id.strip_prefix(ID_PREFIX)? {
        "system" => Some(ProxyUse::System),
        "direct" => Some(ProxyUse::Direct),
        n => n.parse().ok().map(|n| ProxyUse::Server(ProxyServerId(n))),
    }
}

/// Makes `proxy` the app's.
///
/// # Errors
///
/// The profile is gone, or the manager has shut down.
pub fn switch(manager: &Manager, proxy: ProxyUse) -> CommandResult<()> {
    api::edit_setting(manager, SettingEdit::Proxy(proxy))
}

#[cfg(test)]
mod tests {
    use wirecatch_protocol::proxy::{ProxyKind, ProxyServerSettings};

    use super::*;

    fn profile(id: i64, name: &str) -> ProxyServer {
        ProxyServer {
            id: ProxyServerId(id),
            settings: ProxyServerSettings {
                name: name.into(),
                kind: ProxyKind::Http,
                host: "proxy.example".into(),
                port: 8080,
                user: String::new(),
            },
            has_password: false,
            last_test: None,
        }
    }

    #[test]
    fn the_submenu_lists_every_proxy_and_checks_the_apps() {
        let app = ProxySettings {
            proxy: ProxyUse::Server(ProxyServerId(4)),
            ..ProxySettings::default()
        };
        let items = items(&app, &[profile(4, "Office"), profile(5, "")]);
        let shown: Vec<_> = items
            .iter()
            .map(|i| (i.label.as_str(), i.checked))
            .collect();
        assert_eq!(
            shown,
            [
                ("System proxy", false),
                ("No proxy", false),
                ("Office", true),
                ("proxy.example:8080", false),
            ]
        );
        assert_eq!(
            items
                .iter()
                .map(|item| proxy_of(&item.id))
                .collect::<Vec<_>>(),
            [
                Some(ProxyUse::System),
                Some(ProxyUse::Direct),
                Some(ProxyUse::Server(ProxyServerId(4))),
                Some(ProxyUse::Server(ProxyServerId(5)))
            ],
        );
        assert_eq!(proxy_of("pause_all"), None);
        assert_eq!(proxy_of("proxy:nonsense"), None);
    }
}
