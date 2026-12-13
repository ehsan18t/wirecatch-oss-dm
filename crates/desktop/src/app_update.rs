//! Updates of the app itself (D111): a check a minute after the app starts and once a day, or
//! when the person asks, and installing the update the person chose: the core downloads and
//! checks it, the shell starts it, and the app quits once the setup can replace it.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{App, AppContext as _, Entity, Global, Task};
use wirecatch_core::{AppUpdate, UpdateDownload};
use wirecatch_engine::{CancellationToken, Progress};
use wirecatch_shell::{api, host, updates};

use wirecatch_shell::host::Unopened;

use crate::backend::{Backend, Done, said};
use crate::library::{Library, SettingsChanged};
use crate::lifecycle;

/// How long after the app starts it first looks, so a start is never slowed by a check.
const FIRST_CHECK: Duration = Duration::from_mins(1);
/// How often it looks again while the app runs.
const CHECK_EVERY: Duration = Duration::from_hours(24);
/// How often the download's progress is shown.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

/// Where the app's update stands.
#[derive(Debug, Clone, Default)]
pub enum Stage {
    #[default]
    Unchecked,
    Checking,
    Current,
    Available(AppUpdate),
    Downloading {
        update: AppUpdate,
        progress: Arc<Progress>,
        cancel: CancellationToken,
    },
    /// Started; the app runs on until the setup has its approval, then quits for it.
    Installing,
    /// The check the person asked for failed.
    Failed(String),
    /// The update the person chose could not be downloaded or started.
    InstallFailed {
        update: AppUpdate,
        message: String,
    },
}

enum Check {
    Requested,
    Quiet,
    /// Keep the current offer usable while looking for a newer one.
    Refresh,
}

impl Stage {
    fn check(&self, quiet: bool) -> Option<Check> {
        if self.busy() {
            None
        } else if !quiet {
            Some(Check::Requested)
        } else if matches!(self, Self::Available(_) | Self::InstallFailed { .. }) {
            Some(Check::Refresh)
        } else {
            Some(Check::Quiet)
        }
    }

    /// Keep the failure and its retry only if the check confirms the exact same installer.
    fn offer(self, update: AppUpdate) -> Self {
        if matches!(&self, Self::InstallFailed { update: failed, .. } if *failed == update) {
            self
        } else {
            Self::Available(update)
        }
    }

    fn busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Installing
        )
    }
}

/// The update's stage, shown in Settings and over the downloads.
#[derive(Default)]
pub struct Updates {
    pub stage: Stage,
    /// The person put the banner aside for this version.
    pub dismissed: Option<String>,
    /// The choice of pre-release versions changed while a check or install was in progress.
    look_again: bool,
    /// Dropping the task on a stage change prevents an old answer from replacing a chosen update,
    /// even if a cancellation has put the very same offer back on screen.
    refresh: Option<Task<()>>,
}

impl Updates {
    fn set_stage(&mut self, stage: Stage) {
        if let Stage::Downloading { update, .. } = &stage
            && self.dismissed.as_ref() == Some(&update.version)
        {
            self.dismissed = None;
        }
        self.refresh = None;
        self.stage = stage;
    }

    /// Whether to look now. Never interrupt an update the person already chose.
    fn choice_changed(&mut self) -> bool {
        self.look_again = self.stage.busy();
        !self.look_again
    }
}

struct Global_(Entity<Updates>);

impl Global for Global_ {}

/// Whether this build can update itself.
#[must_use]
pub const fn set_up() -> bool {
    !host::DEV_BUILD
}

