//! Downloads over HTTP through the public `download()` API, against the local test server: parallel connections, resuming, retries, naming and where the file goes.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wirecatch_engine::units::{KIB, KIB_USIZE, MIB, MIB_USIZE};
use wirecatch_engine::{
    Backoff, CancellationToken, DownloadRequest, Error, ExistingFile, Outcome, PathRejected,
    PrivateNetwork, Progress, RemoteFile, download,
};
use wirecatch_test_support::files::FileServer;
use wirecatch_test_support::http::{Busy, Config, TestServer};
use wirecatch_test_support::resume::{SavedRun, asked_again, kept_ranges, write_resume_file};
use wirecatch_test_support::{PATIENCE, QUIET, TestResult, files_in, private_dir, test_data};

mod common;
use common::{request, run};

/// Starts a download, waits until `at_least` bytes arrived, then cancels it.
async fn pause_midway(req: DownloadRequest, at_least: u64) -> TestResult<Outcome> {
    let progress = Arc::new(Progress::default());
    let cancel = CancellationToken::new();
    let task = tokio::spawn(download(req, progress.clone(), cancel.clone()));
    reach(&progress, at_least, &task).await;
    cancel.cancel();
    Ok(task.await??)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_download_is_byte_identical() {
    let server = TestServer::start(
        test_data(8 * MIB_USIZE + 12_345),
        Config {
            ranges: true,
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("parallel").unwrap();

    let outcome = server
        .hold_until_joined(
            "files/big.bin",
            2,
            Box::pin(run(request(&server, "files/big.bin", &dir, 8))),
        )
        .await
        .unwrap();

    let Outcome::Completed {
        path,
        bytes,
        resumed_from,
        ..
    } = outcome
    else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(path, dir.join("big.bin"));
    assert_eq!(bytes, server.data.len() as u64);
    assert_eq!(resumed_from, 0);
    assert_eq!(std::fs::read(&path).unwrap(), server.data);
    assert!(
        server.stats.max_concurrent.load(Ordering::SeqCst) > 1,
        "expected parallel connections"
    );
    assert_eq!(
        files_in(&dir),
        vec!["big.bin"],
        "part and state files must be gone"
    );
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn falls_back_to_one_connection_without_range_support() {
    let server = TestServer::start(test_data(3 * MIB_USIZE), Config::default()).await;
    let dir = private_dir("norange").unwrap();

    let outcome = run(request(&server, "plain.bin", &dir, 8)).await.unwrap();

    let Outcome::Completed { path, .. } = outcome else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(std::fs::read(path).unwrap(), server.data);
    assert_eq!(server.stats.max_concurrent.load(Ordering::SeqCst), 1);
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unknown_length_download_completes() {
    let server = TestServer::start(
        test_data(MIB_USIZE + 7),
        Config {
            omit_length: true,
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("unknown").unwrap();

    let outcome = run(request(&server, "stream.bin", &dir, 8)).await.unwrap();

    let Outcome::Completed { path, bytes, .. } = outcome else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(bytes, server.data.len() as u64);
    assert_eq!(std::fs::read(path).unwrap(), server.data);
    dir.remove().unwrap();
}

/// Starts a download from a server that holds its answer's body, and pauses it once the server has answered.
async fn pause_once_answered(config: Config, name: &str) -> TestResult<(Outcome, Arc<Progress>)> {
    let server = TestServer::start(
        test_data(MIB_USIZE),
        Config {
            hold_bodies_from: Some(0),
            ..config
        },
    )
    .await;
    let dir = private_dir(name)?;
    let progress = Arc::new(Progress::default());
    let cancel = CancellationToken::new();
    let task = tokio::spawn(download(
        request(&server, name, &dir, 1),
        progress.clone(),
        cancel.clone(),
    ));
    tokio::time::timeout(PATIENCE, async {
        while progress.file_name().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    cancel.cancel();
    let outcome = task.await??;
    dir.remove()?;
    Ok((outcome, progress))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pause_says_whether_the_next_run_continues() {
    let len = MIB_USIZE as u64;
    for (name, ranges, omit_length, remaining, can_continue) in [
        ("ranged", true, false, Some(len), true),
        ("no-ranges", false, false, Some(len), false),
        ("no-size", false, true, None, false),
    ] {
        let config = Config {
            ranges,
            omit_length,
            ..Default::default()
        };
        let (outcome, progress) = pause_once_answered(config, name).await.unwrap();
        let Outcome::Paused {
            remaining: left,
            can_continue: continues,
            ..
        } = outcome
        else {
            panic!("{name}: not paused: {outcome:?}")
        };
        assert_eq!(left, remaining, "{name}");
        assert_eq!(continues, can_continue, "{name}");
        assert_eq!(progress.can_continue(), can_continue, "{name}");
        assert_eq!(progress.file_name().as_deref(), Some(name), "{name}");
        assert_eq!(progress.total(), remaining, "{name}");
    }
}

/// What a run of `url` on a server without ranges saves once it has all of a file of `total` bytes.
fn complete_run(url: &str, total: usize) -> SavedRun<'_> {
    SavedRun {
        url,
        total: Some(total as u64),
        ranged: false,
        etag: None,
        last_modified: None,
        remaining: &[],
    }
}

/// Saves what `run` leaves when it could not rename its part file holding `data`.
fn left_complete(dir: &std::path::Path, run: &SavedRun<'_>, data: &[u8]) -> TestResult {
    std::fs::write(
        wirecatch_engine::naming::partial_path(&dir.join("f.bin"), wirecatch_engine::PART_EXT),
        data,
    )?;
    write_resume_file(
        &wirecatch_engine::naming::partial_path(&dir.join("f.bin"), wirecatch_engine::STATE_EXT),
        run,
    )?;
    Ok(())
}

/// Another link's complete part file is not this download's, even with the same size.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_links_complete_part_file_is_not_finished_as_this_download() {
    let server = TestServer::start(test_data(KIB_USIZE), Config::default()).await;
    let dir = private_dir("other-complete").unwrap();
    let path = dir.join("f.bin");
    let run_of_other = complete_run("https://other.example/f.bin", KIB_USIZE);
    left_complete(&dir, &run_of_other, &vec![0; KIB_USIZE]).unwrap();

    let mut req = request(&server, "f.bin", &dir, 1);
    req.exact_path = Some(path.clone());
    run(req).await.unwrap();

    assert_eq!(std::fs::read(&path).unwrap(), server.data);
    dir.remove().unwrap();
}

/// Data the caller vouches for finishes without a request, whatever the server would say.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn vouched_complete_data_finishes_without_the_server() {
    let server = TestServer::start(test_data(KIB_USIZE), Config::default()).await;
    let dir = private_dir("vouched-complete").unwrap();
    let path = dir.join("f.bin");
    let url = server.url("f.bin");
    left_complete(&dir, &complete_run(url.as_str(), KIB_USIZE), &server.data).unwrap();
    server.configure(|c| c.refuse_paths = vec![("/f.bin".into(), 500)]);

    let mut req = request(&server, "f.bin", &dir, 1);
    req.exact_path = Some(path.clone());
    req.data_complete = true;
    run(req).await.unwrap();

    assert_eq!(std::fs::read(&path).unwrap(), server.data);
    assert!(server.seen_at("/f.bin").is_empty(), "asked the server");
    dir.remove().unwrap();
}

/// Vouching covers only this link's whole data: another link's is downloaded over as usual.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn vouching_for_another_links_data_downloads_as_usual() {
    let server = TestServer::start(test_data(KIB_USIZE), Config::default()).await;
    let dir = private_dir("vouched-other").unwrap();
    let path = dir.join("f.bin");
    let run_of_other = complete_run("https://other.example/f.bin", KIB_USIZE);
    left_complete(&dir, &run_of_other, &vec![0; KIB_USIZE]).unwrap();

    let mut req = request(&server, "f.bin", &dir, 1);
    req.exact_path = Some(path.clone());
    req.data_complete = true;
    run(req).await.unwrap();

    assert_eq!(std::fs::read(&path).unwrap(), server.data);
    dir.remove().unwrap();
}

/// The server says the file is another now: what the earlier run kept is not it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_complete_part_file_of_a_changed_file_is_fetched_again() {
    let server = TestServer::start(test_data(KIB_USIZE), Config::default()).await;
    let dir = private_dir("changed-complete").unwrap();
    let path = dir.join("f.bin");
    let url = server.url("f.bin");
    let run_of_old = SavedRun {
        etag: Some("\"old\""),
        ..complete_run(url.as_str(), KIB_USIZE)
    };
    left_complete(&dir, &run_of_old, &vec![0; KIB_USIZE]).unwrap();

    let mut req = request(&server, "f.bin", &dir, 1);
    req.exact_path = Some(path.clone());
    run(req).await.unwrap();

    assert_eq!(std::fs::read(&path).unwrap(), server.data);
    dir.remove().unwrap();
}

/// The server takes no ranges and answers as before: nothing is fetched again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_complete_part_file_is_finished_when_the_server_answers_the_same() {
    let server = TestServer::start(
        test_data(KIB_USIZE),
        Config {
            hold_bodies_from: Some(0),
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("same-complete").unwrap();
    let path = dir.join("f.bin");
    let url = server.url("f.bin");
    let saved = complete_run(url.as_str(), server.data.len());
    left_complete(&dir, &saved, &server.data).unwrap();

    let mut req = request(&server, "f.bin", &dir, 1);
    req.exact_path = Some(path.clone());
    let outcome = run(req).await.unwrap();

    assert!(matches!(outcome, Outcome::Completed { .. }), "{outcome:?}");
    assert_eq!(std::fs::read(&path).unwrap(), server.data);
    assert_eq!(files_in(&dir), ["f.bin"]);
    dir.remove().unwrap();
}

/// The server now refuses the link, and that costs nothing: nothing is missing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_complete_part_file_is_finished_when_the_server_refuses() {
    let server = TestServer::start(test_data(KIB_USIZE), Config::default()).await;
    server.configure(|c| c.refuse_paths.push(("/f.bin".into(), 410)));
    let dir = private_dir("complete-part").unwrap();
    let path = dir.join("f.bin");
    let url = server.url("f.bin");
    let saved = complete_run(url.as_str(), server.data.len());
    left_complete(&dir, &saved, &server.data).unwrap();

    let mut req = request(&server, "f.bin", &dir, 1);
    req.exact_path = Some(path.clone());
    let outcome = run(req).await.unwrap();

    assert!(matches!(outcome, Outcome::Completed { .. }), "{outcome:?}");
    assert_eq!(std::fs::read(&path).unwrap(), server.data);
    assert_eq!(files_in(&dir), ["f.bin"]);
    dir.remove().unwrap();
}

/// A refused link finishes a complete part file, but never over a file the caller keeps.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_link_does_not_finish_over_a_file_that_is_kept() {
    let server = TestServer::start(test_data(KIB_USIZE), Config::default()).await;
    server.configure(|c| c.refuse_paths.push(("/f.bin".into(), 410)));
    let dir = private_dir("kept-complete").unwrap();
    let path = dir.join("f.bin");
    let url = server.url("f.bin");
    let saved = complete_run(url.as_str(), server.data.len());
    left_complete(&dir, &saved, &server.data).unwrap();
    std::fs::write(&path, b"theirs").unwrap();

    let mut req = request(&server, "f.bin", &dir, 1);
    req.exact_path = Some(path.clone());
    req.if_exists = ExistingFile::Refuse;
    let error = run(req).await.unwrap_err();

    assert!(
        matches!(&error, Error::TargetTaken { path: taken, .. } if *taken == path),
        "{error:?}"
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"theirs");
    assert_eq!(
        std::fs::read(wirecatch_engine::naming::partial_path(
            &dir.join("f.bin"),
            wirecatch_engine::PART_EXT
        ))
        .unwrap(),
        server.data
    );
    dir.remove().unwrap();
}

/// An answer that says nothing about the link ends the run, with the data kept for the next one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_complete_part_file_waits_when_the_server_cannot_answer() {
    let server = TestServer::start(test_data(KIB_USIZE), Config::default()).await;
    server.configure(|c| c.refuse_paths.push(("/f.bin".into(), 500)));
    let dir = private_dir("no-answer-complete").unwrap();
    let path = dir.join("f.bin");
    let url = server.url("f.bin");
    let saved = complete_run(url.as_str(), server.data.len());
    left_complete(&dir, &saved, &server.data).unwrap();

    let mut req = request(&server, "f.bin", &dir, 1);
    req.exact_path = Some(path.clone());
    req.options.max_retries = 0;
    let error = run(req.clone()).await.unwrap_err();
    assert!(
        matches!(error, Error::HttpStatus { status: 500, .. }),
        "{error:?}"
    );
    let (part, state) = wirecatch_engine::naming::part_paths(&dir.join("f.bin"));
    assert_eq!(
        files_in(&dir),
        wirecatch_test_support::names_of([part, state])
    );

    server.configure(|c| {
        c.refuse_paths.clear();
        c.hold_bodies_from = Some(0);
    });
    run(req).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), server.data);
    dir.remove().unwrap();
}

/// A resume file that lists nothing left says nothing about a part file when it holds no size.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_part_file_with_no_saved_size_is_not_finished() {
    let server = TestServer::start(test_data(KIB_USIZE), Config::default()).await;
    server.configure(|c| c.refuse_paths.push(("/f.bin".into(), 410)));
    let dir = private_dir("no-size-complete").unwrap();
    let url = server.url("f.bin");
    let saved = SavedRun {
        total: None,
        ..complete_run(url.as_str(), 0)
    };
    left_complete(&dir, &saved, b"cut").unwrap();

    let mut req = request(&server, "f.bin", &dir, 1);
    req.exact_path = Some(dir.join("f.bin"));
    let error = run(req).await.unwrap_err();
    assert!(
        matches!(error, Error::HttpStatus { status: 410, .. }),
        "{error:?}"
    );
    dir.remove().unwrap();
}

