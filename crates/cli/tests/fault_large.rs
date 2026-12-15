//! Offsets above 4 GiB through the real command line, on a sparse part file, so no test needs the disk space or the time of a whole file: an earlier run is set up that says it has everything below the boundary, and only the bytes above it travel.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use wirecatch_test_support::faults::{
    FaultServer, Generated, Req, Scratch, check_kept, cli, create_sparse, fills_overlapping,
    kept_now, wait_for,
};
use wirecatch_test_support::resume::write_resume_file;
use wirecatch_test_support::{PATIENCE, TestResult};

const EXE: &str = env!("CARGO_BIN_EXE_wirecatch");
const MIB: u64 = 1024 * 1024;
const FOUR_GIB: u64 = 4096 * MIB;
const TAIL: u64 = 64 * MIB;
/// Past the boundary by a little more than the bytes that travel, and not on a whole number of MiB.
const LEN: u64 = FOUR_GIB + TAIL + 45_678;
const FETCH_FROM: u64 = FOUR_GIB + 12_345;
const NAME: &str = "large.bin";
const BOUND: Duration = PATIENCE.saturating_mul(2);

/// The finish clears a finished file's sparse flag, and NTFS then allocates its holes: about 4 GiB per test until it is removed, so one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A part file of `LEN` bytes, sparse where the system allows, with a resume file that says only the bytes from `FETCH_FROM` are missing.
fn earlier_run(scratch: &Scratch, server: &FaultServer, file: &Generated) -> TestResult {
    let part = wirecatch_engine::naming::partial_path(
        &scratch.downloads.join("large.bin"),
        wirecatch_engine::PART_EXT,
    );
    create_sparse(&part, LEN)?;
    write_resume_file(
        &wirecatch_engine::naming::partial_path(
            &scratch.downloads.join("large.bin"),
            wirecatch_engine::STATE_EXT,
        ),
        &file.saved_run(&server.url(NAME), &[(FETCH_FROM, LEN)]),
    )?;
    Ok(())
}

/// The file is at its final name at its full size, with the right bytes where they were fetched, and nothing below `FETCH_FROM` was asked for after the probe.
fn assert_tail_saved(scratch: &Scratch, seed: u64, stdout: &str) -> TestResult {
    assert!(stdout.contains("resumed"), "{stdout}");
    assert_eq!(scratch.files(), [NAME]);
    let path = scratch.downloads.join(NAME);
    assert_eq!(std::fs::metadata(&path)?.len(), LEN);
    if let Err(e) = check_kept(&path, &[(FETCH_FROM, LEN)], seed) {
        panic!("{e}");
    }
    Ok(())
}

fn asked_from(req: &Req) -> u64 {
    req.range.map_or(0, |(start, _)| start)
}

#[test]
fn a_run_continues_above_4_gib_over_parallel_connections() -> TestResult {
    let _turn = one_at_a_time();
    let scratch = Scratch::new("large-parallel");
    let file = Generated::new(1, LEN);
    let answers = file.clone();
    let server = FaultServer::start(move |req| answers.ranged(req));
    earlier_run(&scratch, &server, &file)?;
    server.hold_at(0);
    let run = cli(EXE, &scratch, &server.url(NAME));
    server.wait(
        "the probe and two fills before any body arrives",
        |_, requests| requests >= 3,
    );
    server.release();
    let ran = run.ended(BOUND);
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert_tail_saved(&scratch, 1, &ran.stdout)?;
    let mut log = server.log();
    log.sort_unstable_by_key(|seen| seen.req.no);
    assert_eq!(
        log[0].req.range,
        Some((0, None)),
        "expected the probe first"
    );
    let fills: Vec<u64> = log[1..].iter().map(|seen| asked_from(&seen.req)).collect();
    assert_ne!(fills[0], fills[1], "expected two separate fill offsets");
    assert!(
        fills.iter().all(|&start| start >= FETCH_FROM),
        "asked again below the bytes missing: {fills:?}"
    );
    Ok(())
}

/// A connection drops above the boundary, the process is killed, and what the resume file then says above 4 GiB is true and is not fetched again.
#[test]
fn a_run_dropped_and_killed_above_4_gib_continues_to_the_end() -> TestResult {
    let _turn = one_at_a_time();
    let scratch = Scratch::new("large-kill");
    let file = Generated::new(2, LEN);
    let answers = file.clone();
    let dropped = Arc::new(AtomicBool::new(false));
    let once = Arc::clone(&dropped);
    let server = FaultServer::start(move |req: &Req| {
        let mut plan = answers.ranged(req);
        if asked_from(req) > FOUR_GIB && !once.swap(true, Ordering::SeqCst) {
            plan.send = plan.send.min(MIB);
        }
        plan
    });
    earlier_run(&scratch, &server, &file)?;
    server.hold_at(TAIL / 2);
    let state = wirecatch_engine::naming::partial_path(
        &scratch.downloads.join("large.bin"),
        wirecatch_engine::STATE_EXT,
    );
    let part = wirecatch_engine::naming::partial_path(
        &scratch.downloads.join("large.bin"),
        wirecatch_engine::PART_EXT,
    );
    let mut run = cli(EXE, &scratch, &server.url(NAME));
    let above = |kept: Vec<(u64, u64)>| -> Vec<(u64, u64)> {
        kept.into_iter()
            .map(|(start, end)| (start.max(FETCH_FROM), end))
            .filter(|&(start, end)| start < end)
            .collect()
    };
    wait_for("kept bytes above 4 GiB", || {
        kept_now(&state, LEN)
            .map(above)
            .filter(|kept| !kept.is_empty())
    });
    run.kill();
    assert!(dropped.load(Ordering::SeqCst), "no connection was dropped");
    let mut kept = above(kept_now(&state, LEN).expect("the kill lost the checkpoint"));
    assert!(!kept.is_empty(), "no saved tail after the kill");
    if let Err(e) = check_kept(&part, &kept, 2) {
        panic!("{e}");
    }
    server.release();

    let before = server.log().len();
    let ran = cli(EXE, &scratch, &server.url(NAME)).ended(BOUND);
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert_tail_saved(&scratch, 2, &ran.stdout)?;
    let log = server.log();
    let restarted = &log[before..];
    assert!(
        restarted.len() > 1,
        "no fill after the probe: {restarted:?}"
    );
    assert_eq!(asked_from(&restarted[0].req), 0, "expected the probe first");
    // The sparse prefix was already complete before the killed run.
    kept.push((0, FETCH_FROM));
    let again = fills_overlapping(restarted, &kept, LEN);
    assert!(
        again.is_empty(),
        "asked again from {again:?}, kept {kept:?}"
    );
    Ok(())
}