/// Keeps the update's stage and looks for one in the background, and again when the choice of
/// pre-release versions changes.
pub fn start(library: &Entity<Library>, cx: &mut App) {
    let updates = cx.new(|_| Updates::default());
    cx.set_global(Global_(updates));
    if !set_up() {
        return;
    }
    let mut prereleases = None;
    cx.subscribe(library, move |library, _: &SettingsChanged, cx| {
        let chosen = library
            .read(cx)
            .settings
            .as_ref()
            .map(|s| s.prerelease_updates);
        if changed(&mut prereleases, chosen)
            && entity(cx).update(cx, |updates, _| updates.choice_changed())
        {
            check(false, cx);
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        let mut wait = FIRST_CHECK;
        loop {
            cx.background_executor().timer(wait).await;
            wait = CHECK_EVERY;
            cx.update(|cx| check(true, cx));
        }
    })
    .detach();
}

/// Whether `now` differs from the last value seen; the first value is not a change.
fn changed(last: &mut Option<bool>, now: Option<bool>) -> bool {
    let was = std::mem::replace(last, now.or(*last));
    matches!((was, now), (Some(was), Some(now)) if was != now)
}

/// The update's stage, which views observe.
pub fn entity(cx: &App) -> Entity<Updates> {
    cx.global::<Global_>().0.clone()
}

fn set(stage: Stage, cx: &mut App) {
    entity(cx).update(cx, |updates, cx| {
        updates.set_stage(stage);
        cx.notify();
    });
}

fn stage(cx: &App) -> Stage {
    entity(cx).read(cx).stage.clone()
}

/// Looks for a newer version. Quiet checks never hide an offer or interrupt an installation.
pub fn check(quiet: bool, cx: &mut App) {
    if !set_up() {
        return;
    }
    let stage = stage(cx);
    if let Some(check) = stage.check(quiet) {
        start_check(check, stage, cx);
    }
}

fn start_check(check: Check, previous: Stage, cx: &mut App) {
    let refresh = matches!(check, Check::Refresh);
    if !refresh {
        set(Stage::Checking, cx);
    }
    let found = Backend::run(cx, |manager| async move {
        api::check_app_update(&manager).await
    });
    let task = cx.spawn(async move |cx| {
        let result = answered(found.await);
        cx.update(|cx| {
            if take_recheck(cx) {
                start_check(Check::Requested, previous, cx);
                return;
            }
            let stage = match result {
                Ok(Some(update)) => previous.offer(update),
                Ok(None) => Stage::Current,
                Err(message) if matches!(check, Check::Requested) => Stage::Failed(message),
                Err(message) => {
                    tracing::warn!("the update check failed: {message}");
                    if refresh { previous } else { Stage::Unchecked }
                }
            };
            set(stage, cx);
        });
    });
    if refresh {
        entity(cx).update(cx, |updates, _| updates.refresh = Some(task));
    } else {
        task.detach();
    }
}

fn take_recheck(cx: &mut App) -> bool {
    entity(cx).update(cx, |updates, _| std::mem::take(&mut updates.look_again))
}

/// An install stopped without quitting. Recheck a changed choice before offering a retry.
fn finish(stage: Stage, cx: &mut App) {
    if take_recheck(cx) {
        start_check(Check::Requested, stage, cx);
    } else {
        set(stage, cx);
    }
}

/// The button that takes `update`, the same wherever it is offered.
#[must_use]
pub fn install_label(update: &AppUpdate) -> &'static str {
    if update.download.is_some() {
        "Install and restart"
    } else {
        "Open release page"
    }
}

/// Installs `update`: downloads and checks its installer, starts it, and quits once it can go
/// ahead; a setup refused its approval leaves the app running with the failure shown. A system
/// package, which the app cannot install, opens the release page instead.
pub fn install(update: &AppUpdate, cx: &mut App) {
    let (Some(download), Some(kind)) = (update.download.clone(), updates::install_kind()) else {
        cx.open_url(update.page.as_str());
        return;
    };
    let progress = Arc::new(Progress::default());
    let cancel = CancellationToken::new();
    set(
        Stage::Downloading {
            update: update.clone(),
            progress: Arc::clone(&progress),
            cancel: cancel.clone(),
        },
        cx,
    );
    let fetched = fetch(&download, &progress, &cancel, cx);
    let update = update.clone();
    cx.spawn(async move |cx| {
        let shown = cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(PROGRESS_EVERY).await;
                cx.update(|cx| entity(cx).update(cx, |_, cx| cx.notify()));
            }
        });
        let result = answered(fetched.await);
        drop(shown);
        if cancel.is_cancelled() {
            cx.update(|cx| finish(Stage::Available(update), cx));
            return;
        }
        let path = match result {
            Ok(path) => path,
            Err(message) => {
                cx.update(|cx| finish(Stage::InstallFailed { update, message }, cx));
                return;
            }
        };
        cx.update(|cx| set(Stage::Installing, cx));
        // Blocks until the setup has its approval, which waits on the person.
        let started = cx
            .background_executor()
            .spawn(async move { updates::install(&path, kind) })
            .await;
        cx.update(|cx| match started {
            Ok(()) if kind == updates::FileKind::AppImage => lifecycle::quit_and_start_again(cx),
            Ok(()) => lifecycle::quit(cx),
            Err(e) => {
                let message = e.to_string();
                finish(Stage::InstallFailed { update, message }, cx);
            }
        });
    })
    .detach();
}

/// Stops the download of an update, which goes back to being offered.
pub fn cancel(cx: &App) {
    if let Stage::Downloading { cancel, .. } = stage(cx) {
        cancel.cancel();
    }
}

