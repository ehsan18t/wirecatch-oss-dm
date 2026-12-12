//! Acceptance 2 and 4: concurrency limits per queue and overall, and speed limits
//! per queue and overall, including changes while downloading.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tokio::sync::broadcast::error::RecvError;
use wirecatch_core::PROGRESS_TICK;
use wirecatch_protocol::app::{DownloadStatus, QueueSettings, Setting, UiEvent};
use wirecatch_settings::DEFAULT_QUEUE_ID;

use crate::common::{
    Harness, PATIENCE, TestResult, fast_server, held_server, is_running, throttled_server, tune,
};
use wirecatch_engine::units::{KIB, MIB};

fn set_queue(
    h: &Harness,
    id: wirecatch_protocol::QueueId,
    change: impl FnOnce(&mut QueueSettings),
) -> TestResult {
    let mut queue = h
        .manager
        .list_queues()
        .into_iter()
        .find(|q| q.id == id)
        .ok_or("no such queue")?;
    change(&mut queue.settings);
    h.manager.update_queue(id, queue.settings)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_and_global_concurrency_limits_hold() -> TestResult {
    let h = Harness::new().await?;
    tune(&h.manager, |s| s.max_concurrent_downloads = 3)?;
    set_queue(&h, DEFAULT_QUEUE_ID, |q| q.max_concurrent = Setting::Own(1))?;
    let second = h
        .manager
        .create_queue(QueueSettings::new("Second"))
        .unwrap();
    set_queue(&h, second.id, |q| q.max_concurrent = Setting::Own(3))?;
    let limits = HashMap::from([(DEFAULT_QUEUE_ID, 1), (second.id, 3)]);
    let server = held_server(64 * KIB, 0).await?;

    let mut events = h.manager.subscribe();
    let mut ids = Vec::new();
    for i in 0..4 {
        ids.push(h.add(&server.url(&format!("a{i}.bin"))).await?.id);
        let queue = Some(second.id);
        ids.push(
            h.add_with(&server.url(&format!("b{i}.bin")), |r| r.queue = queue)
                .await?
                .id,
        );
    }

    // Check the limits every time something changes, until everything is done.
    let mut peak = 0;
    loop {
        let rows = h.manager.list_downloads();
        let mut per_queue: HashMap<_, u32> = HashMap::new();
        for row in rows.iter().filter(|r| is_running(r)) {
            *per_queue.entry(row.queue).or_default() += 1;
        }
        for (queue, running) in &per_queue {
            assert!(running <= &limits[queue], "queue {queue:?} runs {running}");
        }
        let total: u32 = per_queue.values().sum();
        assert!(total <= 3, "{total} downloads run at once");
        // Only while they are held: a client that has every byte moves on before the server counts its answer as finished.
        if total == 3 && peak < 3 {
            assert!(server.stats.max_concurrent.load(Ordering::SeqCst) <= 3);
            server.release_bodies();
        }
        peak = peak.max(total);
        if rows.iter().all(|r| r.status == DownloadStatus::Completed) {
            break;
        }
        let event = tokio::time::timeout(crate::common::PATIENCE, events.recv())
            .await
            .expect("downloads stopped making progress");
        // A lagged receiver is fine here: the next loop reads the full list anyway.
        assert!(
            !matches!(event, Err(RecvError::Closed)),
            "the manager stopped sending events"
        );
    }
    assert_eq!(peak, 3, "the global limit was never reached");
    assert_eq!(server.stats.requests.load(Ordering::SeqCst), ids.len());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queues_take_turns_as_a_single_slot_reopens() -> TestResult {
    let h = Harness::new().await?;
    tune(&h.manager, |s| s.max_concurrent_downloads = 1)?;
    let second = h.manager.create_queue(QueueSettings::new("Second"))?.id;
    let server = held_server(KIB, 0).await?;

    for (file, queue) in [
        ("a1.bin", DEFAULT_QUEUE_ID),
        ("a2.bin", DEFAULT_QUEUE_ID),
        ("a3.bin", DEFAULT_QUEUE_ID),
        ("b1.bin", second),
        ("b2.bin", second),
    ] {
        h.add_with(server.url(file), |r| r.queue = Some(queue))
            .await?;
    }
    // All five are now in line, and only the first can have started.
    server.release_bodies();
    for row in h.manager.list_downloads() {
        h.wait_status(row.id, DownloadStatus::Completed).await;
    }
    let paths: Vec<_> = server.stats.seen().into_iter().map(|r| r.path).collect();
    assert_eq!(
        paths,
        ["/a1.bin", "/b1.bin", "/a2.bin", "/b2.bin", "/a3.bin"]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lowering_a_limit_sends_extra_downloads_back_in_line() -> TestResult {
    let server = held_server(256 * KIB, 0).await?;
    let h = Harness::new().await?;
    let a = h.add(&server.url("a.bin")).await?;
    let b = h.add(&server.url("b.bin")).await?;
    h.wait_for(b.id, "both running", |r| {
        is_running(r) && is_running(&h.row(a.id))
    })
    .await;

    tune(&h.manager, |s| s.max_concurrent_downloads = 1)?;
    h.wait_status(b.id, DownloadStatus::Queued).await;
    assert!(is_running(&h.row(a.id)));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_released_by_an_import_uses_the_imported_connection_limit() -> TestResult {
    let h = Harness::new().await?;
    let file = h.root.path().join("profile.json");
    tune(&h.manager, |s| {
        s.max_concurrent_downloads = 2;
        s.connections_per_download = 1;
    })?;
    set_queue(&h, DEFAULT_QUEUE_ID, |q| q.max_concurrent = Setting::Own(2))?;
    h.manager.export_settings(&file).await?;

    set_queue(&h, DEFAULT_QUEUE_ID, |q| q.max_concurrent = Setting::Own(1))?;
    tune(&h.manager, |s| s.connections_per_download = 4)?;
    let held = held_server(256 * KIB, 64 * KIB).await?;
    let first = h.add(held.url("first.bin")).await?;
    h.wait_for(first.id, "first download in progress", |r| r.done > 0)
        .await;
    // Large enough for the old limit to split it across several requests.
    let server = fast_server(8 * MIB).await?;
    let next = h.add(server.url("next.bin")).await?;
    assert_eq!(next.status, DownloadStatus::Queued);

    h.manager.import_settings(&file).await?;
    h.wait_status(next.id, DownloadStatus::Completed).await;
    assert!(is_running(&h.row(first.id)));
    held.release_bodies();
    h.wait_status(first.id, DownloadStatus::Completed).await;
    assert_eq!(server.stats.seen().len(), 1);
    Ok(())
}

/// Times one 128 KiB download under the given queue and global limits.
async fn time_download(queue_limit: u64, global_limit: u64) -> TestResult<Duration> {
    let server = fast_server(128 * KIB).await?;
    let h = Harness::new().await?;
    tune(&h.manager, |s| s.global_speed_limit = Some(global_limit))?;
    set_queue(&h, DEFAULT_QUEUE_ID, |q| {
        q.speed_limit = Setting::Own(queue_limit);
    })?;
    let start = Instant::now();
    let row = h.add(&server.url("f.bin")).await?;
    h.wait_status(row.id, DownloadStatus::Completed).await;
    Ok(start.elapsed())
}

// 128 KiB at 64 KiB/s takes 2 s, less the limiter's 16 KiB burst allowance;
// the looser limit alone would take 1 s. Only this lower bound is checked: a
// busy machine makes any download slower, never a limited one faster.
const SLOWEST_FAIR: Duration = Duration::from_millis(1600);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_obeys_a_stricter_queue_limit() -> TestResult {
    let took = time_download(64 * KIB, 128 * KIB).await?;
    assert!(took >= SLOWEST_FAIR, "took {took:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_obeys_a_stricter_global_limit() -> TestResult {
    let took = time_download(128 * KIB, 64 * KIB).await?;
    assert!(took >= SLOWEST_FAIR, "took {took:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn limit_changes_apply_to_running_downloads() -> TestResult {
    let server = fast_server(512 * KIB).await?;
    let h = Harness::new().await?;
    set_queue(&h, DEFAULT_QUEUE_ID, |q| {
        q.speed_limit = Setting::Own(2 * KIB);
    })?;
    let row = h.add(&server.url("f.bin")).await?;
    h.wait_for(row.id, "progress", |r| r.done > 0).await;

    // At 2 KiB/s this would take over four minutes, longer than the wait below
    // allows; lifting the limit finishes it now.
    set_queue(&h, DEFAULT_QUEUE_ID, |q| q.speed_limit = Setting::Global)?;
    h.wait_status(row.id, DownloadStatus::Completed).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn progress_events_are_batched() -> TestResult {
    // At 64 KiB/s a connection, 1 MiB lasts longer than the batches the test waits for, however busy the machine.
    let server = throttled_server(1024 * KIB, 64 * KIB).await?;
    let h = Harness::new().await?;
    let mut events = h.manager.subscribe();
    let start = Instant::now();
    let row = h.add(&server.url("f.bin")).await?;

    let mut batches = 0u32;
    let mut progress = Vec::new();
    let mut speed = 0;
    while progress.len() < 5 || speed == 0 {
        let event = tokio::time::timeout(PATIENCE, events.recv()).await?;
        let Ok(UiEvent::DownloadsChanged(rows)) = event else {
            continue;
        };
        batches += 1;
        for r in rows.iter().filter(|r| r.id == row.id && r.done > 0) {
            assert_ne!(
                r.status,
                DownloadStatus::Completed,
                "finished before five batches"
            );
            progress.push(r.done);
            speed = speed.max(r.speed);
        }
    }
    // One event per tick at most: a slow machine sends fewer, never more.
    let ticks = start.elapsed().as_millis() / PROGRESS_TICK.as_millis() + 1;
    assert!(
        u128::from(batches) <= ticks,
        "{batches} batches in {ticks} ticks"
    );
    assert!(progress.is_sorted(), "progress went back: {progress:?}");
    Ok(())
}
