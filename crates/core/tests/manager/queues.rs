//! Paused queues, starting a scheduled queue now, and why a download is waiting.

use std::time::Duration;

use jiff::ToSpan as _;
use wirecatch_core::{CoreError, RemoveFiles};
use wirecatch_protocol::app::{
    AddRequest, CaptureConfirmation, DownloadStatus, PortablePath, Queue, QueueNotify, QueueReport,
    QueueSettings, Schedule, Setting, TimeOfDay, UiEvent, WaitReason,
};
use wirecatch_protocol::extension::NewDownload;
use wirecatch_protocol::{DownloadId, QueueId};
use wirecatch_settings::DEFAULT_QUEUE_ID;

use crate::common::{Harness, SilentServer, TestResult, fast_server, is_running, monday, tune};
use crate::media_support::next_event;
use wirecatch_engine::units::KIB;

/// Downloads from a silent server never stop on their own; give up on them quickly.
const SHORT: Duration = Duration::from_millis(300);

fn queue(h: &Harness, id: QueueId) -> TestResult<Queue> {
    Ok(h.manager
        .list_queues()
        .into_iter()
        .find(|q| q.id == id)
        .ok_or("no such queue")?)
}

fn paused(r: &mut AddRequest) {
    r.start = false;
}

fn waiting(h: &Harness, id: DownloadId) -> Option<WaitReason> {
    h.row(id).waiting
}