/// A server that gives no size: the length its whole answer came to is saved, so the next run finishes only a part file of that length.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_complete_part_file_of_unknown_size_is_finished_at_its_length() {
    let server = TestServer::start(
        test_data(KIB_USIZE),
        Config {
            omit_length: true,
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("unknown-size-complete").unwrap();
    let path = dir.join("f.bin");
    let part =
        wirecatch_engine::naming::partial_path(&dir.join("f.bin"), wirecatch_engine::PART_EXT);
    std::fs::write(&path, b"theirs").unwrap();
    let mut req = request(&server, "f.bin", &dir, 1);
    req.exact_path = Some(path.clone());
    req.if_exists = ExistingFile::Refuse;
    let error = run(req.clone()).await.unwrap_err();
    assert!(matches!(error, Error::TargetTaken { .. }), "{error:?}");
    std::fs::remove_file(&path).unwrap();
    server.configure(|c| c.refuse_paths.push(("/f.bin".into(), 410)));

    std::fs::write(&part, b"cut").unwrap();
    let error = run(req.clone()).await.unwrap_err();
    assert!(
        matches!(error, Error::HttpStatus { status: 410, .. }),
        "{error:?}"
    );

    std::fs::write(&part, &server.data).unwrap();
    run(req).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), server.data);
    dir.remove().unwrap();
}

