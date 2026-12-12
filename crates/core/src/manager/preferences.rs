//! Reading and changing settings, from the UI or from the extension, and settings
//! export and import.

use std::path::Path;

use wirecatch_files::FileError;
use wirecatch_protocol::ProxyServerId;
use wirecatch_protocol::app::{
    AddonId, AppSettings, AppSettingsPatch, Category, CategoryRule, ImportPreview, PortablePath,
    SettingsFile, UiEvent,
};

use wirecatch_protocol::proxy::ProxyUse;
use wirecatch_settings::proxy::SavedProxyServer;
use wirecatch_settings::settings_file::{Current, Imported, Localized, NewIds};

use super::Manager;
use super::queues::apply_to_slot;
use super::state::{Counters, QueueSlot, State};
use crate::error::{CoreError, Result};

/// Whether the password saved for proxy `id` still belongs to it after an import: a profile
/// has no proxy passwords (A6), so a saved one stays only with its proxy.
fn password_stays(id: ProxyServerId, was: &[SavedProxyServer], now: &[SavedProxyServer]) -> bool {
    let was = was.iter().find(|p| p.id == id);
    let now = now.iter().find(|p| p.id == id);
    matches!((was, now), (Some(was), Some(now))
        if wirecatch_settings::proxy::same_proxy(&was.settings, &now.settings))
}

/// A change to one field of a file type or the global proxy settings.
pub enum SettingEdit {
    FileExtensions(Category, Vec<String>),
    FileFolder(Category, PortablePath),
    Proxy(ProxyUse),
    SystemExceptions(bool),
    UseGlobalHosts(bool),
    GlobalHosts(Vec<String>),
    FtpBypass(bool),
}

impl SettingEdit {
    fn apply(self, settings: &mut AppSettings) {
        match self {
            Self::FileExtensions(category, extensions) => {
                type_rule(&mut settings.categories, category).extensions = extensions;
            }
            Self::FileFolder(category, folder) => {
                type_rule(&mut settings.categories, category).folder = folder;
            }
            Self::Proxy(pick) => settings.proxy.proxy = pick,
            Self::SystemExceptions(on) => settings.proxy.exceptions.system = on,
            Self::UseGlobalHosts(on) => settings.proxy.exceptions.use_hosts = on,
            Self::GlobalHosts(hosts) => settings.proxy.exceptions.hosts = hosts,
            Self::FtpBypass(on) => settings.proxy.ftp_bypass_proxy = on,
        }
    }
}

/// A file type with no rule yet starts in the download folder.
fn type_rule(rules: &mut Vec<CategoryRule>, category: Category) -> &mut CategoryRule {
    if let Some(at) = rules.iter().position(|rule| rule.category == category) {
        return &mut rules[at];
    }
    rules.push_mut(CategoryRule {
        category,
        extensions: Vec::new(),
        folder: PortablePath(String::new()),
    })
}

/// The settings file and the changes shown to the person before they confirm an import.
pub struct PreparedImport {
    profile: SettingsFile,
    preview: ImportPreview,
}

impl PreparedImport {
    /// The changes to display before asking for confirmation.
    #[must_use]
    pub fn preview(&self) -> &ImportPreview {
        &self.preview
    }
}

impl Manager {
    /// The current settings.
    #[must_use]
    pub fn get_settings(&self) -> AppSettings {
        self.lock().settings.clone()
    }

    /// The default download folder on this machine.
    ///
    /// # Errors
    ///
    /// [`CoreError::Path`] when the setting names no folder here.
    pub fn default_folder(&self) -> Result<std::path::PathBuf> {
        let folder = self.lock().settings.default_folder.clone();
        Ok(self.inner.folders.resolve(&folder)?)
    }

    /// The folder `path` names on this machine.
    ///
    /// # Errors
    ///
    /// [`CoreError::Path`] when it names no folder here.
    pub fn folder_here(
        &self,
        path: &wirecatch_protocol::app::PortablePath,
    ) -> Result<std::path::PathBuf> {
        Ok(self.inner.folders.resolve(path)?)
    }