#[tokio::test]
async fn the_sidebar_and_the_editor_only_save_their_own_changes() -> TestResult {
    use wirecatch_protocol::rules::{AddDownloads, QueueRules};

    let h = Harness::new().await?;
    let mut settings = QueueSettings::new("Music");
    settings.add_downloads = AddDownloads::Auto(QueueRules {
        enabled: true,
        sites: vec!["music.example".into()],
        ..QueueRules::default()
    });
    let id = h.manager.create_queue(settings.clone())?.id;
    h.manager.set_queue_paused(id, true)?;

    // The switch changed after the editor read its draft.
    h.manager.set_queue_rules_enabled(id, false)?;
    settings.description = "Albums".into();
    h.manager.edit_queue(id, settings.clone(), Some(true))?;
    let saved = queue(&h, id)?;
    assert!(saved.status.paused);
    assert!(matches!(saved.settings.add_downloads, AddDownloads::Auto(rules) if !rules.enabled));

    // In the other order the switch must not undo the description either.
    h.manager.set_queue_rules_enabled(id, true)?;
    assert_eq!(queue(&h, id)?.settings, settings);

    settings.add_downloads = AddDownloads::Manual;
    h.manager.edit_queue(id, settings.clone(), Some(true))?;
    h.manager.set_queue_rules_enabled(id, false)?;
    assert_eq!(queue(&h, id)?.settings, settings);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_paused_queue_starts_nothing_and_resumes_only_what_it_paused() -> TestResult {
    let silent = SilentServer::start().await;
    let mut h = Harness::with_stop_timeout(SHORT).await?;
    let running = h.add(&silent.url("running.bin")).await?.id;
    let by_hand = h.add_with(&silent.url("by-hand.bin"), paused).await?.id;
    assert!(is_running(&h.row(running)));

    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, true).unwrap();
    let stopped = h.wait_status(running, DownloadStatus::Queued).await;
    assert_eq!(stopped.waiting, Some(WaitReason::QueuePaused));
    let later = h.add(&silent.url("later.bin")).await?;
    assert_eq!(later.status, DownloadStatus::Queued);
    assert_eq!(later.waiting, Some(WaitReason::QueuePaused));

    // The pause survives a restart.
    h.restart().await?;
    assert!(queue(&h, DEFAULT_QUEUE_ID)?.status.paused);
    assert_eq!(h.row(running).status, DownloadStatus::Queued);
    assert_eq!(waiting(&h, later.id), Some(WaitReason::QueuePaused));

    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, false).unwrap();
    assert!(is_running(&h.row(running)));
    assert!(is_running(&h.row(later.id)));
    assert_eq!(h.row(by_hand).status, DownloadStatus::Paused);
    assert_eq!(waiting(&h, running), None);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_now_runs_a_scheduled_queue_until_it_is_empty() -> TestResult {
    let server = fast_server(8 * KIB).await?;
    let h = Harness::at(monday(12, 0)?).await?;
    let two = TimeOfDay { hour: 2, minute: 0 };
    let mut main = queue(&h, DEFAULT_QUEUE_ID)?;
    main.settings.schedule = Some(Schedule {
        start: two,
        stop: Some(TimeOfDay { hour: 3, minute: 0 }),
        days: vec![],
    });
    h.manager.update_queue(main.id, main.settings).unwrap();
    let outside = Some(WaitReason::QueueSchedule {
        starts_at: Some(two),
    });

    let first = h.add(&server.url("first.bin")).await?;
    assert_eq!(first.waiting, outside);
    h.manager.start_queue_now(DEFAULT_QUEUE_ID).unwrap();
    h.wait_status(first.id, DownloadStatus::Completed).await;
    // Empty now, so the schedule applies again on its own.
    crate::common::wait_until("the start-now run to end", || {
        queue(&h, DEFAULT_QUEUE_ID)
            .map(|q| (!q.status.running_outside_schedule).then_some(()))
            .transpose()
    })
    .await?;
    let second = h.add(&server.url("second.bin")).await?;
    assert_eq!(second.status, DownloadStatus::Queued);
    assert_eq!(second.waiting, outside);

    // Moving the clock on does not end a run that still has work.
    h.manager.start_queue_now(DEFAULT_QUEUE_ID).unwrap();
    h.clock.advance(3.hours());
    h.wait_status(second.id, DownloadStatus::Completed).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_now_and_its_end_by_pausing_survive_a_restart() -> TestResult {
    let silent = SilentServer::start().await;
    let mut h = Harness::with_stop_timeout(SHORT).await?;
    let mut main = queue(&h, DEFAULT_QUEUE_ID)?;
    main.settings.schedule = Some(Schedule {
        start: TimeOfDay { hour: 2, minute: 0 },
        stop: Some(TimeOfDay { hour: 3, minute: 0 }),
        days: vec![],
    });
    h.manager.update_queue(main.id, main.settings).unwrap();
    let row = h.add(&silent.url("slow.bin")).await?;
    h.manager.start_queue_now(DEFAULT_QUEUE_ID).unwrap();
    assert!(is_running(&h.row(row.id)));

    h.restart().await?;
    assert!(queue(&h, DEFAULT_QUEUE_ID)?.status.running_outside_schedule);
    assert!(is_running(&h.row(row.id)));

    // Pausing ends the run; resuming then follows the schedule again.
    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, true).unwrap();
    assert!(!queue(&h, DEFAULT_QUEUE_ID)?.status.running_outside_schedule);
    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, false).unwrap();
    let back = h.wait_status(row.id, DownloadStatus::Queued).await;
    assert!(matches!(
        back.waiting,
        Some(WaitReason::QueueSchedule { .. })
    ));
    Ok(())
}