/// A run into a folder or through a resolver learns its path from the answer: on a server without ranges that answers the same, the data left by a failed rename is finished, not fetched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_complete_part_file_is_found_by_a_run_that_learns_its_path() {
    let server = TestServer::start(
        test_data(KIB_USIZE),
        Config {
            hold_bodies_from: Some(0),
            ..Default::default()
        },
    )
    .await;
    let url = server.url("f.bin");
    let saved = complete_run(url.as_str(), server.data.len());
    for resolved in [false, true] {
        let dir = private_dir("found-complete").unwrap();
        left_complete(&dir, &saved, &server.data).unwrap();
        let mut req = request(&server, "f.bin", &dir, 1);
        if resolved {
            let path = dir.join("f.bin");
            req.resolve_path = Some(Arc::new(move |_: &RemoteFile| Ok(path.clone())));
        }
        let outcome = run(req).await.unwrap();

        assert!(matches!(outcome, Outcome::Completed { .. }), "{outcome:?}");
        assert_eq!(std::fs::read(dir.join("f.bin")).unwrap(), server.data);
        assert_eq!(files_in(&dir), ["f.bin"]);
        dir.remove().unwrap();
    }
}

/// A file too short for the size its resume file saved is not complete, whatever the file says.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_part_file_shorter_than_its_saved_size_is_fetched_again() {
    let server = TestServer::start(test_data(KIB_USIZE), Config::default()).await;
    let dir = private_dir("short-part").unwrap();
    let path = dir.join("f.bin");
    let url = server.url("f.bin");
    let saved = complete_run(url.as_str(), server.data.len());
    left_complete(&dir, &saved, b"cut").unwrap();

    let mut req = request(&server, "f.bin", &dir, 1);
    req.exact_path = Some(path.clone());
    run(req).await.unwrap();

    assert_eq!(std::fs::read(&path).unwrap(), server.data);
    dir.remove().unwrap();
}

/// A rename that stays refused fails the run, and the next run needs no data from the server.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_held_through_every_rename_is_finished_by_the_next_run() {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_SHARE_READ: u32 = 1;

    let server = TestServer::start(test_data(KIB_USIZE), Config::default()).await;
    let dir = private_dir("held-finish").unwrap();
    let path = dir.join("f.bin");
    std::fs::write(&path, b"old").unwrap();
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&path)
        .unwrap();
    let mut req = request(&server, "f.bin", &dir, 1);
    req.exact_path = Some(path.clone());
    let error = run(req.clone()).await.unwrap_err();
    assert!(matches!(error, Error::Io { .. }), "{error:?}");

    drop(held);
    server.configure(|c| c.refuse_paths.push(("/f.bin".into(), 410)));
    run(req).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), server.data);
    dir.remove().unwrap();
}