/// How much of the download is done, in percent, once its size is known.
#[must_use]
pub fn percent(progress: &Progress) -> Option<f32> {
    // In tenths of a percent, as whole numbers.
    progress
        .total()
        .filter(|total| *total > 0)
        .and_then(|total| u16::try_from(progress.done().min(total) * 1000 / total).ok())
        .map(|tenths| f32::from(tenths) / 10.)
}

fn fetch(
    download: &UpdateDownload,
    progress: &Arc<Progress>,
    cancel: &CancellationToken,
    cx: &App,
) -> tokio::task::JoinHandle<
    Result<Result<std::path::PathBuf, wirecatch_protocol::wire::ProtocolError>, Unopened>,
> {
    let (download, progress, cancel) = (download.clone(), Arc::clone(progress), cancel.clone());
    Backend::run(cx, move |manager| async move {
        api::fetch_app_update(&manager, &download, progress, cancel).await
    })
}

/// The answer of a manager call, or the message of why there is none.
fn answered<T>(done: Done<T>) -> Result<T, String> {
    said(done).unwrap_or_else(|| Err("The update stopped unexpectedly.".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_changed_during_a_check_waits_for_it_to_end() {
        let mut updates = Updates {
            stage: Stage::Checking,
            ..Updates::default()
        };
        assert!(!updates.choice_changed());
        assert!(updates.look_again);
        updates.stage = Stage::Current;
        assert!(updates.choice_changed());
        assert!(!updates.look_again);
    }

    fn release() -> Result<AppUpdate, Box<dyn std::error::Error>> {
        Ok(AppUpdate {
            version: "2.0.0-beta.1".into(),
            page: "https://example.test/releases".parse()?,
            download: None,
        })
    }

    #[test]
    fn daily_checks_refresh_offers_and_retries() -> Result<(), Box<dyn std::error::Error>> {
        let offer = Stage::Available(release()?);
        let retry = Stage::InstallFailed {
            update: release()?,
            message: "Setup stopped".into(),
        };
        for stage in [offer, retry] {
            assert!(matches!(stage.check(true), Some(Check::Refresh)));
            assert!(matches!(stage.check(false), Some(Check::Requested)));
        }
        assert!(Stage::Installing.check(true).is_none());
        Ok(())
    }

    #[test]
    fn only_an_unchanged_offer_keeps_the_failure() -> Result<(), Box<dyn std::error::Error>> {
        let failed = Stage::InstallFailed {
            update: release()?,
            message: "Setup stopped".into(),
        };
        let same = failed.clone().offer(release()?);
        assert!(matches!(same, Stage::InstallFailed { message, .. } if message == "Setup stopped"));

        let mut changed = release()?;
        changed.page = "https://example.test/another".parse()?;
        let fresh = failed.offer(changed.clone());
        assert!(matches!(fresh, Stage::Available(update) if update == changed));
        Ok(())
    }

    #[test]
    fn an_install_overrides_later_for_its_version_only() -> Result<(), Box<dyn std::error::Error>> {
        let update = release()?;
        let same = Some(update.version.clone());
        let other = Some("1.9.0".to_owned());
        for (dismissed, expected) in [(same, None), (other.clone(), other)] {
            let mut updates = Updates {
                dismissed: dismissed.clone(),
                ..Updates::default()
            };
            updates.set_stage(Stage::Available(update.clone()));
            assert_eq!(updates.dismissed, dismissed);
            updates.set_stage(Stage::Downloading {
                update: update.clone(),
                progress: Arc::default(),
                cancel: CancellationToken::new(),
            });
            assert_eq!(updates.dismissed, expected);
        }
        Ok(())
    }

    #[test]
    fn a_new_choice_waits_for_setup() -> Result<(), Box<dyn std::error::Error>> {
        let cancel = CancellationToken::new();
        let mut updates = Updates {
            stage: Stage::Downloading {
                update: release()?,
                progress: Arc::default(),
                cancel: cancel.clone(),
            },
            ..Updates::default()
        };
        assert!(!updates.choice_changed());
        assert!(updates.look_again);
        assert!(!cancel.is_cancelled());
        updates.stage = Stage::Installing;
        assert!(!updates.choice_changed());
        assert!(updates.look_again);
        Ok(())
    }

    #[test]
    fn only_a_later_different_choice_is_a_change() {
        let mut last = None;
        assert!(!changed(&mut last, None), "the settings have not arrived");
        assert!(!changed(&mut last, Some(false)), "the first value");
        assert!(!changed(&mut last, Some(false)), "the same value");
        assert!(changed(&mut last, Some(true)));
        assert!(changed(&mut last, Some(false)));
    }

    #[test]
    fn a_download_of_unknown_size_has_no_percent() {
        assert_eq!(percent(&Progress::default()), None);
    }
}
