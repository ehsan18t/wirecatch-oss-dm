//! The command line killed mid-download, then run again: the file must be byte for byte the original, and what was kept must not be fetched again.

use std::path::PathBuf;
use std::time::Duration;

use wirecatch_test_support::PATIENCE;
use wirecatch_test_support::faults::{
    Ended, FaultServer, Generated, Plan, Ran, Req, Running, Scratch, check_kept, cli,
    fills_overlapping, kept_bytes, kept_now, safe_end, wait_for,
};

const EXE: &str = env!("CARGO_BIN_EXE_wirecatch");
const MIB: u64 = 1024 * 1024;
const LEN: u64 = 64 * MIB;
const NAME: &str = "f.bin";
const BOUND: Duration = PATIENCE.saturating_mul(2);

fn part(scratch: &Scratch) -> PathBuf {
    wirecatch_engine::naming::partial_path(
        &scratch.downloads.join("f.bin"),
        wirecatch_engine::PART_EXT,
    )
}

fn state(scratch: &Scratch) -> PathBuf {
    wirecatch_engine::naming::partial_path(
        &scratch.downloads.join("f.bin"),
        wirecatch_engine::STATE_EXT,
    )
}

fn start(scratch: &Scratch, server: &FaultServer) -> Running {
    cli(EXE, scratch, &server.url(NAME))
}

/// Runs until half the file went out and the resume file says part of it is on disk, then kills the process and checks what the resume file claims.
fn killed_at_half(scratch: &Scratch, server: &FaultServer, seed: u64) -> Vec<(u64, u64)> {
    server.hold_at(LEN / 2);
    let mut run = start(scratch, server);
    wait_for("kept bytes in the resume file", || {
        kept_now(&state(scratch), LEN)
    });
    run.kill();
    let Some(kept) = kept_now(&state(scratch), LEN) else {
        panic!("the kill lost the checkpoint");
    };
    if let Err(e) = check_kept(&part(scratch), &kept, seed) {
        panic!("{e}");
    }
    server.release();
    kept
}

fn finish(scratch: &Scratch, server: &FaultServer, seed: u64) -> Ran {
    let ran = start(scratch, server).ended(BOUND);
    assert_eq!(
        safe_end(&ran, scratch, NAME, seed, LEN),
        Ended::Exact,
        "{}",
        ran.stderr
    );
    assert_eq!(scratch.files(), [NAME], "partial files left behind");
    ran
}

fn check_resume_requests(server: &FaultServer, before: usize, kept: &[(u64, u64)]) {
    let mut log = server.log();
    let restarted = &mut log[before..];
    restarted.sort_unstable_by_key(|seen| seen.req.no);
    let [probe, fills @ ..] = restarted else {
        panic!("the restarted run sent no requests");
    };
    assert_eq!(probe.req.range, Some((0, None)), "expected the probe first");
    assert!(!fills.is_empty(), "no fill after the probe");
    let again = fills_overlapping(restarted, kept, LEN);
    assert!(again.is_empty(), "asked again for {again:?} of {kept:?}");
}

#[test]
fn killed_mid_download_the_next_run_continues_to_the_exact_file() {
    let scratch = Scratch::new("kill");
    let file = Generated::new(1, LEN);
    let server = FaultServer::start(move |req| file.ranged(req));
    let kept = killed_at_half(&scratch, &server, 1);
    let before = server.log().len();
    let ran = finish(&scratch, &server, 1);
    assert!(ran.stdout.contains("resumed"), "{}", ran.stdout);
    check_resume_requests(&server, before, &kept);
}

/// Killed while data flows freely, over and over, so kills land in writes and in saves of the resume file.
#[test]
fn killed_again_and_again_while_data_flows() {
    const LARGE: u64 = 512 * MIB;
    const ROUNDS: u64 = 6;
    const PROGRESS: u64 = LARGE / (ROUNDS + 2);
    let scratch = Scratch::new("storm");
    let file = Generated::new(2, LARGE);
    let paced = file.clone();
    let server = FaultServer::start(move |req: &Req| paced.ranged(req).paced(4 * MIB));
    let mut most = 0;
    for round in 1..=ROUNDS {
        let from = server.sent();
        // Leave room for active writes at the kill point, but never let a slow test thread miss the run.
        server.hold_at(from + PROGRESS + MIB);
        let mut run = start(&scratch, &server);
        server.wait(&format!("round {round}"), |sent, _| sent >= from + PROGRESS);
        run.kill();
        if let Some(kept) = kept_now(&state(&scratch), LARGE) {
            check_kept(&part(&scratch), &kept, 2).unwrap();
            let now = kept_bytes(&kept);
            assert!(now >= most, "round {round}: kept {now} after {most}");
            println!("round {round}: {now} bytes kept, {} sent", server.sent());
            most = now;
        } else {
            assert_eq!(most, 0, "round {round}: lost an earlier checkpoint");
        }
    }
    assert!(most > 0, "no kill came after a save");
    // Only the interrupted runs need time for checkpoints while data is flowing.
    server.set_handler(move |req| file.ranged(req));
    server.release();
    let ran = start(&scratch, &server).ended(BOUND);
    assert!(ran.stdout.contains("resumed"), "{}", ran.stdout);
    assert_eq!(
        safe_end(&ran, &scratch, NAME, 2, LARGE),
        Ended::Exact,
        "{}",
        ran.stderr
    );
    assert_eq!(scratch.files(), [NAME], "partial files left behind");
}