/// A stalled download has nothing new to save: a resume file taken away stays away.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_download_with_nothing_new_does_not_save_again() {
    let server = TestServer::start(
        test_data(MIB_USIZE),
        Config {
            ranges: true,
            hold_bodies_from: Some(0),
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("no-new-save").unwrap();
    let state =
        wirecatch_engine::naming::partial_path(&dir.join("f.bin"), wirecatch_engine::STATE_EXT);
    let mut req = request(&server, "f.bin", &dir, 1);
    req.options.checkpoint_interval = Duration::from_millis(10);
    req.options.stall_timeout = 2 * PATIENCE;
    let cancel = CancellationToken::new();
    let task = tokio::spawn(download(req, Arc::default(), cancel.clone()));
    tokio::time::timeout(PATIENCE, async {
        while !state.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the first save never came");
    std::fs::remove_file(&state).unwrap();
    tokio::time::sleep(QUIET).await;
    let saved_again = state.exists();
    cancel.cancel();
    task.await.unwrap().unwrap();
    assert!(!saved_again, "it saved with nothing new");
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resumes_after_pause_without_downloading_again() {
    let len = 4 * MIB_USIZE;
    let server = TestServer::start(
        test_data(len),
        Config {
            ranges: true,
            etag: Some("\"v1\"".into()),
            ..Default::default()
        },
    )
    .await;
    server.hold_bodies_after(MIB);
    let dir = private_dir("resume").unwrap();

    let paused = pause_midway(request(&server, "r.bin", &dir, 4), MIB)
        .await
        .unwrap();
    assert!(matches!(paused, Outcome::Paused { .. }), "got {paused:?}");
    assert!(
        wirecatch_engine::naming::partial_path(&dir.join("r.bin"), wirecatch_engine::PART_EXT)
            .exists()
            && wirecatch_engine::naming::partial_path(
                &dir.join("r.bin"),
                wirecatch_engine::STATE_EXT
            )
            .exists()
    );
    let kept = kept_ranges(
        &wirecatch_engine::naming::partial_path(&dir.join("r.bin"), wirecatch_engine::STATE_EXT),
        len as u64,
    )
    .unwrap();
    let first_run = server.seen_at("r.bin").len();
    server.release_bodies();

    // The second run's probe asks from byte 0, which the first run kept: the server holds that answer's body, so it sends nothing however long the engine takes to break it off, and an engine that read it on would stall and fail.
    server.configure(|c| {
        c.per_connection_bps = Some(4 * MIB);
        c.hold_bodies_from = Some(0);
    });
    let outcome = run(request(&server, "r.bin", &dir, 4)).await.unwrap();

    let Outcome::Completed {
        path, resumed_from, ..
    } = outcome
    else {
        panic!("not completed: {outcome:?}")
    };
    assert!(resumed_from >= MIB, "kept only {resumed_from} bytes");
    assert_eq!(std::fs::read(path).unwrap(), server.data);
    // What the second run asked for, not what the server pushed into socket buffers before a connection was broken off, which grows with the machine's load.
    let second_run = server.seen_at("r.bin").split_off(first_run);
    let (probe, fills) = second_run
        .split_first()
        .expect("the second run sent no request");
    assert_eq!(
        probe.range(),
        Some((0, None)),
        "the second run did not probe first"
    );
    assert_eq!(probe.sent(), 0, "the held probe sent part of the file");
    let again = asked_again(fills, &kept, len as u64);
    assert!(
        again.is_empty(),
        "the second run asked again for {again:?}, of kept bytes {kept:?}"
    );
    dir.remove().unwrap();
}

/// A resume file is data from outside the process: a hand edit, a torn write
/// or a bug can leave ranges that overlap, run past the end or are out of
/// order. Such a file is set aside and the download starts over, instead of
/// asking for bytes past the end or counting more bytes kept than the file has.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tampered_resume_file_starts_the_download_over() {
    let len = 2 * MIB;
    let server = TestServer::start(
        test_data(2 * MIB_USIZE),
        Config {
            ranges: true,
            etag: Some("\"v1\"".into()),
            ..Default::default()
        },
    )
    .await;
    let range = |start: u64, end: u64| serde_json::json!({ "start": start, "end": end });
    for (case, remaining) in [
        ("past the end", vec![range(0, len + MIB)]),
        ("overlapping", vec![range(0, len), range(KIB, len)]),
        ("out of order", vec![range(MIB, len), range(0, KIB)]),
        ("empty", vec![range(KIB, KIB)]),
    ] {
        let dir = private_dir("tampered").unwrap();
        server.hold_bodies_after(64 * KIB);
        let paused = pause_midway(request(&server, "t.bin", &dir, 2), 64 * KIB)
            .await
            .unwrap();
        assert!(
            matches!(paused, Outcome::Paused { .. }),
            "{case}: {paused:?}"
        );
        server.release_bodies();
        let state_path =
            wirecatch_engine::naming::partial_path(&dir.join("t.bin"), wirecatch_engine::STATE_EXT);
        let mut state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
        state["remaining"] = serde_json::Value::Array(remaining);
        std::fs::write(&state_path, serde_json::to_vec(&state).unwrap()).unwrap();

        let outcome = run(request(&server, "t.bin", &dir, 2)).await;
        let Ok(Outcome::Completed {
            path, resumed_from, ..
        }) = outcome
        else {
            panic!("{case}: not completed: {outcome:?}")
        };
        assert_eq!(resumed_from, 0, "{case}");
        assert_eq!(std::fs::read(path).unwrap(), server.data, "{case}");
        dir.remove().unwrap();
    }
}

/// A process killed after the last range reached the disk, but before the part
/// file was renamed, leaves a resume file with no range left. The next run
/// finishes the file as it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resume_file_with_nothing_left_finishes_the_whole_file() {
    let server = TestServer::start(
        test_data(2 * MIB_USIZE),
        Config {
            ranges: true,
            etag: Some("\"v1\"".into()),
            ..Default::default()
        },
    )
    .await;
    server.hold_bodies_after(64 * KIB);
    let dir = private_dir("all-flushed").unwrap();
    let paused = pause_midway(request(&server, "f.bin", &dir, 2), 64 * KIB)
        .await
        .unwrap();
    assert!(matches!(paused, Outcome::Paused { .. }), "{paused:?}");
    server.release_bodies();
    let state_path =
        wirecatch_engine::naming::partial_path(&dir.join("f.bin"), wirecatch_engine::STATE_EXT);
    let mut state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
    state["remaining"] = serde_json::json!([]);
    std::fs::write(&state_path, serde_json::to_vec(&state).unwrap()).unwrap();
    std::fs::write(
        wirecatch_engine::naming::partial_path(&dir.join("f.bin"), wirecatch_engine::PART_EXT),
        &server.data,
    )
    .unwrap();

    let outcome = run(request(&server, "f.bin", &dir, 2)).await.unwrap();
    let Outcome::Completed {
        path,
        bytes,
        resumed_from,
        ..
    } = outcome
    else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!((bytes, resumed_from), (2 * MIB, 2 * MIB));
    assert_eq!(std::fs::read(path).unwrap(), server.data);
    dir.remove().unwrap();
}

/// A disk error says what the engine was doing and with which file, so the
/// person can tell a full disk from a folder they cannot write to.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_disk_error_names_the_file_and_what_failed() {
    let server = TestServer::start(
        test_data(64 * KIB_USIZE),
        Config {
            ranges: true,
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("disk-error").unwrap();
    // A file where the folder should be: the folder cannot be created.
    let blocked = dir.join("not-a-folder");
    std::fs::write(&blocked, b"x").unwrap();
    let error = run(request(&server, "f.bin", &blocked.join("inside"), 1))
        .await
        .unwrap_err();
    let text = error.to_string();
    assert!(
        text.contains("create the folder") && text.contains("inside"),
        "{text}"
    );
    // The system's own reason is the source, shown once in a chain of errors.
    let reason = std::error::Error::source(&error).unwrap().to_string();
    assert!(!text.contains(&reason), "{text}");
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn starts_over_when_the_remote_file_changed() {
    let file = "c.bin";
    let saved_bytes = 256 * KIB;
    let old = test_data(2 * MIB_USIZE);
    let new: Vec<_> = old.iter().map(|byte| !byte).collect();
    let server = FileServer::start().await;
    server.put(file, old);
    server.set_version(file, Some("\"v1\""), true);
    server.hold_after(file, saved_bytes);
    let dir = private_dir("changed").unwrap();
    let request = || {
        let mut req = DownloadRequest::new(server.url(file), dir.to_path_buf());
        req.options.connections = 4;
        req.options.min_split = 128 * KIB;
        req
    };

    let paused = pause_midway(request(), saved_bytes).await.unwrap();
    assert!(matches!(paused, Outcome::Paused { .. }));

    server.release(file);
    server.put(file, new.clone());
    server.set_version(file, Some("\"v2\""), true);
    let outcome = run(request()).await.unwrap();

    let Outcome::Completed {
        path, resumed_from, ..
    } = outcome
    else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(path, dir.join(file), "should reuse the same name");
    assert_eq!(resumed_from, 0);
    assert_eq!(std::fs::read(path).unwrap(), new);
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retries_dropped_connections() {
    let server = TestServer::start(
        test_data(3 * MIB_USIZE),
        Config {
            ranges: true,
            drop_first: Some((3, 300 * KIB)),
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("retry").unwrap();

    let mut req = request(&server, "flaky.bin", &dir, 4);
    req.options.retry_backoff = Backoff::new(Duration::from_millis(10), Duration::from_millis(40));
    let outcome = run(req).await.unwrap();

    let Outcome::Completed { path, .. } = outcome else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(std::fs::read(path).unwrap(), server.data);
    assert_eq!(server.stats.disconnects.load(Ordering::SeqCst), 3);
    assert!(server.stats.requests.load(Ordering::SeqCst) > 3);
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retries_without_range_support_by_skipping_received_bytes() {
    let server = TestServer::start(
        test_data(2 * MIB_USIZE),
        Config {
            drop_first: Some((1, 500 * KIB)),
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("retry-norange").unwrap();

    let outcome = run(request(&server, "flaky.bin", &dir, 4)).await.unwrap();

    let Outcome::Completed { path, .. } = outcome else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(std::fs::read(path).unwrap(), server.data);
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn uses_content_disposition_and_never_overwrites() {
    let server = TestServer::start(
        test_data(64 * KIB_USIZE),
        Config {
            ranges: true,
            content_disposition: Some("attachment; filename=\"report.pdf\"".into()),
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("naming").unwrap();
    std::fs::write(dir.join("report.pdf"), b"keep me").unwrap();

    let outcome = run(request(&server, "download?id=7", &dir, 4))
        .await
        .unwrap();

    let Outcome::Completed { path, .. } = outcome else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(path, dir.join("report (1).pdf"));
    assert_eq!(std::fs::read(dir.join("report.pdf")).unwrap(), b"keep me");
    assert_eq!(std::fs::read(path).unwrap(), server.data);
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn empty_file() {
    let server = TestServer::start(
        Vec::new(),
        Config {
            ranges: true,
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("empty").unwrap();

    let outcome = run(request(&server, "empty.txt", &dir, 8)).await.unwrap();

    let Outcome::Completed { path, bytes, .. } = outcome else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(bytes, 0);
    assert_eq!(std::fs::read(path).unwrap(), b"");
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rate_limiter_caps_combined_speed() {
    let server = TestServer::start(
        test_data(2 * MIB_USIZE),
        Config {
            ranges: true,
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("limited").unwrap();
    let mut req = request(&server, "slow.bin", &dir, 4);
    req.options.rate_limiters = vec![Arc::new(wirecatch_engine::RateLimiter::new(Some(MIB)))];

    let start = std::time::Instant::now();
    let outcome = run(req).await.unwrap();
    let secs = start.elapsed().as_secs_f64();

    let Outcome::Completed { path, .. } = outcome else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(std::fs::read(path).unwrap(), server.data);
    // 2 MiB at 1 MiB/s, less the quarter-second burst allowance.
    assert!(secs >= 1.6, "finished in {secs:.2} s despite the limit");
    dir.remove().unwrap();
}

/// At 1 byte/s the first chunk alone puts the limiter hours in debt, far longer than `PATIENCE`. A pause must not wait for that, nor must a lifted limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pausing_or_lifting_the_limit_never_waits_out_the_rate_limiter() {
    let server = TestServer::start(
        test_data(MIB_USIZE),
        Config {
            ranges: true,
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("limited-pause").unwrap();
    let limiter = Arc::new(wirecatch_engine::RateLimiter::new(Some(1)));
    let mut req = request(&server, "slow.bin", &dir, 2);
    req.options.rate_limiters = vec![limiter.clone()];

    let progress = Arc::new(Progress::default());
    let cancel = CancellationToken::new();
    let task = tokio::spawn(download(req.clone(), progress.clone(), cancel.clone()));
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while progress.done() == 0 {
        assert!(tokio::time::Instant::now() < deadline, "nothing arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    cancel.cancel();
    let paused = tokio::time::timeout(PATIENCE, task).await;
    let outcome = paused
        .expect("the pause waited for the rate limiter")
        .unwrap()
        .unwrap();
    let Outcome::Paused {
        remaining: Some(remaining),
        ..
    } = outcome
    else {
        panic!("not paused with a known size: {outcome:?}")
    };
    let kept = server.data.len() as u64 - remaining;

    // Resumed at the same tiny limit, then lifted once a new chunk has put
    // the limiter in debt: the download finishes at once.
    let progress = Arc::new(Progress::default());
    let task = tokio::spawn(download(req, progress.clone(), CancellationToken::new()));
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while progress.done() <= kept {
        assert!(
            tokio::time::Instant::now() < deadline,
            "nothing new arrived"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    limiter.set_limit(None);
    let finished = tokio::time::timeout(PATIENCE, task).await;
    let outcome = finished
        .expect("lifting the limit did not wake the download")
        .unwrap()
        .unwrap();
    let Outcome::Completed { path, .. } = outcome else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(std::fs::read(path).unwrap(), server.data);
    dir.remove().unwrap();
}

/// File system work a download queued on the blocking pool runs even after
/// its future is dropped. Such work must change no file then: the owner may
/// already have deleted or reused them. Here the pool is held busy while the
/// download waits to prepare its target, and the download is dropped before
/// the pool frees up; the old part and resume files it would have replaced
/// must stay exactly as they were.
#[test]
fn a_dropped_download_leaves_its_files_alone() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let server = TestServer::start(
            test_data(64 * KIB_USIZE),
            Config {
                ranges: true,
                ..Default::default()
            },
        )
        .await;
        let dir = private_dir("dropped-early").unwrap();
        // Loads the system certificates now, which needs the blocking pool.
        run(request(&server, "warm.bin", &dir, 1)).await.unwrap();

        let target = dir.join("f.bin");
        let (part, state) = (
            wirecatch_engine::naming::partial_path(&dir.join("f.bin"), wirecatch_engine::PART_EXT),
            wirecatch_engine::naming::partial_path(&dir.join("f.bin"), wirecatch_engine::STATE_EXT),
        );
        std::fs::write(&part, b"old part").unwrap();
        std::fs::write(&state, b"not a resume file").unwrap();

        // The pool's only thread waits until it is let go.
        let (release, held) = std::sync::mpsc::channel::<()>();
        let holding = tokio::task::spawn_blocking(move || held.recv());

        let (choosing, chose) = tokio::sync::oneshot::channel();
        let choosing = Mutex::new(Some(choosing));
        let mut req = request(&server, "f.bin", &dir, 1);
        let chosen = target.clone();
        req.resolve_path = Some(Arc::new(move |_: &RemoteFile| {
            if let Some(tell) = choosing.lock().unwrap().take() {
                tell.send(()).unwrap();
            }
            Ok(chosen.clone())
        }));
        let task = tokio::spawn(run(req));
        // On this one thread the download runs until it waits for the pool,
        // with its preparation queued, before this resumes.
        chose.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());

        release.send(()).unwrap();
        holding.await.unwrap().unwrap();
        // The queue is first in, first out: this runs after the preparation.
        tokio::task::spawn_blocking(|| ()).await.unwrap();

        assert!(
            std::fs::read(&part).unwrap() == b"old part",
            "the part file was replaced"
        );
        assert!(
            std::fs::read(&state).unwrap() == b"not a resume file",
            "the resume file was replaced"
        );
        assert!(!target.exists());
        dir.remove().unwrap();
    });
}

/// A caller may drop a download's future before it ends (a manager abandons a
/// run that does not stop in time). Nothing of that download may keep writing
/// afterwards: a resume file saved later could come back after the caller deleted
/// it, or overwrite a newer run's with stale ranges.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dropped_download_never_writes_its_resume_file_again() {
    let server = TestServer::start(
        test_data(4 * MIB_USIZE),
        Config {
            ranges: true,
            per_connection_bps: Some(256 * KIB),
            etag: Some("\"v1\"".into()),
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("dropped").unwrap();
    let req = request(&server, "d.bin", &dir, 2);
    let twenty_checkpoints = req.options.checkpoint_interval * 20;
    let progress = Arc::new(Progress::default());
    let task = tokio::spawn(download(req, progress.clone(), CancellationToken::new()));
    let deadline = Instant::now() + PATIENCE;
    while progress.done() < 64 * KIB {
        assert!(Instant::now() < deadline, "the download never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    // A save that passed its last check before the drop holds its temporary file until it has replaced the resume file; any other replaces nothing. Once none is held, delete the files, as a cancelled download's owner does.
    let (part, state) = (
        wirecatch_engine::naming::partial_path(&dir.join("d.bin"), wirecatch_engine::PART_EXT),
        wirecatch_engine::naming::partial_path(&dir.join("d.bin"), wirecatch_engine::STATE_EXT),
    );
    let saving = wirecatch_engine::naming::resume_temp_path(
        &wirecatch_engine::naming::partial_path(&dir.join("d.bin"), wirecatch_engine::STATE_EXT),
    );
    let deadline = Instant::now() + PATIENCE;
    while saving.exists() {
        assert!(Instant::now() < deadline, "a save never finished");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    std::fs::remove_file(&part).unwrap();
    std::fs::remove_file(&state).unwrap();

    // Twenty checkpoint intervals later, nothing came back.
    tokio::time::sleep(twenty_checkpoints).await;
    assert!(
        !state.exists(),
        "the dropped download wrote its resume file again"
    );
    assert!(!part.exists());
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exact_path_continues_after_the_link_changes() {
    let server = TestServer::start(
        test_data(3 * MIB_USIZE),
        Config {
            ranges: true,
            etag: Some("\"same\"".into()),
            ..Default::default()
        },
    )
    .await;
    server.hold_bodies_after(512 * KIB);
    let dir = private_dir("exact").unwrap();
    let target = dir.join("nested").join("video.mp4");

    let mut first = request(&server, "old-signed-link", &dir, 4);
    first.exact_path = Some(target.clone());
    let paused = pause_midway(first, 512 * KIB).await.unwrap();
    assert!(matches!(paused, Outcome::Paused { .. }), "got {paused:?}");

    server.release_bodies();
    let mut second = request(&server, "fresh-signed-link", &dir, 4);
    second.exact_path = Some(target.clone());
    let outcome = run(second).await.unwrap();

    let Outcome::Completed {
        path, resumed_from, ..
    } = outcome
    else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(path, target);
    assert!(resumed_from >= 512 * KIB, "kept only {resumed_from} bytes");
    assert_eq!(std::fs::read(path).unwrap(), server.data);
    dir.remove().unwrap();
}

async fn named_response(content_disposition: &str) -> TestServer {
    TestServer::start(
        test_data(256 * KIB_USIZE),
        Config {
            ranges: true,
            content_disposition: Some(content_disposition.to_string()),
            ..Default::default()
        },
    )
    .await
}

/// Runs `req`, checks that no path is known while the server has not answered
/// yet, and returns the outcome with the path progress reported afterwards.
async fn run_watching_path(
    server: &TestServer,
    mut req: DownloadRequest,
) -> TestResult<(Outcome, Option<PathBuf>)> {
    let path = req.url.path().to_owned();
    req.options.stall_timeout = 2 * PATIENCE;
    let progress = Arc::new(Progress::default());
    server.hold();
    let task = tokio::spawn(download(req, progress.clone(), CancellationToken::new()));
    server.wait_for_request(&path, PATIENCE).await;
    assert_eq!(
        progress.path(),
        None,
        "path known before the server answered"
    );
    server.release();
    let outcome = tokio::time::timeout(PATIENCE, task).await???;
    Ok((outcome, progress.path()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn progress_path_is_the_server_chosen_name_once_it_answers() {
    let server = named_response("attachment; filename=\"report.pdf\"").await;
    let dir = private_dir("progress-path").unwrap();
    std::fs::write(dir.join("report.pdf"), b"keep me").unwrap();

    let (outcome, path) = run_watching_path(&server, request(&server, "download?id=7", &dir, 4))
        .await
        .unwrap();

    let Outcome::Completed { path: saved, .. } = outcome else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(saved, dir.join("report (1).pdf"));
    assert_eq!(path, Some(saved));
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn progress_path_is_the_exact_path_once_the_server_answers() {
    let server = named_response("attachment; filename=\"ignored.pdf\"").await;
    let dir = private_dir("progress-exact").unwrap();
    let target = dir.join("chosen").join("by-manager.bin");
    let mut req = request(&server, "file", &dir, 4);
    req.exact_path = Some(target.clone());

    let (outcome, path) = run_watching_path(&server, req).await.unwrap();

    assert!(matches!(outcome, Outcome::Completed { .. }), "{outcome:?}");
    assert_eq!(path, Some(target));
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn progress_path_stays_unset_when_the_first_request_fails() {
    let server = TestServer::start(
        test_data(KIB_USIZE),
        Config {
            busy: Some(Busy {
                requests: 0..usize::MAX,
                status: 404,
                retry_after: None,
            }),
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("progress-404").unwrap();
    let progress = Arc::new(Progress::default());

    let result = download(
        request(&server, "missing.bin", &dir, 4),
        progress.clone(),
        CancellationToken::new(),
    )
    .await;

    assert!(
        matches!(
            result,
            Err(wirecatch_engine::Error::HttpStatus { status: 404, .. })
        ),
        "{result:?}"
    );
    assert_eq!(progress.path(), None);
    assert_eq!(progress.file_name(), None);
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn path_resolver_sees_the_server_answer_and_picks_the_path() {
    let server = TestServer::start(
        test_data(512 * KIB_USIZE),
        Config {
            ranges: true,
            content_disposition: Some("attachment; filename=\"report.pdf\"".into()),
            content_type: Some("application/pdf".into()),
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("resolver").unwrap();
    let folder = dir.join("Documents");
    std::fs::create_dir_all(&folder).unwrap();
    // The resolver owns naming: an existing file is replaced, no "(1)" suffix.
    std::fs::write(folder.join("report.pdf"), b"old version").unwrap();

    let seen: Arc<Mutex<Option<RemoteFile>>> = Arc::default();
    let mut req = request(&server, "download?id=7", &dir, 4);
    req.resolve_path = Some({
        let (seen, folder) = (seen.clone(), folder.clone());
        Arc::new(move |remote: &RemoteFile| {
            *seen.lock().unwrap() = Some(remote.clone());
            Ok(folder.join(&remote.suggested_name))
        })
    });
    let progress = Arc::new(Progress::default());

    let outcome = download(req, progress.clone(), CancellationToken::new())
        .await
        .expect("download failed");

    let remote = seen
        .lock()
        .unwrap()
        .clone()
        .expect("resolver was not called");
    assert_eq!(remote.suggested_name, "report.pdf");
    assert_eq!(remote.total, Some(512 * KIB));
    assert_eq!(remote.content_type.as_deref(), Some("application/pdf"));
    assert_eq!(remote.final_url, server.url("download?id=7"));
    assert!(remote.resumable);

    let Outcome::Completed { path, .. } = outcome else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(path, folder.join("report.pdf"));
    assert_eq!(progress.path(), Some(path.clone()));
    assert_eq!(std::fs::read(path).unwrap(), server.data);
    assert_eq!(files_in(&folder), vec!["report.pdf"]);
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn path_resolver_can_refuse_the_file_with_nothing_written() {
    let server = TestServer::start(
        test_data(64 * KIB_USIZE),
        Config {
            ranges: true,
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("resolver-refuses").unwrap();
    let mut req = request(&server, "files/setup.exe", &dir, 4);
    req.resolve_path = Some(Arc::new(|remote: &RemoteFile| {
        Err(PathRejected::new(format!(
            "{} is not an allowed file type",
            remote.suggested_name
        )))
    }));
    let progress = Arc::new(Progress::default());

    let result = download(req, progress.clone(), CancellationToken::new()).await;

    match result {
        Err(Error::TargetRejected(reason)) => {
            assert_eq!(reason.message(), "setup.exe is not an allowed file type");
        }
        other => panic!("expected TargetRejected, got {other:?}"),
    }
    assert!(
        files_in(&dir).is_empty(),
        "files written: {:?}",
        files_in(&dir)
    );
    assert_eq!(progress.path(), None);
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resolved_path_resumes_later_as_exact_path() {
    let server = TestServer::start(
        test_data(3 * MIB_USIZE),
        Config {
            ranges: true,
            etag: Some("\"same\"".into()),
            ..Default::default()
        },
    )
    .await;
    server.hold_bodies_after(512 * KIB);
    let dir = private_dir("resolver-resume").unwrap();
    let target = dir.join("picked").join("video.mp4");

    let mut first = request(&server, "video", &dir, 4);
    first.resolve_path = Some({
        let target = target.clone();
        Arc::new(move |_: &RemoteFile| Ok(target.clone()))
    });
    let paused = pause_midway(first, 512 * KIB).await.unwrap();
    assert!(matches!(paused, Outcome::Paused { .. }), "got {paused:?}");

    server.release_bodies();
    let mut second = request(&server, "video", &dir, 4);
    second.exact_path = Some(target.clone());
    let outcome = run(second).await.unwrap();

    let Outcome::Completed {
        path, resumed_from, ..
    } = outcome
    else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(path, target);
    assert!(resumed_from >= 512 * KIB, "kept only {resumed_from} bytes");
    assert_eq!(std::fs::read(path).unwrap(), server.data);
    dir.remove().unwrap();
}

/// A signed link read again (a video page's format, a refreshed link) continues the part file at its exact path while the server describes the same file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_exact_path_resumes_from_a_freshly_signed_link() {
    let server = TestServer::start(
        test_data(3 * MIB_USIZE),
        Config {
            ranges: true,
            etag: Some("\"same\"".into()),
            ..Default::default()
        },
    )
    .await;
    server.hold_bodies_after(512 * KIB);
    let dir = private_dir("fresh-link-resume").unwrap();
    let target = dir.join("video.mp4");

    let mut first = request(&server, "video?expire=1&sig=a", &dir, 4);
    first.exact_path = Some(target.clone());
    let paused = pause_midway(first, 512 * KIB).await.unwrap();
    assert!(matches!(paused, Outcome::Paused { .. }), "got {paused:?}");

    server.release_bodies();
    let mut second = request(&server, "video?expire=2&sig=b", &dir, 4);
    second.exact_path = Some(target.clone());
    let (path, resumed_from) = match run(second).await.unwrap() {
        Outcome::Completed {
            path, resumed_from, ..
        } => (path, resumed_from),
        other => panic!("not completed: {other:?}"),
    };
    assert!(resumed_from >= 512 * KIB, "kept only {resumed_from} bytes");
    assert_eq!(std::fs::read(path).unwrap(), server.data);
    dir.remove().unwrap();
}

/// With the local network blocked, a download from a site (127.0.0.1 stands in
/// for one on the internet: its own origin stays reachable) may not be
/// redirected to a device at home, and the device is never contacted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_download_cannot_be_redirected_into_the_local_network_when_blocked() {
    let device = TestServer::start(test_data(10 * KIB_USIZE), Config::default()).await;
    let site = TestServer::start(
        test_data(10 * KIB_USIZE),
        Config {
            redirect: Some(("/video.mp4".into(), device.url("secret").to_string())),
            ..Default::default()
        },
    )
    .await;
    let dir = private_dir("private-redirect").unwrap();

    // The site's own file still downloads.
    let mut own = request(&site, "own.bin", &dir, 2);
    own.options.private_network = PrivateNetwork::Block;
    assert!(matches!(run(own).await.unwrap(), Outcome::Completed { .. }));

    let mut req = request(&site, "video.mp4", &dir, 2);
    req.options.private_network = PrivateNetwork::Block;
    req.options.max_retries = 0;
    let error = download(req, Arc::new(Progress::default()), CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(error, Error::PrivateNetwork { .. }), "{error}");
    assert!(device.stats.seen().is_empty(), "the device was contacted");

    // Without blocking (the default), the same redirect is followed.
    let req = request(&site, "video.mp4", &dir, 2);
    assert!(matches!(run(req).await.unwrap(), Outcome::Completed { .. }));
    assert!(!device.stats.seen().is_empty());
    dir.remove().unwrap();
}

/// Waits until a download has `at_least` bytes, failing the test when it ends first or [`PATIENCE`] runs out.
async fn reach<T>(progress: &Progress, at_least: u64, task: &tokio::task::JoinHandle<T>) {
    let deadline = Instant::now() + PATIENCE;
    while progress.done() < at_least {
        assert!(
            !task.is_finished(),
            "the download ended before {at_least} bytes"
        );
        assert!(
            Instant::now() < deadline,
            "no {at_least} bytes within {PATIENCE:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Runs `req` on a task, and once `at_least` bytes arrived, saves "theirs" at `taken` the way another program would, then waits for the download's end.
async fn another_program_saves_meanwhile(
    server: &TestServer,
    req: DownloadRequest,
    at_least: u64,
    taken: PathBuf,
) -> TestResult<wirecatch_engine::Result<Outcome>> {
    let progress = Arc::new(Progress::default());
    let task = tokio::spawn(download(req, progress.clone(), CancellationToken::new()));
    reach(&progress, at_least, &task).await;
    assert!(
        !taken.exists(),
        "a file is at the final name before the download finished"
    );
    std::fs::write(&taken, b"theirs")?;
    server.release_bodies();
    Ok(task.await?)
}

/// A server with a 2 MiB file that holds it after 256 KiB, so a download is still running when another program saves its file.
async fn holding_server() -> TestServer {
    let server = TestServer::start(
        test_data(2 * MIB_USIZE),
        Config {
            ranges: true,
            etag: Some("\"v1\"".into()),
            ..Default::default()
        },
    )
    .await;
    server.hold_bodies_after(256 * KIB);
    server
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_another_program_saves_meanwhile_is_never_replaced() {
    let server = holding_server().await;
    let dir = private_dir("taken-meanwhile").unwrap();
    let outcome = another_program_saves_meanwhile(
        &server,
        request(&server, "t.bin", &dir, 2),
        256 * KIB,
        dir.join("t.bin"),
    )
    .await
    .unwrap()
    .unwrap();
    let Outcome::Completed { path, .. } = outcome else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(path, dir.join("t (1).bin"));
    assert_eq!(std::fs::read(&path).unwrap(), server.data);
    assert_eq!(std::fs::read(dir.join("t.bin")).unwrap(), b"theirs");
    assert_eq!(files_in(&dir), ["t (1).bin", "t.bin"]);
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_continued_download_never_replaces_a_file_saved_meanwhile() {
    let server = holding_server().await;
    let dir = private_dir("taken-continued").unwrap();
    let paused = pause_midway(request(&server, "t.bin", &dir, 2), 256 * KIB)
        .await
        .unwrap();
    assert!(matches!(paused, Outcome::Paused { .. }), "{paused:?}");
    let (part, state) = wirecatch_engine::naming::part_paths(&dir.join("t.bin"));
    assert_eq!(
        files_in(&dir),
        wirecatch_test_support::names_of([part, state])
    );
    // The probe from byte 0 is broken off, so what it sent would not count.
    server.configure(|c| c.hold_bodies_from = Some(0));
    server.hold_bodies_after(512 * KIB);
    let outcome = another_program_saves_meanwhile(
        &server,
        request(&server, "t.bin", &dir, 2),
        768 * KIB,
        dir.join("t.bin"),
    )
    .await
    .unwrap()
    .unwrap();
    let Outcome::Completed {
        path, resumed_from, ..
    } = outcome
    else {
        panic!("not completed: {outcome:?}")
    };
    assert!(
        resumed_from >= 256 * KIB,
        "the paused run was not continued"
    );
    assert_eq!(path, dir.join("t (1).bin"));
    assert_eq!(std::fs::read(&path).unwrap(), server.data);
    assert_eq!(std::fs::read(dir.join("t.bin")).unwrap(), b"theirs");
    dir.remove().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_exact_path_that_refuses_to_replace_keeps_the_data_for_later() {
    let server = holding_server().await;
    let dir = private_dir("taken-exact").unwrap();
    let path = dir.join("exact.bin");
    let refusing = || {
        let mut req = request(&server, "t.bin", &dir, 2);
        req.exact_path = Some(path.clone());
        req.if_exists = ExistingFile::Refuse;
        req
    };
    let error = another_program_saves_meanwhile(&server, refusing(), 256 * KIB, path.clone())
        .await
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(&error, Error::TargetTaken { path: taken, .. } if *taken == path),
        "{error:?}"
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"theirs");

    // Once the name is free, running the request again finishes from the data already there.
    std::fs::remove_file(&path).unwrap();
    // Every byte is on disk, so the run's one request is its probe from byte 0: the server holds that answer's body, so it sends nothing however long the engine takes to break it off, and an engine that read it on would stall and fail.
    let asked_before = server.seen_at("t.bin").len();
    server.configure(|c| c.hold_bodies_from = Some(0));
    let outcome = run(refusing()).await.unwrap();
    let Outcome::Completed { resumed_from, .. } = outcome else {
        panic!("not completed: {outcome:?}")
    };
    assert_eq!(resumed_from, server.data.len() as u64);
    assert_eq!(std::fs::read(&path).unwrap(), server.data);
    let asked: Vec<_> = server.seen_at("t.bin")[asked_before..]
        .iter()
        .map(|seen| (seen.range(), seen.sent()))
        .collect();
    assert_eq!(
        asked,
        [(Some((0, None)), 0)],
        "the run asked again for data already there"
    );
    dir.remove().unwrap();
}