    /// The folder files of `category` go to when their queue has no folder of its own.
    ///
    /// # Errors
    ///
    /// [`CoreError::Path`] when the setting names no folder here.
    pub fn type_folder(&self, category: Category) -> Result<std::path::PathBuf> {
        let state = self.lock();
        Ok(wirecatch_settings::type_folder(
            &state.settings,
            category,
            &self.inner.folders,
        )?)
    }

    /// Applies `patch` to the current settings, checks the result and keeps it. A patch holds only the settings that change, so settings nobody changed keep their current values whoever set them: two windows changing different settings never undo each other.
    ///
    /// Lists are cleaned up (lower case, no duplicates), and the stored result arrives as `SettingsChanged`. New limits apply to running downloads at once, and a new proxy to downloads that start later (D73.3).
    ///
    /// # Errors
    ///
    /// [`CoreError::Invalid`] for a value out of range or a queue or proxy server that does not exist,
    /// [`CoreError::Path`] for a folder that does not resolve, and
    /// [`CoreError::Closed`] once the manager has shut down. Nothing changes on an
    /// error.
    pub fn change_settings(&self, patch: AppSettingsPatch) -> Result<()> {
        // Before the lock: a list of sites may be long to check.
        if let Some(extension) = &patch.extension {
            wirecatch_settings::check_site_patch(extension)?;
        }
        self.change_settings_by(|_| Ok(patch))
    }

    /// Edits one field without undoing another change that has not reached the window yet.
    ///
    /// # Errors
    ///
    /// The errors of [`change_settings`](Self::change_settings).
    pub fn edit_setting(&self, edit: SettingEdit) -> Result<()> {
        let mut state = self.lock_open()?;
        let mut new = state.settings.clone();
        edit.apply(&mut new);
        self.check_and_apply(&mut state, new)
    }

    /// [`change_settings`](Self::change_settings) with the patch `patch_of` derives from the
    /// current settings, under the same lock: a change derived from them (an edit of a list) never
    /// overwrites one made meanwhile. `patch_of` checks any sites it adds itself.
    pub(super) fn change_settings_by(
        &self,
        patch_of: impl FnOnce(&AppSettings) -> Result<AppSettingsPatch>,
    ) -> Result<()> {
        let mut state = self.lock_open()?;
        let patch = patch_of(&state.settings)?;
        let mut new = state.settings.clone();
        new.apply(patch);
        self.check_and_apply(&mut state, new)
    }

    fn check_and_apply(&self, state: &mut State, new: AppSettings) -> Result<()> {
        wirecatch_settings::proxy::check_use(new.proxy.proxy, &state.proxy_servers)?;
        let new = wirecatch_settings::validate(
            new,
            &state.queue_list(),
            &self.inner.folders,
            &state.suffixes,
        )?;
        self.apply_settings(state, new);
        Ok(())
    }

    /// Writes every setting and queue to `path` as a settings profile (D6). Folders
    /// are written relative to the user's standard folders, so the file works on
    /// another machine.
    ///
    /// # Errors
    ///
    /// [`CoreError::Invalid`] when a folder cannot be saved portably, or
    /// [`CoreError::File`] when `path` cannot be written.
    pub async fn export_settings(&self, path: &Path) -> Result<()> {
        let profile = {
            let state = self.lock();
            let mut profile = wirecatch_settings::settings_file::export(
                &state.settings,
                &state.queue_list(),
                &state.proxy_servers,
                &self.inner.folders,
                self.inner.clock.unix_millis(),
            )?;
            if state.addon.tools.is_some() {
                profile.addons.push(AddonId::Media);
            }
            profile
        };
        let json =
            serde_json::to_vec_pretty(&profile).map_err(|e| CoreError::Internal(e.to_string()))?;
        let path = path.to_path_buf();
        self.blocking(move || {
            wirecatch_files::whole_file::replace_chosen(&path, &json)
                .map_err(|source| CoreError::File(FileError::new(&path, source)))
        })
        .await
    }