/// The run a queue was started for goes on while its last download's files move.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queue_run_outlasts_the_move_of_its_last_download() -> TestResult {
    let silent = SilentServer::start().await;
    let h = Harness::with_stop_timeout(SHORT).await?;
    let mut main = queue(&h, DEFAULT_QUEUE_ID)?;
    main.settings.schedule = Some(Schedule {
        start: TimeOfDay { hour: 2, minute: 0 },
        stop: None,
        days: vec![],
    });
    h.manager.update_queue(main.id, main.settings).unwrap();
    let row = h.add(&silent.url("slow.bin")).await?;
    h.manager.start_queue_now(DEFAULT_QUEUE_ID).unwrap();
    assert!(is_running(&h.row(row.id)));

    let folder = h.root.path().join("moved");
    h.manager
        .set_download_folder(row.id, &folder.to_string_lossy())
        .await?;
    h.wait_for(row.id, "the run to go on after the move", is_running)
        .await;
    assert!(queue(&h, DEFAULT_QUEUE_ID)?.status.running_outside_schedule);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_downloads_say_why() -> TestResult {
    let silent = SilentServer::start().await;
    let h = Harness::new().await?;
    let mut events = h.manager.subscribe();
    let other = h
        .manager
        .create_queue(QueueSettings::new("Other"))
        .unwrap()
        .id;
    let mut main = queue(&h, DEFAULT_QUEUE_ID)?;
    main.settings.max_concurrent = Setting::Own(1);
    h.manager.update_queue(main.id, main.settings).unwrap();

    // The queue is full.
    let a1 = h.add(&silent.url("a1.bin")).await?.id;
    let a2 = h.add(&silent.url("a2.bin")).await?.id;
    assert!(is_running(&h.row(a1)));
    assert_eq!(
        waiting(&h, a2),
        Some(WaitReason::QueueFull {
            running: 1,
            limit: 1
        })
    );

    // The app is full: the first in line says so, the rest are in line.
    tune(&h.manager, |s| s.max_concurrent_downloads = 1)?;
    let into_other = |r: &mut AddRequest| r.queue = Some(other);
    let b1 = h.add_with(&silent.url("b1.bin"), into_other).await?.id;
    let b2 = h.add_with(&silent.url("b2.bin"), into_other).await?.id;
    assert_eq!(
        waiting(&h, b1),
        Some(WaitReason::GlobalLimit {
            running: 1,
            limit: 1
        })
    );
    assert_eq!(waiting(&h, b2), Some(WaitReason::InLine { position: 2 }));
    assert_eq!(waiting(&h, a1), None, "a running download has no reason");

    // A reason that changes reaches the UI as a changed row.
    h.manager.set_queue_paused(other, true).unwrap();
    let event = tokio::time::timeout(crate::common::PATIENCE, async {
        loop {
            if let Ok(UiEvent::DownloadsChanged(rows)) = events.recv().await
                && let Some(row) = rows.iter().find(|r| r.id == b1)
                && row.waiting == Some(WaitReason::QueuePaused)
            {
                return row.clone();
            }
        }
    })
    .await
    .expect("no event for the new reason");
    assert_eq!(event.status, DownloadStatus::Queued);
    assert_eq!(waiting(&h, b2), Some(WaitReason::QueuePaused));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pause_all_clears_the_reasons_of_downloads_it_paused() -> TestResult {
    let silent = SilentServer::start().await;
    let h = Harness::with_stop_timeout(SHORT).await?;
    let mut main = queue(&h, DEFAULT_QUEUE_ID)?;
    main.settings.max_concurrent = Setting::Own(1);
    h.manager.update_queue(main.id, main.settings).unwrap();
    let running = h.add(&silent.url("running.bin")).await?.id;
    let behind = h.add(&silent.url("behind.bin")).await?.id;
    assert!(is_running(&h.row(running)));
    assert!(matches!(
        waiting(&h, behind),
        Some(WaitReason::QueueFull { .. })
    ));

    h.manager.pause_all().unwrap();
    // A paused download waits for nothing, at once, not only after the next change.
    let row = h.row(behind);
    assert_eq!(row.status, DownloadStatus::Paused);
    assert_eq!(row.waiting, None);
    Ok(())
}

/// A capture waiting for the user's answer was meant for a queue that is then
/// deleted: like the queue's downloads, it moves to the default queue, so saying
/// yes still works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleting_a_queue_moves_its_waiting_confirmations_to_the_default() -> TestResult {
    let server = fast_server(1024).await?;
    let h = Harness::new().await?;
    tune(&h.manager, |s| s.extension.ask_before_download = true)?;
    let later = h
        .manager
        .create_queue(QueueSettings::new("Later"))
        .unwrap()
        .id;
    h.manager
        .add_capture(capture(&server.url("report.pdf"), later))
        .await
        .unwrap();
    assert_eq!(h.manager.pending_confirmations()[0].queue, later);

    h.manager.delete_queue(later).unwrap();
    let waiting = h.manager.pending_confirmations().remove(0);
    assert_eq!(waiting.queue, DEFAULT_QUEUE_ID);
    h.manager
        .confirm_capture(waiting.id, CaptureConfirmation::default())
        .await
        .unwrap();
    let row = h.manager.list_downloads().remove(0);
    assert_eq!(row.queue, DEFAULT_QUEUE_ID);
    h.wait_status(row.id, DownloadStatus::Completed).await;
    Ok(())
}