#[test]
fn killed_before_any_byte_arrived_the_next_run_saves_the_same_name() {
    let scratch = Scratch::new("early");
    let file = Generated::new(3, LEN);
    let server = FaultServer::start(move |req| file.ranged(req));
    server.hold_at(0);
    let mut run = start(&scratch, &server);
    server.wait("the first request", |_, requests| requests >= 1);
    wait_for("the part file", || part(&scratch).exists().then_some(()));
    run.kill();
    server.release();
    finish(&scratch, &server, 3);
}

#[test]
fn killed_without_range_support_the_next_run_starts_over_to_the_exact_file() {
    let scratch = Scratch::new("whole");
    let file = Generated::new(4, LEN);
    let next = Generated {
        seed: 15,
        ..file.clone()
    };
    let server = FaultServer::start(move |_| file.whole());
    server.hold_at(LEN / 2);
    let mut run = start(&scratch, &server);
    server.wait("half the file", |sent, _| sent >= LEN / 2);
    wait_for("old bytes written to the part file", || {
        check_kept(&part(&scratch), &[(0, MIB / 16)], 4).ok()
    });
    run.kill();
    check_kept(&part(&scratch), &[(0, MIB / 16)], 4).unwrap();
    server.set_handler(move |_| next.whole());
    server.release();
    let ran = finish(&scratch, &server, 15);
    assert!(!ran.stdout.contains("resumed"), "{}", ran.stdout);
}

#[test]
fn killed_with_an_unknown_size_the_next_run_starts_over_to_the_exact_file() {
    let scratch = Scratch::new("chunked");
    let file = Generated::new(5, LEN);
    let next = Generated {
        seed: 16,
        ..file.clone()
    };
    let server = FaultServer::start(move |_| file.chunked());
    server.hold_at(LEN / 2);
    let mut run = start(&scratch, &server);
    server.wait("half the file", |sent, _| sent >= LEN / 2);
    wait_for("old bytes written to the part file", || {
        check_kept(&part(&scratch), &[(0, MIB / 16)], 5).ok()
    });
    run.kill();
    check_kept(&part(&scratch), &[(0, MIB / 16)], 5).unwrap();
    server.set_handler(move |_| next.chunked());
    server.release();
    let ran = finish(&scratch, &server, 16);
    assert!(!ran.stdout.contains("resumed"), "{}", ran.stdout);
}

#[test]
fn killed_then_the_file_changes_the_next_run_saves_the_new_version() {
    let scratch = Scratch::new("changed");
    let file = Generated::new(6, LEN);
    let server = FaultServer::start(move |req| file.ranged(req));
    killed_at_half(&scratch, &server, 6);
    let new = Generated::new(7, LEN);
    server.set_handler(move |req| new.ranged(req));
    let ran = finish(&scratch, &server, 7);
    assert!(!ran.stdout.contains("resumed"), "{}", ran.stdout);
}

/// What a power cut can leave after a kill: a resume file that claims bytes past the end of the part.
#[test]
fn a_part_file_shorter_than_the_resume_file_says() {
    let scratch = Scratch::new("cut");
    let file = Generated::new(8, LEN);
    let server = FaultServer::start(move |req| file.ranged(req));
    let kept = killed_at_half(&scratch, &server, 8);
    let (_, end) = kept.last().copied().expect("no saved range to truncate");
    let cut = std::fs::OpenOptions::new()
        .write(true)
        .open(part(&scratch))
        .unwrap();
    cut.set_len(end - 1).unwrap();
    drop(cut);
    let ran = finish(&scratch, &server, 8);
    assert!(!ran.stdout.contains("resumed"), "{}", ran.stdout);
}

