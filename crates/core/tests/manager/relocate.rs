//! Changing the destination of a download that has no files of its own.

use std::path::Path;

use wirecatch_engine::units::KIB;
use wirecatch_protocol::app::{DownloadStatus, DownloadSummary};

use crate::common::{Harness, TestResult, TestServer, held_server, partial_files};

async fn pause_report(
    h: &Harness,
    source: &TestServer,
    shared: &Path,
) -> TestResult<DownloadSummary> {
    let row = h
        .add_with(source.url("report.bin"), |request| {
            request.folder = Some(shared.to_string_lossy().into_owned());
        })
        .await?;
    h.wait_for(row.id, "some saved bytes", |r| r.done > 0).await;
    h.manager.pause(row.id)?;
    Ok(h.wait_status(row.id, DownloadStatus::Paused).await)
}

/// A folder change before writing changes the plan, not the checkpoint another library left there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changing_a_folder_without_owned_files_leaves_another_transfers_checkpoint() -> TestResult {
    let mut mover = Harness::new().await?;
    let shared = mover.root.path().join("shared");
    let chosen = mover.root.path().join("chosen");
    let old = held_server(256 * KIB, 64 * KIB).await?;
    let cancelled = pause_report(&mover, &old, &shared).await?;
    mover.manager.cancel(cancelled.id)?;
    mover.shutdown().await;
    let [part, state] = partial_files(&cancelled.path);
    assert!(!part.exists() && !state.exists());

    let owner = Harness::new().await?;
    let source = held_server(512 * KIB, 64 * KIB).await?;
    let paused = pause_report(&owner, &source, &shared).await?;
    owner.shutdown().await;
    let original = (std::fs::read(&part)?, std::fs::read(&state)?);
    mover.reopen().await?;
    for (was_cancelled, name) in [(true, "report.bin"), (false, "report (1).bin")] {
        let row = if was_cancelled {
            mover.row(cancelled.id)
        } else {
            mover
                .add_with(old.url("next/report.bin"), |request| {
                    request.start = false;
                    request.folder = Some(shared.to_string_lossy().into_owned());
                })
                .await?
        };
        assert_eq!(row.path, paused.path);
        mover
            .manager
            .set_download_folder(row.id, &chosen.to_string_lossy())
            .await?;
        mover.restart().await?;
        let moved = mover.row(row.id);
        assert_eq!(Path::new(&moved.path), chosen.join(name));
        assert_eq!(moved.status, row.status);
        assert!(partial_files(&moved.path).iter().all(|file| !file.exists()));
        assert_eq!((std::fs::read(&part)?, std::fs::read(&state)?), original);
    }
    assert!(old.seen_at("next/report.bin").is_empty());
    Ok(())
}