    /// Applies a settings profile from `path`. Queues are matched by name, folders
    /// are resolved on this machine, and downloads are left alone. Add-ons the profile
    /// lists are not installed: nothing is downloaded without the person asking.
    /// [`preview_import`](Self::preview_import) tells what this would change.
    ///
    /// # Errors
    ///
    /// [`CoreError::File`] when `path` cannot be read, [`CoreError::Profile`] when it is not a
    /// settings profile or was made by a version whose format this one does not read,
    /// [`CoreError::Invalid`] when its settings or queues are out of
    /// range, and [`CoreError::Closed`] once the manager has shut down. Nothing changes
    /// on an error.
    pub async fn import_settings(&self, path: &Path) -> Result<()> {
        self.import_file(path, None).await
    }

    /// Applies the file once the person has approved the changes in [`PreparedImport::preview`].
    ///
    /// # Errors
    ///
    /// The errors of [`Self::import_settings`], or [`CoreError::Invalid`] if the file or
    /// the changes it would make no longer match the preview.
    pub async fn confirm_import(&self, path: &Path, expected: &PreparedImport) -> Result<()> {
        self.import_file(path, Some(expected)).await
    }

    async fn import_file(&self, path: &Path, expected: Option<&PreparedImport>) -> Result<()> {
        const CHANGED: &str = "The file or your settings changed since the preview. Nothing was imported. Select Cancel and choose the file again.";

        let localized = self.read_settings_file(path).await?;
        // A second export can change a queue without changing any of the names in the preview.
        if expected.is_some_and(|plan| plan.profile != localized.profile) {
            return Err(CoreError::Invalid(CHANGED.into()));
        }

        let retest: Vec<_> = {
            let mut state = self.lock_open()?;
            let (mut imported, ids) = self.merge_import(&state, localized)?;
            // For example, a queue added here since the preview could now be overwritten.
            if expected.is_some_and(|plan| {
                plan.preview != import_preview(&state, &imported, &plan.profile)
            }) {
                return Err(CoreError::Invalid(CHANGED.into()));
            }
            state.ids = ids;
            self.inner.store.save_last_ids(state.ids.last());
            for queue in imported.queues {
                match state.slot_mut(queue.id) {
                    Ok(slot) => apply_to_slot(slot, queue.settings),
                    Err(_) => state.queues.push(QueueSlot::new(queue)),
                }
            }
            let kept: wirecatch_settings::proxy::Logins = std::mem::take(&mut state.proxy_logins)
                .into_iter()
                .filter(|(id, _)| password_stays(*id, &state.proxy_servers, &imported.proxies))
                .collect();
            let mut retest = Vec::new();
            for profile in &mut imported.proxies {
                let unchanged = state
                    .proxy_servers
                    .iter()
                    .any(|p| p.id == profile.id && p.settings == profile.settings);
                if !unchanged {
                    profile.last_test = None;
                    retest.push(profile.id);
                }
            }
            self.inner.store.save_proxy_logins(kept.clone());
            state.proxy_logins = kept;
            state.proxy_servers = imported.proxies;
            self.proxy_servers_changed(&state);
            // Publish queues before settings that name them, but start work only on the whole profile.
            let old = self.replace_settings(&mut state, imported.settings);
            self.publish_queue_edits(&state);
            if old.is_some() {
                self.publish_settings(&state);
            }
            self.reconcile(&mut state);
            retest
        };
        for id in retest {
            self.test_in_background(id);
        }
        Ok(())
    }

    /// What [`import_settings`](Self::import_settings) would change with the
    /// profile at `path`, without changing anything: every folder as it would
    /// resolve here (startup and system folders refused and replaced, folders
    /// outside the person's own folders flagged), the queues and proxy servers it
    /// would add and update, the proxy passwords it would drop, the sites it would
    /// let reach or stop reaching the person's network, and the add-ons it would
    /// offer. The UI shows this and asks before importing.
    ///
    /// # Errors
    ///
    /// The errors of [`import_settings`](Self::import_settings).
    pub async fn preview_import(&self, path: &Path) -> Result<ImportPreview> {
        Ok(self.prepare_import(path).await?.preview)
    }