#[test]
fn a_temporary_resume_file_left_by_a_kill_is_cleaned_up() {
    let scratch = Scratch::new("tmp");
    let file = Generated::new(9, LEN);
    let server = FaultServer::start(move |req| file.ranged(req));
    killed_at_half(&scratch, &server, 9);
    std::fs::write(
        wirecatch_engine::naming::resume_temp_path(&wirecatch_engine::naming::partial_path(
            &scratch.downloads.join("f.bin"),
            wirecatch_engine::STATE_EXT,
        )),
        b"{\"version\":1,\"ur",
    )
    .unwrap();
    let ran = finish(&scratch, &server, 9);
    assert!(ran.stdout.contains("resumed"), "{}", ran.stdout);
}

/// Runs to the end after the resume file was damaged: the file must come out at its own name and nothing of the earlier run may stay behind.
fn starts_over_at_the_same_name(scratch: &Scratch, server: &FaultServer, seed: u64) {
    let ran = start(scratch, server).ended(BOUND);
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(!ran.stdout.contains("resumed"), "{}", ran.stdout);
    assert_eq!(
        scratch.files(),
        [NAME],
        "another name, or partial files left behind"
    );
    assert_eq!(safe_end(&ran, scratch, NAME, seed, LEN), Ended::Exact);
}

#[test]
fn a_resume_file_torn_in_half_starts_over_at_the_same_name() {
    let scratch = Scratch::new("torn");
    let file = Generated::new(10, LEN);
    let server = FaultServer::start(move |req| file.ranged(req));
    killed_at_half(&scratch, &server, 10);
    let whole = std::fs::read(state(&scratch)).unwrap();
    std::fs::write(state(&scratch), &whole[..whole.len() / 2]).unwrap();
    starts_over_at_the_same_name(&scratch, &server, 10);
}

#[test]
fn a_part_file_with_no_resume_file_starts_over_at_the_same_name() {
    let scratch = Scratch::new("nostate");
    let file = Generated::new(11, LEN);
    let server = FaultServer::start(move |req| file.ranged(req));
    killed_at_half(&scratch, &server, 11);
    std::fs::remove_file(state(&scratch)).unwrap();
    starts_over_at_the_same_name(&scratch, &server, 11);
}

/// The new version is shorter or longer than the part file left by the kill: nothing of the old size may stay.
#[test]
fn killed_then_the_file_changes_size_the_next_run_saves_the_new_version() {
    for (case, len) in [("shrunk", LEN / 2), ("grown", LEN + 3 * MIB)] {
        let scratch = Scratch::new(case);
        let file = Generated::new(13, LEN);
        let new = Generated {
            seed: 14,
            len,
            ..file.clone()
        };
        let server = FaultServer::start(move |req| file.ranged(req));
        killed_at_half(&scratch, &server, 13);
        server.set_handler(move |req| new.ranged(req));
        let ran = start(&scratch, &server).ended(BOUND);
        assert_eq!(
            safe_end(&ran, &scratch, NAME, 14, len),
            Ended::Exact,
            "{case}: {}",
            ran.stderr
        );
        assert!(!ran.stdout.contains("resumed"), "{case}: {}", ran.stdout);
        assert_eq!(scratch.files(), [NAME], "{case}");
    }
}

#[test]
fn a_failed_run_after_a_kill_keeps_what_was_kept() {
    let scratch = Scratch::new("fail-then");
    let file = Generated::new(12, LEN);
    let honest = file.clone();
    let server = FaultServer::start(move |req| file.ranged(req));
    let kept = killed_at_half(&scratch, &server, 12);
    server.set_handler(|_| Plan {
        status: 404,
        headers: vec![("Content-Length".into(), "0".into())],
        seed: 12,
        from: 0,
        send: 0,
        chunked: false,
        pace: None,
        cut_off: false,
    });
    let failed = start(&scratch, &server).ended(BOUND);
    assert_eq!(safe_end(&failed, &scratch, NAME, 12, LEN), Ended::Refused);
    let expected = wirecatch_engine::Error::HttpStatus {
        status: 404,
        url: server.url(NAME),
    };
    assert!(
        failed.stderr.contains(&expected.to_string()),
        "{}",
        failed.stderr
    );
    let still = kept_now(&state(&scratch), LEN).expect("the resume file is gone");
    assert_eq!(still, kept);
    check_kept(&part(&scratch), &still, 12).unwrap();
    let before = server.log().len();
    server.set_handler(move |req| honest.ranged(req));
    let ran = finish(&scratch, &server, 12);
    assert!(ran.stdout.contains("resumed"), "{}", ran.stdout);
    check_resume_requests(&server, before, &still);
}
