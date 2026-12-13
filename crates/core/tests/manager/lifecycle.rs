//! Acceptance 8 (expired link and refresh) and the rest of a download's life:
//! naming, cancel, retry, remove, queues and ordering.

use std::time::Duration;

use tokio::sync::oneshot;
use wirecatch_core::{CoreError, LinkFrom, RemoveFiles};
use wirecatch_files::discard::test_trash::took;
use wirecatch_protocol::DownloadId;
use wirecatch_protocol::app::{
    AppSettingsPatch, DownloadStatus, DownloadSummary, FixAction, QueueSettings, UiEvent,
};
use wirecatch_protocol::extension::BrowserRoute;
use wirecatch_protocol::wire::ErrorCode;
use wirecatch_settings::DEFAULT_QUEUE_ID;

use crate::common::{
    Config, Harness, PATIENCE, Seen, SilentServer, TestResult, TestServer, exists, fast_server,
    held_server, partial_files, test_data, wait_until,
};
use wirecatch_engine::units::{KIB, KIB_USIZE};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expired_link_is_refreshed_without_losing_bytes() -> TestResult {
    let len = 512 * KIB;
    let server = held_server(len, 128 * KIB).await?;
    let h = Harness::new().await?;
    let row = h.add(&server.url("old/file.bin")).await?;
    h.wait_for(row.id, "a good part downloaded", |r| r.done >= 128 * KIB)
        .await;
    h.manager.pause(row.id).unwrap();
    let paused = h.wait_status(row.id, DownloadStatus::Paused).await;
    assert!(paused.done >= 128 * KIB);

    // The link expires while the download is paused.
    server.configure(|c| c.refuse_paths.push(("/old/file.bin".into(), 410)));
    h.manager.resume(row.id).unwrap();
    let failed = h.wait_status(row.id, DownloadStatus::Failed).await;
    let error = failed.error.expect("a failed download explains why");
    assert_eq!(error.fix, Some(FixAction::RefreshLink));
    assert!(error.message.contains("expired"), "{}", error.message);
    assert_eq!(failed.done, paused.done, "progress was lost");

    // The first answer checks the new link: the server holds its body, so it
    // sends no byte whatever the machine's load, and a download that read it
    // on to fetch the file again would wait on it and fail.
    server.configure(|c| c.hold_bodies_from = Some(0));
    server.release_bodies();
    let asked_before = server.stats.seen().len();
    h.manager
        .refresh_link(
            row.id,
            server.url("new/file.bin").as_str(),
            LinkFrom::Person,
        )
        .unwrap();
    let done = h.wait_status(row.id, DownloadStatus::Completed).await;
    assert_eq!(done.path, row.path, "the file moved");
    assert_eq!(done.url, server.url("new/file.bin").as_str());
    assert_eq!(std::fs::read(&done.path).unwrap(), server.data);
    // Only the missing part came again: no answer that sent anything started before it. A total of bytes sent would also count what buffers took in from a range a split cut short, which grows with the machine's load.
    let asked = server.stats.seen().split_off(asked_before);
    let answers: Vec<_> = asked.iter().map(|s| (s.range(), s.sent())).collect();
    assert!(
        asked
            .iter()
            .filter(|s| s.sent() > 0)
            .all(|s| s.range().is_some_and(|(start, _)| start >= paused.done)),
        "asked again for bytes already here: {answers:?}, {} were here",
        paused.done
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_captured_refresh_checks_the_response_before_touching_a_partial_file() -> TestResult {
    let len = 512 * KIB;
    let keep = 128 * KIB;
    let server = held_server(len, keep).await?;
    let other = fast_server(256 * KIB).await?;
    let h = Harness::new().await?;
    let page = "https://project.example/releases";
    let mut old = wirecatch_test_support::downloads::capture(server.url("file.bin").to_string());
    old.page_url = Some(page.into());
    old.suggested_name = Some("file.bin".into());
    old.size_hint = Some(len);
    old.browser_route = Some(Box::new(BrowserRoute {
        private_window: false,
        private_session: None,
        profile: None,
        observed_page: Some(page.into()),
        page_redirect_urls: None,
        redirect_urls: vec!["https://project.example/releases/file.bin".into()],
    }));
    let id = h.manager.add_capture(old.clone()).await?.id.unwrap();
    h.wait_for(id, "part of the file", |row| row.done >= keep)
        .await;
    h.manager.pause(id)?;
    let paused = h.wait_status(id, DownloadStatus::Paused).await;
    let [part, _] = partial_files(&paused.path);
    let original = std::fs::read(&part)?;

    let (saved, result) = oneshot::channel();
    assert!(
        h.manager
            .watch_link(id, saved, wirecatch_engine::CancellationToken::new())?
            .page()
            .is_some()
    );
    let mut fresh = old;
    fresh.handover_id = "fresh-file".into();
    fresh.url = other.url("file.bin").to_string();
    // The browser saw the old size; the server sends another file.
    fresh.size_hint = Some(len);
    assert_eq!(h.manager.add_capture(fresh).await?.id, Some(id));
    tokio::time::timeout(PATIENCE, result).await??;

    let ended = h
        .wait_for(id, "the refreshed run to finish", |row| {
            matches!(
                row.status,
                DownloadStatus::Completed | DownloadStatus::Failed
            )
        })
        .await;
    assert_eq!(ended.status, DownloadStatus::Failed);
    assert!(ended.error.unwrap().message.contains("different file"));
    assert_eq!(std::fs::read(part)?, original);
    Ok(())
}

/// A browser that gave no size leaves the size to the server: another file starts over instead of failing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_captured_refresh_without_a_size_starts_another_file_over() -> TestResult {
    let len = 512 * KIB;
    let keep = 128 * KIB;
    let server = held_server(len, keep).await?;
    let other = fast_server(256 * KIB).await?;
    let h = Harness::new().await?;
    let page = "https://project.example/releases";
    let mut old = wirecatch_test_support::downloads::capture(server.url("file.bin").to_string());
    old.page_url = Some(page.into());
    old.size_hint = Some(len);
    old.browser_route = Some(Box::new(BrowserRoute {
        private_window: false,
        private_session: None,
        profile: None,
        observed_page: Some(page.into()),
        page_redirect_urls: None,
        redirect_urls: Vec::new(),
    }));
    let id = h
        .manager
        .add_capture(old.clone())
        .await?
        .id
        .ok_or("not added")?;
    h.wait_for(id, "part of the file", |row| row.done >= keep)
        .await;
    h.manager.pause(id)?;
    h.wait_status(id, DownloadStatus::Paused).await;

    let (saved, result) = oneshot::channel();
    h.manager
        .watch_link(id, saved, wirecatch_engine::CancellationToken::new())?;
    let mut fresh = old;
    fresh.handover_id = "fresh-file".into();
    fresh.url = other.url("file.bin").to_string();
    fresh.size_hint = None;
    assert_eq!(h.manager.add_capture(fresh).await?.id, Some(id));
    tokio::time::timeout(PATIENCE, result).await??;

    let done = h.wait_status(id, DownloadStatus::Completed).await;
    assert_eq!(done.total, Some(256 * KIB));
    assert_eq!(std::fs::read(&done.path)?, test_data(256 * KIB_USIZE));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_without_ranges_is_not_promised_that_its_part_is_kept() -> TestResult {
    let server = TestServer::start(test_data(1024 * KIB_USIZE), Config::default()).await;
    server.hold_bodies_after(16 * KIB);
    let mut h = Harness::new().await?;
    let row = h.add(&server.url("file.bin")).await?;
    h.wait_for(row.id, "the first bytes", |r| r.done > 0).await;
    h.manager.pause(row.id).unwrap();
    h.wait_status(row.id, DownloadStatus::Paused).await;

    server.configure(|c| c.refuse_paths.push(("/file.bin".into(), 410)));
    h.restart().await?;
    h.manager.resume(row.id).unwrap();
    let failed = h.wait_status(row.id, DownloadStatus::Failed).await;
    let message = failed
        .error
        .expect("a failed download explains why")
        .message;
    assert!(message.contains("expired"), "{message}");
    assert!(message.contains("starts from the beginning"), "{message}");
    assert!(!message.contains("is kept"), "{message}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_discards_progress_and_retry_starts_over() -> TestResult {
    let server = held_server(512 * KIB, 64 * KIB).await?;
    let h = Harness::new().await?;
    let row = h.add(&server.url("file.bin")).await?;
    h.wait_for(row.id, "progress", |r| r.done > 0).await;

    h.manager.cancel(row.id).unwrap();
    let cancelled = h.wait_status(row.id, DownloadStatus::Cancelled).await;
    assert_eq!(cancelled.done, 0);
    assert_eq!(cancelled.error, None);
    let partials = partial_files(&row.path);
    wait_until("partial files deleted", || {
        partials.iter().all(|p| !exists(p)).then_some(())
    })
    .await;

    server.release_bodies();
    let asked_before = server.stats.seen().len();
    h.manager.retry(row.id).unwrap();
    let done = h.wait_status(row.id, DownloadStatus::Completed).await;
    assert_eq!(std::fs::read(&done.path).unwrap(), server.data);
    // Retry started over: its own answers brought the whole file again, from byte 0. Only the retry's, since the cancelled run's last chunk can still leave the server after it stopped.
    let retried = server.stats.seen().split_off(asked_before);
    let answers: Vec<_> = retried.iter().map(|s| (s.range(), s.sent())).collect();
    assert_eq!(
        retried
            .first()
            .and_then(Seen::range)
            .map(|(start, _)| start),
        Some(0),
        "{answers:?}"
    );
    assert!(
        retried.iter().map(Seen::sent).sum::<u64>() >= server.data.len() as u64,
        "the retry did not fetch the whole file: {answers:?}"
    );
    let finished = h.manager.cancel(row.id).unwrap_err();
    assert!(matches!(finished, CoreError::WrongState(_)), "{finished}");
    // A client tells a finished download from a request it got wrong by the code.
    assert_eq!(finished.to_protocol().code, ErrorCode::WrongState);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_ui_hears_when_saving_keeps_failing() -> TestResult {
    let h = Harness::new().await?;
    let mut events = h.manager.subscribe();
    let db = h
        .root
        .path()
        .join("data")
        .join(wirecatch_store::DATABASE_FILE);
    let other = rusqlite::Connection::open(db).unwrap();
    other.execute("DROP TABLE downloads", []).unwrap();

    h.add_with("https://example.com/a.bin", |r| r.start = false)
        .await?;
    let error = tokio::time::timeout(PATIENCE, async {
        loop {
            if let Ok(UiEvent::StorageFailed(error)) = events.recv().await {
                return error;
            }
        }
    })
    .await
    .expect("no StorageFailed event");
    assert_eq!(error.fix, Some(FixAction::FreeDiskSpace));
    assert!(
        error.message.contains("could not save"),
        "{}",
        error.message
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retrying_a_save_with_nothing_kept_says_saving_recovered() -> TestResult {
    let h = Harness::new().await?;
    let mut events = h.manager.subscribe();
    let db = h
        .root
        .path()
        .join("data")
        .join(wirecatch_store::DATABASE_FILE);
    let other = rusqlite::Connection::open(db).unwrap();
    other.execute("DROP TABLE downloads", []).unwrap();
    h.add_with("https://example.com/a.bin", |r| r.start = false)
        .await?;
    tokio::time::timeout(PATIENCE, async {
        while !matches!(events.recv().await, Ok(UiEvent::StorageFailed(_))) {}
    })
    .await
    .expect("no StorageFailed event");

    h.manager.retry_saving();

    tokio::time::timeout(PATIENCE, async {
        while !matches!(events.recv().await, Ok(UiEvent::StorageRecovered)) {}
    })
    .await
    .expect("no StorageRecovered event");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_and_retry_pressed_while_stopping_are_not_lost() -> TestResult {
    let servers = [
        held_server(256 * KIB, 64 * KIB).await?,
        held_server(256 * KIB, 64 * KIB).await?,
        held_server(256 * KIB, 64 * KIB).await?,
    ];
    let h = Harness::new().await?;
    let resumed = h.add(&servers[0].url("resumed.bin")).await?.id;
    let all = h.add(&servers[1].url("all.bin")).await?.id;
    let retried = h.add(&servers[2].url("retried.bin")).await?.id;
    for id in [resumed, all, retried] {
        h.wait_for(id, "progress", |r| r.done > 0).await;
    }

    // Each second call arrives while the first one's stop is still finishing.
    h.manager.pause(resumed).unwrap();
    h.manager.resume(resumed).unwrap();
    h.manager.pause(all).unwrap();
    h.manager.resume_all().unwrap();
    h.manager.cancel(retried).unwrap();
    h.manager.retry(retried).unwrap();
    for server in &servers {
        server.release_bodies();
    }

    for id in [resumed, all, retried] {
        let done = h.wait_status(id, DownloadStatus::Completed).await;
        assert_eq!(std::fs::read(&done.path).unwrap(), servers[0].data);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_never_answers_cannot_hang_the_app() -> TestResult {
    let silent = SilentServer::start().await;
    let h = Harness::with_stop_timeout(Duration::from_millis(300)).await?;
    let paused = h.add(&silent.url("pause.bin")).await?;
    let removed = h.add(&silent.url("remove.bin")).await?;
    let left = h.add(&silent.url("left.bin")).await?;
    for row in [&paused, &removed, &left] {
        assert_eq!(row.status, DownloadStatus::Connecting);
    }

    h.manager.pause(paused.id).unwrap();
    h.wait_status(paused.id, DownloadStatus::Paused).await;
    tokio::time::timeout(PATIENCE, h.manager.remove(&[removed.id], RemoveFiles::Keep))
        .await
        .expect("remove waited forever")
        .unwrap();
    tokio::time::timeout(PATIENCE, h.manager.shutdown())
        .await
        .expect("shutdown waited forever");
    // Interrupted by shutdown, so it continues on the next start.
    assert_eq!(h.row(left.id).status, DownloadStatus::Connecting);
    Ok(())
}

/// The desktop app relies on exactly these return
/// types: the new id from `add_download`, the new queue from `create_queue`, and
/// nothing from the rest. Errors reach it as their plain-language text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commands_return_what_the_ui_expects() -> TestResult {
    let h = Harness::new().await?;
    let m = &h.manager;
    let request = wirecatch_protocol::app::AddRequest {
        url: "https://example.com/a.bin".into(),
        queue: None,
        folder: None,
        file_name: None,
        start: false,
    };
    let id: DownloadId = m.add_download(request).await.unwrap();
    let queue: wirecatch_protocol::app::Queue =
        m.create_queue(QueueSettings::new("Later")).unwrap();
    let nothing: [(); 11] = [
        m.update_queue(queue.id, queue.settings.clone()).unwrap(),
        m.change_settings(AppSettingsPatch::default()).unwrap(),
        m.pause(id).unwrap(),
        m.resume(id).unwrap(),
        m.pause_all().unwrap(),
        m.resume_all().unwrap(),
        m.move_to_queue(&[id], queue.id).unwrap(),
        m.reorder(queue.id, &[id]).unwrap(),
        m.refresh_link(id, "https://example.com/b.bin", LinkFrom::Person)
            .unwrap(),
        m.cancel(id).unwrap(),
        m.retry(id).unwrap(),
    ];
    assert_eq!(nothing.len(), 11);
    assert_eq!(m.remove(&[id], RemoveFiles::Keep).await.unwrap(), 0);
    let (): () = m.delete_queue(queue.id).unwrap();

    let error = m.resume(id).unwrap_err().to_string();
    assert_eq!(
        error,
        "That download no longer exists. It may have been removed."
    );
    Ok(())
}

/// The desktop app calls synchronous methods from its window thread, outside any Tokio runtime.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_methods_work_from_a_thread_outside_the_runtime() -> TestResult {
    let server = fast_server(4 * KIB).await?;
    let h = Harness::new().await?;
    let paused = |r: &mut wirecatch_protocol::app::AddRequest| r.start = false;
    let started = h.add_with(&server.url("a.bin"), paused).await?;
    let cancelled = h.add_with(&server.url("b.bin"), paused).await?;
    let manager = h.manager.clone();
    std::thread::spawn(move || {
        manager.pause_all().unwrap();
        manager.resume_all().unwrap();
        manager.resume(started.id).unwrap();
        manager.cancel(cancelled.id).unwrap();
        let queue = manager
            .create_queue(QueueSettings::new("From a thread"))
            .unwrap();
        manager.update_queue(queue.id, queue.settings).unwrap();
        let settings = manager.get_settings();
        manager
            .change_settings(wirecatch_test_support::settings::whole_patch(&settings))
            .unwrap();
    })
    .join()
    .expect("a manager method needed a Tokio runtime on the calling thread");
    h.wait_status(started.id, DownloadStatus::Completed).await;
    h.wait_status(cancelled.id, DownloadStatus::Cancelled).await;
    Ok(())
}

/// A real earlier transfer, stopped after it has saved bytes and its resume record.
async fn pause_report(
    h: &Harness,
    server: &TestServer,
    folder: &std::path::Path,
) -> TestResult<DownloadSummary> {
    let row = h
        .add_with(server.url("report.bin"), |r| {
            r.folder = Some(folder.to_string_lossy().into_owned());
        })
        .await?;
    h.wait_for(row.id, "some report bytes", |r| r.done > 0)
        .await;
    h.manager.pause(row.id)?;
    Ok(h.wait_status(row.id, DownloadStatus::Paused).await)
}

/// Current versions save the keep-both choice on Retry; older versions could already have
/// queued the same row without recording a replacement decision.
fn use_old_queued_retry_record(h: &Harness, id: DownloadId) -> TestResult {
    let db = h
        .root
        .path()
        .join("data")
        .join(wirecatch_store::DATABASE_FILE);
    let updated = rusqlite::Connection::open(db)?.execute(
        "UPDATE downloads SET answers = json_set(answers, '$.on_existing', NULL)
         WHERE id = ?1 AND json_extract(answers, '$.on_existing') = 'keep_both'",
        [id.0],
    )?;
    assert_eq!(
        updated, 1,
        "Retry must save that it no longer owns the old name"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guessed_and_cancelled_rows_do_not_delete_another_transfers_checkpoint() -> TestResult {
    let mut owner = Harness::new().await?;
    let folder = owner.root.path().join("shared-files");
    let first = held_server(512 * KIB, 64 * KIB).await?;
    let earlier = pause_report(&owner, &first, &folder).await?;
    let [part, state] = partial_files(&earlier.path);
    let checkpoint = |phase: &str| {
        let read = |path: &std::path::Path| {
            std::fs::read(path).unwrap_or_else(|e| panic!("{phase}: {}: {e}", path.display()))
        };
        (read(&part), read(&state))
    };
    let original = checkpoint("after the owner paused");
    let later = held_server(768 * KIB, 64 * KIB).await?;

    for cancel in [false, true] {
        let h = Harness::new().await?;
        let other = h
            .add_with(later.url("report.bin"), |r| {
                r.folder = Some(folder.to_string_lossy().into_owned());
                r.start = false;
            })
            .await?;
        assert_eq!(other.path, earlier.path);
        if cancel {
            h.manager.cancel(other.id)?;
        } else {
            h.manager.remove(&[other.id], RemoveFiles::Keep).await?;
        }
        h.shutdown().await;
        assert_eq!(
            checkpoint(if cancel {
                "after cancel"
            } else {
                "after remove"
            }),
            original
        );
    }
    assert!(later.stats.seen().is_empty());

    owner.manager.set_queue_paused(earlier.queue, true)?;
    owner.manager.cancel(earlier.id)?;
    owner.shutdown().await;
    assert!(
        !part.exists() && !state.exists(),
        "the owner's cancellation must clean its files"
    );

    let mut h = Harness::new().await?;
    let other = pause_report(&h, &later, &folder).await?;
    assert_eq!(other.path, earlier.path);
    let kept = checkpoint("after the later transfer paused");
    owner.reopen().await?;
    owner.manager.retry(earlier.id)?;
    owner.shutdown().await;
    assert_eq!(
        checkpoint("after the cancelled row was queued again"),
        kept,
        "retrying before a new run has nothing to delete"
    );

    use_old_queued_retry_record(&owner, earlier.id)?;
    owner.reopen().await?;
    first.release_bodies();
    owner.manager.set_queue_paused(earlier.queue, false)?;
    let retried = owner
        .wait_status(earlier.id, DownloadStatus::Completed)
        .await;
    assert_eq!(
        std::path::Path::new(&retried.path),
        folder.join("report (1).bin")
    );
    assert_eq!(std::fs::read(retried.path)?, first.data);
    assert_eq!(checkpoint("after the retry completed"), kept);

    h.restart().await?;
    later.release_bodies();
    h.manager.resume(other.id)?;
    let resumed = h.wait_status(other.id, DownloadStatus::Completed).await;
    assert_eq!(resumed.path, other.path);
    assert_eq!(std::fs::read(resumed.path)?, later.data);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_an_unfinished_download_never_deletes_someone_elses_file() -> TestResult {
    let h = Harness::new().await?;
    let server = held_server(512 * KIB, 64 * KIB).await?;
    let row = pause_report(&h, &server, &h.root.path().join("files")).await?;
    // The user saved a file of the same name there meanwhile.
    let path = std::path::Path::new(&row.path);
    std::fs::write(path, b"not ours")?;
    let [part, _] = partial_files(&row.path);
    assert!(part.is_file());

    h.manager
        .remove(&[row.id], RemoveFiles::Delete)
        .await
        .unwrap();
    assert!(exists(path), "an unrelated file was deleted");
    assert!(!exists(&part));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_an_unfinished_download_leaves_a_folder_named_like_its_part_file() -> TestResult {
    let h = Harness::new().await?;
    let server = held_server(512 * KIB, 64 * KIB).await?;
    let row = pause_report(&h, &server, &h.root.path().join("files")).await?;
    let [part, _] = partial_files(&row.path);
    std::fs::remove_file(&part)?;
    std::fs::create_dir(&part)?;
    std::fs::write(part.join("thesis.docx"), b"their work")?;

    h.manager.remove(&[row.id], RemoveFiles::Delete).await?;

    assert!(part.join("thesis.docx").exists(), "the folder was deleted");
    Ok(())
}

/// A download window cancels by removing without the file, so a download that finished before
/// the window heard keeps its file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_a_finished_download_without_its_file_keeps_the_file() -> TestResult {
    let server = fast_server(8 * KIB).await?;
    let h = Harness::new().await?;
    let row = h.add(&server.url("keep.bin")).await?;
    let row = h.wait_status(row.id, DownloadStatus::Completed).await;

    h.manager
        .remove(&[row.id], RemoveFiles::Keep)
        .await
        .unwrap();
    assert!(exists(&row.path), "the finished file was deleted");
    assert_eq!(
        h.manager.list_downloads(),
        [] as [wirecatch_protocol::app::DownloadSummary; 0]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_waiting_download_can_be_cancelled_and_removed() -> TestResult {
    let h = Harness::new().await?;
    let row = h
        .add_with("https://example.com/later.bin", |r| r.start = false)
        .await?;
    h.manager.cancel(row.id).unwrap();
    assert_eq!(h.row(row.id).status, DownloadStatus::Cancelled);
    h.manager
        .remove(&[row.id], RemoveFiles::Keep)
        .await
        .unwrap();
    assert_eq!(
        h.manager.list_downloads(),
        [] as [wirecatch_protocol::app::DownloadSummary; 0]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remove_stops_and_cleans_up() -> TestResult {
    let slow = held_server(512 * KIB, 64 * KIB).await?;
    let fast = fast_server(8 * KIB).await?;
    let h = Harness::new().await?;
    let mut events = h.manager.subscribe();

    let finished = h.add(&fast.url("keep.bin")).await?;
    let finished = h.wait_status(finished.id, DownloadStatus::Completed).await;
    let running = h.add(&slow.url("drop.bin")).await?;
    h.wait_for(running.id, "progress", |r| r.done > 0).await;

    h.manager
        .remove(&[running.id, DownloadId(999)], RemoveFiles::Keep)
        .await
        .unwrap();
    assert!(partial_files(&running.path).iter().all(|p| !exists(p)));
    assert!(
        partial_files(&running.path).iter().all(|p| !took(p)),
        "a partial file went to the trash"
    );
    h.manager
        .remove(&[finished.id], RemoveFiles::Delete)
        .await
        .unwrap();
    assert!(!exists(&finished.path));
    assert!(
        took(std::path::Path::new(&finished.path)),
        "the finished file was not moved to the trash"
    );
    assert_eq!(
        h.manager.list_downloads(),
        [] as [wirecatch_protocol::app::DownloadSummary; 0]
    );

    let mut removed = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let UiEvent::DownloadsRemoved(ids) = event {
            removed.extend(ids);
        }
    }
    assert_eq!(removed, vec![running.id, finished.id]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn names_are_unique_and_folders_follow_categories() -> TestResult {
    let h = Harness::new().await?;
    let paused = |r: &mut wirecatch_protocol::app::AddRequest| r.start = false;
    let first = h
        .add_with("https://example.com/a/clip.MP4?x=1", paused)
        .await?;
    let second = h.add_with("https://example.com/b/clip.MP4", paused).await?;
    let videos = h.folders.downloads.join("Video");
    assert_eq!(std::path::Path::new(&first.path), videos.join("clip.MP4"));
    assert_eq!(
        std::path::Path::new(&second.path),
        videos.join("clip (1).MP4")
    );
    assert_eq!(second.file_name, "clip (1).MP4");

    let renamed = h
        .add_with("https://example.com/dl?id=3", |r| {
            r.start = false;
            r.file_name = Some("disk.iso".into());
        })
        .await?;
    assert_eq!(
        std::path::Path::new(&renamed.path),
        h.folders.downloads.join("Compressed").join("disk.iso")
    );

    let err = h
        .manager
        .add_download(wirecatch_protocol::app::AddRequest {
            url: "sftp://example.com/x".into(),
            queue: None,
            folder: None,
            file_name: None,
            start: true,
        })
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::InvalidUrl(_)));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_that_cannot_be_created_asks_for_another() -> TestResult {
    let server = fast_server(1024).await?;
    let h = Harness::new().await?;
    let blocker = h.root.path().join("not-a-folder");
    std::fs::write(&blocker, b"x").unwrap();
    let folder = blocker.join("sub").to_string_lossy().into_owned();
    let row = h
        .add_with(&server.url("f.bin"), |r| r.folder = Some(folder))
        .await?;
    let failed = h.wait_status(row.id, DownloadStatus::Failed).await;
    assert_eq!(failed.error.unwrap().fix, Some(FixAction::ChooseFolder));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn downloads_move_between_queues_and_keep_their_order() -> TestResult {
    let h = Harness::new().await?;
    let paused = |r: &mut wirecatch_protocol::app::AddRequest| r.start = false;
    let a = h.add_with("https://example.com/a.bin", paused).await?.id;
    let b = h.add_with("https://example.com/b.bin", paused).await?.id;
    let c = h.add_with("https://example.com/c.bin", paused).await?.id;
    let order = || {
        h.manager
            .list_downloads()
            .iter()
            .map(|r| (r.id, r.queue))
            .collect::<Vec<_>>()
    };

    h.manager.reorder(DEFAULT_QUEUE_ID, &[c, a, b]).unwrap();
    let main = DEFAULT_QUEUE_ID;
    assert_eq!(order(), vec![(c, main), (a, main), (b, main)]);
    assert!(h.manager.reorder(DEFAULT_QUEUE_ID, &[a, a]).is_err());

    let later = h
        .manager
        .create_queue(QueueSettings::new("Later"))
        .unwrap()
        .id;
    h.manager.move_to_queue(&[a], later).unwrap();
    assert_eq!(order(), vec![(c, main), (b, main), (a, later)]);
    assert!(h.manager.reorder(DEFAULT_QUEUE_ID, &[a, b]).is_err());

    assert!(matches!(
        h.manager.create_queue(QueueSettings::new("later")),
        Err(CoreError::Invalid(_))
    ));
    assert!(matches!(
        h.manager.delete_queue(DEFAULT_QUEUE_ID),
        Err(CoreError::DefaultQueue)
    ));
    h.manager.delete_queue(later).unwrap();
    assert_eq!(order(), vec![(c, main), (b, main), (a, main)]);
    assert_eq!(h.manager.list_queues().len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn moving_downloads_keeps_completed_files_in_their_original_queue() -> TestResult {
    let h = Harness::new().await?;
    let server = fast_server(KIB).await?;
    let finished = h.add(server.url("finished.bin")).await?;
    let finished = h.wait_status(finished.id, DownloadStatus::Completed).await;
    let paused = h
        .add_with(server.url("paused.bin"), |r| r.start = false)
        .await?;
    let later = h.manager.create_queue(QueueSettings::new("Later"))?.id;

    h.manager.move_to_queue(&[finished.id, paused.id], later)?;

    let after = h.row(finished.id);
    assert_eq!(
        (after.queue, after.queue_reason),
        (finished.queue, finished.queue_reason)
    );
    assert_eq!(h.row(paused.id).queue, later);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_download_moves_folder_and_continues() -> TestResult {
    let len = 512 * KIB;
    let server = held_server(len, 64 * KIB).await?;
    let h = Harness::new().await?;
    let row = h.add(&server.url("big.bin")).await?;
    h.wait_for(row.id, "a good part downloaded", |r| r.done >= 64 * KIB)
        .await;

    let elsewhere = h.root.path().join("elsewhere");
    h.manager
        .set_download_folder(row.id, &elsewhere.to_string_lossy())
        .await
        .unwrap();
    let kept = h.row(row.id).done;
    assert!(kept >= 64 * KIB);
    // Running again in the new folder, counting from what was kept, not from zero.
    let resumed = h
        .wait_for(row.id, "running again", |r| {
            r.status == DownloadStatus::Downloading
        })
        .await;
    assert!(
        resumed.done >= kept,
        "{} < {kept}: it started over",
        resumed.done
    );
    assert_eq!(
        std::path::Path::new(&resumed.path),
        elsewhere.join("big.bin")
    );

    server.release_bodies();
    let done = h.wait_status(row.id, DownloadStatus::Completed).await;
    assert_eq!(std::fs::read(&done.path).unwrap(), server.data);
    assert_eq!(done.total, Some(len));
    assert!(!exists(&row.path) && partial_files(&row.path).iter().all(|p| !exists(p)));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_file_moves_and_keeps_clear_of_existing_names() -> TestResult {
    let server = fast_server(4 * KIB).await?;
    let h = Harness::new().await?;
    let row = h.add(&server.url("report.pdf")).await?;
    h.wait_status(row.id, DownloadStatus::Completed).await;
    let elsewhere = h.root.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("report.pdf"), b"someone else's").unwrap();

    h.manager
        .set_download_folder(row.id, &elsewhere.to_string_lossy())
        .await
        .unwrap();
    let moved = h.row(row.id);
    assert_eq!(moved.file_name, "report (1).pdf");
    assert_eq!(std::fs::read(&moved.path).unwrap(), server.data);
    assert!(!exists(&row.path));
    assert_eq!(
        std::fs::read(elsewhere.join("report.pdf")).unwrap(),
        b"someone else's"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn choosing_a_new_folder_fixes_a_folder_error() -> TestResult {
    let server = fast_server(1024).await?;
    let h = Harness::new().await?;
    let blocker = h.root.path().join("not-a-folder");
    std::fs::write(&blocker, b"x").unwrap();
    let folder = blocker.join("sub").to_string_lossy().into_owned();
    let row = h
        .add_with(&server.url("f.bin"), |r| r.folder = Some(folder))
        .await?;
    let failed = h.wait_status(row.id, DownloadStatus::Failed).await;
    assert_eq!(failed.error.unwrap().fix, Some(FixAction::ChooseFolder));

    // Folders that cannot be used are refused in plain words.
    let err = h
        .manager
        .set_download_folder(row.id, "relative/folder")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not a full folder path"), "{err}");
    let err = h
        .manager
        .set_download_folder(row.id, &blocker.to_string_lossy())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Could not use"), "{err}");

    h.manager
        .set_download_folder(row.id, "{Downloads}/Fixed")
        .await
        .unwrap();
    let done = h.wait_status(row.id, DownloadStatus::Completed).await;
    assert_eq!(
        std::path::Path::new(&done.path),
        h.folders.downloads.join("Fixed").join("f.bin")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_list_is_grouped_by_queue_in_line_order() -> TestResult {
    let h = Harness::new().await?;
    let later = h
        .manager
        .create_queue(QueueSettings::new("Later"))
        .unwrap()
        .id;
    let main = DEFAULT_QUEUE_ID;
    let mut add = Vec::new();
    // Added alternately, so neither id nor time order matches the expected order.
    for (name, queue) in [("a1", main), ("b1", later), ("a2", main), ("b2", later)] {
        let row = h
            .add_with(&format!("https://example.com/{name}.bin"), |r| {
                r.start = false;
                r.queue = Some(queue);
            })
            .await?;
        add.push(row.id);
    }
    let [a1, b1, a2, b2] = add[..] else {
        unreachable!()
    };
    let ids = || -> Vec<DownloadId> { h.manager.list_downloads().iter().map(|r| r.id).collect() };
    assert_eq!(ids(), vec![a1, a2, b1, b2]);
    h.manager.reorder(later, &[b2, b1]).unwrap();
    h.manager.reorder(main, &[a2, a1]).unwrap();
    assert_eq!(ids(), vec![a2, a1, b2, b1]);
    let queues: Vec<_> = h.manager.list_queues().iter().map(|q| q.id).collect();
    assert_eq!(queues, vec![main, later]);
    h.manager.delete_queue(later).unwrap();
    assert_eq!(ids(), vec![a2, a1, b2, b1]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pause_all_and_resume_all() -> TestResult {
    let first = held_server(256 * KIB, 64 * KIB).await?;
    let second = held_server(256 * KIB, 64 * KIB).await?;
    let h = Harness::new().await?;
    let a = h.add(&first.url("a.bin")).await?.id;
    let b = h.add(&second.url("b.bin")).await?.id;
    h.wait_for(a, "running", |r| r.done > 0).await;

    h.manager.pause_all().unwrap();
    h.wait_status(a, DownloadStatus::Paused).await;
    h.wait_status(b, DownloadStatus::Paused).await;

    first.release_bodies();
    second.release_bodies();
    h.manager.resume_all().unwrap();
    h.wait_status(a, DownloadStatus::Completed).await;
    h.wait_status(b, DownloadStatus::Completed).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_download_can_be_read_by_its_id() -> TestResult {
    let server = fast_server(1024).await?;
    let h = Harness::new().await?;
    let row = h.add(&server.url("one.bin")).await?;
    let done = h.wait_status(row.id, DownloadStatus::Completed).await;
    assert_eq!(h.manager.get_download(row.id).unwrap(), done);
    assert!(matches!(
        h.manager.get_download(DownloadId(999)),
        Err(CoreError::DownloadNotFound(_))
    ));
    Ok(())
}

/// Files downloaded with Wirecatch carry the Mark of the Web, as a browser's do,
/// so SmartScreen and Office Protected View still look at them.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_download_is_marked_as_from_the_internet() -> TestResult {
    let server = fast_server(1024).await?;
    let h = Harness::new().await?;
    let url = server
        .url("setup.exe")
        .as_str()
        .replace("http://", "http://user:pw@");
    let row = h.add(&url).await?;
    let done = h.wait_status(row.id, DownloadStatus::Completed).await;
    let stream = format!("{}:Zone.Identifier", done.path);
    let text = wait_until("the mark is written", || {
        std::fs::read_to_string(&stream).ok()
    })
    .await;
    let host = server.url("setup.exe");
    assert_eq!(
        text,
        format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={host}\r\n")
    );
    Ok(())
}

/// The part file is marked while the download runs, so the finished file has
/// the mark from the moment it is renamed into place.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_is_marked_before_it_is_finished() -> TestResult {
    let len = 256 * KIB;
    let server = held_server(len, 16 * KIB).await?;
    let h = Harness::new().await?;
    let row = h.add(&server.url("setup.exe?token=abc")).await?;
    let running = h
        .wait_for(row.id, "downloading", |r| r.done >= 16 * KIB)
        .await;
    let [part, _] = partial_files(&running.path);
    let stream = format!("{}:Zone.Identifier", part.display());
    let text = wait_until("the part file is marked", || {
        std::fs::read_to_string(&stream).ok()
    })
    .await;
    assert!(text.contains("HostUrl="), "{text}");
    assert!(!text.contains("token"), "{text}");
    Ok(())
}

/// A download added without a browser's user agent names the app and its version, never the
/// engine library's default.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_without_a_browser_agent_names_the_app() -> TestResult {
    let server = wirecatch_test_support::files::FileServer::start().await;
    server.put("plain.bin", b"plain".as_slice());
    let h = Harness::new().await?;
    let row = h.add(server.url("plain.bin")).await?;
    h.wait_status(row.id, DownloadStatus::Completed).await;
    let expected = format!(
        "{}/{}",
        wirecatch_product::PRODUCT_NAME,
        wirecatch_product::PRODUCT_VERSION
    );
    assert_ne!(
        expected,
        wirecatch_engine::DownloadOptions::default().user_agent,
        "the app's agent must not be the engine library's"
    );
    let seen = server.seen_at("plain.bin");
    assert!(!seen.is_empty());
    for request in seen {
        assert_eq!(
            request.headers.get("user-agent").unwrap(),
            expected.as_str()
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_a_finished_download_with_its_file_leaves_a_folder_at_that_path() -> TestResult {
    let server = fast_server(8 * KIB).await?;
    let h = Harness::new().await?;
    let row = h.add(&server.url("data")).await?;
    let row = h.wait_status(row.id, DownloadStatus::Completed).await;
    let path = std::path::PathBuf::from(&row.path);
    std::fs::rename(&path, path.with_file_name("moved.zip"))?;
    std::fs::create_dir(&path)?;
    std::fs::write(path.join("thesis.docx"), b"their work")?;

    h.manager.remove(&[row.id], RemoveFiles::Delete).await?;

    assert!(path.join("thesis.docx").exists(), "the folder was deleted");
    Ok(())
}