    /// Prepares an import for review and subsequent [`Self::confirm_import`].
    ///
    /// # Errors
    ///
    /// The errors of [`Self::import_settings`].
    pub async fn prepare_import(&self, path: &Path) -> Result<PreparedImport> {
        let localized = self.read_settings_file(path).await?;
        let profile = localized.profile.clone();
        let state = self.lock_open()?;
        let (imported, _) = self.merge_import(&state, localized)?;
        let preview = import_preview(&state, &imported, &profile);
        Ok(PreparedImport { profile, preview })
    }

    fn merge_import(&self, state: &State, localized: Localized) -> Result<(Imported, Counters)> {
        let current = state.queue_list();
        // Ids for added queues and proxies come from a copy of the counters, kept only
        // once the profile is accepted, so a refused one uses up none.
        let ids = std::cell::RefCell::new(state.ids.clone());
        let imported = wirecatch_settings::settings_file::merge_localized(
            localized,
            Current {
                queues: &current,
                proxies: &state.proxy_servers,
            },
            &self.inner.folders,
            &state.suffixes,
            NewIds {
                queue: || ids.borrow_mut().queue(),
                proxy: || ids.borrow_mut().proxy_server(),
            },
        )?;
        Ok((imported, ids.into_inner()))
    }

    /// Reads and checks the profile at `path` and resolves its folders here,
    /// off the async threads.
    async fn read_settings_file(&self, path: &Path) -> Result<Localized> {
        let path = path.to_path_buf();
        let folders = self.inner.folders.clone();
        self.blocking(move || {
            let bytes = wirecatch_settings::settings_file::read_file(&path)?;
            Ok(wirecatch_settings::settings_file::localize(
                wirecatch_settings::settings_file::parse(&bytes)?,
                &folders,
            ))
        })
        .await
    }

    /// Tries the changes that could not be saved again now. The answer comes as
    /// [`UiEvent::StorageRecovered`] or [`UiEvent::StorageFailed`], whatever it is (D167).
    pub fn retry_saving(&self) {
        self.inner.store.retry_kept();
    }

    /// Stores checked settings and tells the UI, and every socket client when what the extension
    /// shows or checks changed.
    pub(super) fn apply_settings(&self, state: &mut State, new: AppSettings) {
        if let Some(old) = self.replace_settings(state, new) {
            if self.shell_differs(&old, state) {
                self.publish_shell(state);
            }
            self.publish_settings(state);
            self.reconcile(state);
        }
    }

    fn replace_settings(&self, state: &mut State, new: AppSettings) -> Option<AppSettings> {
        if state.settings == new {
            return None;
        }
        let old = std::mem::replace(&mut state.settings, new);
        let new = &state.settings;
        if old.global_speed_limit != new.global_speed_limit {
            self.inner.global_limiter.set_limit(new.global_speed_limit);
        }
        Some(old)
    }

    fn publish_settings(&self, state: &State) {
        self.inner.store.save_settings(state.settings.clone());
        self.emit(UiEvent::SettingsChanged(Box::new(state.settings.clone())));
    }
}

fn import_preview(state: &State, imported: &Imported, profile: &SettingsFile) -> ImportPreview {
    let mut addons_to_offer = Vec::new();
    if profile.addons.contains(&AddonId::Media) && state.addon.tools.is_none() {
        addons_to_offer.push(AddonId::Media);
    }
    let proxy_passwords_removed = state
        .proxy_servers
        .iter()
        .filter(|p| {
            state.proxy_logins.contains_key(&p.id)
                && !password_stays(p.id, &state.proxy_servers, &imported.proxies)
        })
        .map(|p| p.settings.shown_name())
        .collect();
    let missing_from = |list: &[String], other: &[String]| -> Vec<String> {
        list.iter()
            .filter(|site| !other.contains(site))
            .cloned()
            .collect()
    };
    let (now, was) = (&imported.settings.local_sites, &state.settings.local_sites);
    ImportPreview {
        local_sites_added: missing_from(now, was),
        local_sites_removed: missing_from(was, now),
        folders: imported.folders.clone(),
        queues_added: imported.queues_added.clone(),
        queues_updated: imported.queues_updated.clone(),
        proxies_added: imported.proxies_added.clone(),
        proxies_updated: imported.proxies_updated.clone(),
        proxy_passwords_removed,
        addons_to_offer,
    }
}