/// What the browser hands over for `url`, to go to `queue`.
fn capture(url: &impl ToString, queue: QueueId) -> NewDownload {
    let url = url.to_string();
    NewDownload {
        handover_id: "tab-1".into(),
        suggested_name: url.rsplit('/').next().map(Into::into),
        // A page on the person's network, whose links may lead there (D39).
        referrer: Some("http://intranet.test/".into()),
        page_url: Some("http://intranet.test/".into()),
        size_hint: Some(1024),
        queue: Some(queue),
        ..wirecatch_test_support::downloads::capture(url)
    }
}

fn ids_of(rows: &[wirecatch_protocol::app::DownloadSummary]) -> Vec<DownloadId> {
    let mut ids: Vec<_> = rows.iter().map(|r| r.id).collect();
    ids.sort();
    ids
}

async fn queue_finished(ui: &mut tokio::sync::broadcast::Receiver<UiEvent>) -> QueueReport {
    next_event(ui, "the queue to finish", |event| match event {
        UiEvent::QueueFinished(report) => Some(report.clone()),
        _ => None,
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queue_reports_once_when_nothing_in_it_runs_or_waits() -> TestResult {
    let server = fast_server(8 * KIB).await?;
    let h = Harness::new().await?;
    let mut ui = h.manager.subscribe();
    // Held until both are in, so the first cannot finish the run alone.
    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, true)?;
    let by_hand = h.add_with(&server.url("by-hand.bin"), paused).await?.id;
    let first = h.add(&server.url("first.bin")).await?.id;
    let second = h.add(&server.url("second.bin")).await?.id;
    h.manager.set_queue_paused(DEFAULT_QUEUE_ID, false)?;

    let report = queue_finished(&mut ui).await;
    assert_eq!(report.queue, DEFAULT_QUEUE_ID);
    assert_eq!(report.name, queue(&h, DEFAULT_QUEUE_ID)?.settings.name);
    let mut expected = vec![first, second];
    expected.sort();
    assert_eq!(
        ids_of(&report.completed),
        expected,
        "the paused one is not in it"
    );
    assert_eq!(report.failed, Vec::new());
    assert!(
        report
            .completed
            .iter()
            .all(|r| r.status == DownloadStatus::Completed)
    );
    assert_eq!(h.row(by_hand).status, DownloadStatus::Paused);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queue_counts_what_finished_before_a_restart() -> TestResult {
    let server = fast_server(8 * KIB).await?;
    let silent = SilentServer::start().await;
    let mut h = Harness::with_stop_timeout(SHORT).await?;
    let stuck = h.add(&silent.url("stuck.bin")).await?.id;
    let done = h.add(&server.url("done.bin")).await?.id;
    h.wait_status(done, DownloadStatus::Completed).await;

    h.restart().await?;
    let mut ui = h.manager.subscribe();
    // Removing the one left makes the queue done, so it tells what it did before the restart.
    h.manager.remove(&[stuck], RemoveFiles::Keep).await?;
    let report = queue_finished(&mut ui).await;
    assert_eq!(ids_of(&report.completed), vec![done]);
    assert_eq!(report.failed, Vec::new());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queue_is_made_with_its_settings_or_not_at_all() -> TestResult {
    let mut h = Harness::new().await?;
    let night = QueueSettings {
        max_concurrent: Setting::Own(4),
        speed_limit: Setting::Own(64 * KIB),
        schedule: Some(Schedule {
            start: TimeOfDay { hour: 1, minute: 0 },
            stop: None,
            days: vec![],
        }),
        notify: QueueNotify::WhenDone,
        ..QueueSettings::new("Night")
    };
    let made = h.manager.create_queue(night.clone())?;
    assert_eq!(made.settings, night);
    h.restart().await?;
    assert_eq!(queue(&h, made.id)?.settings, night);

    let none_at_once = QueueSettings {
        max_concurrent: Setting::Own(0),
        ..QueueSettings::new("Never")
    };
    assert!(matches!(
        h.manager.create_queue(none_at_once),
        Err(CoreError::Invalid(_))
    ));
    assert!(
        !h.manager
            .list_queues()
            .iter()
            .any(|q| q.settings.name == "Never")
    );
    Ok(())
}

/// A queue's own folder holds everything it takes; a folder the person picks wins over it (D94.2).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queue_with_its_own_folder_saves_everything_there() -> TestResult {
    let server = fast_server(1024).await?;
    let h = Harness::new().await?;
    let own = h.root.path().join("Night");
    let night = h
        .manager
        .create_queue(QueueSettings {
            folder: Setting::Own(PortablePath(own.to_string_lossy().into_owned())),
            ..QueueSettings::new("Night")
        })?
        .id;
    let in_night = |name: &str| {
        let url = server.url(name);
        h.add_with(url, move |r| r.queue = Some(night))
    };
    let film = in_night("film.mkv").await?.id;
    let song = in_night("song.mp3").await?.id;
    let picked = h.root.path().join("Picked");
    let chosen = h
        .add_with(server.url("chosen.mkv"), |r| {
            r.queue = Some(night);
            r.folder = Some(picked.to_string_lossy().into_owned());
        })
        .await?
        .id;
    let in_main = h.add(server.url("main.mkv")).await?.id;

    for (id, folder) in [
        (film, own.clone()),
        (song, own),
        (chosen, picked),
        (in_main, h.folders.downloads.join("Video")),
    ] {
        let done = h.wait_status(id, DownloadStatus::Completed).await;
        assert_eq!(
            std::path::Path::new(&done.path).parent(),
            Some(folder.as_path())
        );
    }
    Ok(())
}

/// A file from the browser proposes its queue's folder, and goes to the folder of the queue picked in its window (D94.4).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_capture_goes_to_the_folder_of_the_queue_answered() -> TestResult {
    let server = fast_server(1024).await?;
    let h = Harness::new().await?;
    tune(&h.manager, |s| s.extension.ask_before_download = true)?;
    let own = h.root.path().join("Night");
    let night = h
        .manager
        .create_queue(QueueSettings {
            folder: Setting::Own(PortablePath(own.to_string_lossy().into_owned())),
            ..QueueSettings::new("Night")
        })?
        .id;
    h.manager
        .add_capture(capture(&server.url("report.pdf"), DEFAULT_QUEUE_ID))
        .await?;
    let asked = h.manager.pending_confirmations().remove(0);
    let documents = h.folders.downloads.join("Documents");
    assert_eq!(asked.folder, documents.to_string_lossy());
    assert_eq!(asked.type_folder, asked.folder);

    let answer = CaptureConfirmation {
        queue: Some(night),
        ..CaptureConfirmation::default()
    };
    let id = h.manager.confirm_capture(asked.id, answer).await?;
    let done = h.wait_status(id, DownloadStatus::Completed).await;
    assert_eq!(
        std::path::Path::new(&done.path).parent(),
        Some(own.as_path())
    );
    Ok(())
}
