//! Servers that say a wrong size, through the real command line.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wirecatch_engine::{Error, IoAction};
use wirecatch_test_support::PATIENCE;
use wirecatch_test_support::faults::{Ended, FaultServer, Generated, Req, Scratch, cli, safe_end};

const EXE: &str = env!("CARGO_BIN_EXE_wirecatch");
const MIB: u64 = 1024 * 1024;
const LEN: u64 = 16 * MIB;
// The first attempt without progress and the CLI's six default retries.
const NO_PROGRESS_ATTEMPTS: usize = 7;
const BOUND: Duration = PATIENCE.saturating_mul(2);

fn exact(name: &str, server: &FaultServer, seed: u64) {
    let scratch = Scratch::new(name);
    let ran = cli(EXE, &scratch, &server.url("f.bin")).ended(BOUND);
    assert_eq!(
        safe_end(&ran, &scratch, "f.bin", seed, LEN),
        Ended::Exact,
        "{}",
        ran.stderr
    );
    assert_eq!(scratch.files(), ["f.bin"], "partial files left behind");
}

fn refused(name: &str, server: &FaultServer, seed: u64) -> String {
    let scratch = Scratch::new(name);
    let ran = cli(EXE, &scratch, &server.url("f.bin")).ended(BOUND);
    assert_eq!(safe_end(&ran, &scratch, "f.bin", seed, LEN), Ended::Refused);
    ran.stderr
}

fn refused_after_cutoff(name: &str, server: &FaultServer, seed: u64) {
    let error = refused(name, server, seed);
    // Only the first answer advances the download.
    let answers = server.log();
    assert_eq!(answers.len(), 1 + NO_PROGRESS_ATTEMPTS, "{error}");
    for answer in &answers {
        assert_eq!(answer.status, 200, "{error}");
        assert_eq!(
            answer.req.sent_before,
            answer.req.no as u64 * (LEN / 3),
            "{error}"
        );
    }
    assert_eq!(server.sent(), answers.len() as u64 * (LEN / 3), "{error}");
}

fn refused_past_end(name: &str, server: &FaultServer, seed: u64) {
    let error = refused(name, server, seed);
    assert!(
        server.log().iter().any(|seen| seen.status == 416),
        "no request past the real end: {error}"
    );
    assert!(error.contains(&Error::RemoteChanged.to_string()), "{error}");
}

#[test]
fn content_length_larger_than_the_body_once() {
    const CUTOFF: u64 = MIB / 8;
    let file = Generated::new(1, LEN);
    let server = FaultServer::start(move |req| {
        let mut plan = file.ranged(req);
        if req.no == 0 {
            plan.send = CUTOFF;
        }
        plan
    });
    exact("short-once", &server, 1);
    let answers = server.log();
    assert!(
        answers.iter().any(|answer| {
            answer.req.no > 0
                && answer.status == 206
                && answer.req.range.is_some_and(|(start, _)| start == CUTOFF)
        }),
        "the missing range at the cutoff was never requested: {answers:?}",
    );
}

#[test]
fn content_length_larger_than_the_body_once_without_ranges() {
    let arrivals = Arc::new(Mutex::new(Vec::new()));
    let seen = arrivals.clone();
    let file = Generated::new(2, LEN);
    let server = FaultServer::start(move |req| {
        seen.lock().unwrap().push(Instant::now());
        let mut plan = file.whole();
        if req.no == 0 {
            plan.send = LEN / 3;
        }
        plan
    });
    exact("short-once-whole", &server, 2);
    let arrivals = arrivals.lock().unwrap();
    assert_eq!(arrivals.len(), 2);
    let gap = arrivals[1] - arrivals[0];
    assert!(
        gap >= Duration::from_millis(500),
        "first retry after {gap:?}"
    );
}

#[test]
fn content_length_larger_than_the_body_every_time_is_refused() {
    let file = Generated::new(3, LEN);
    let server = FaultServer::start(move |_| {
        let mut plan = file.whole();
        plan.send = LEN / 3;
        plan
    });
    refused_after_cutoff("short-always", &server, 3);
}

/// The server says `CLAIM` bytes but has only `LEN`: its answers end at the real end, cut off, and past it there is a 416.
#[test]
fn a_size_larger_than_the_real_file_is_refused() {
    const CLAIM: u64 = LEN + 2 * MIB;
    let file = Generated::new(4, LEN);
    let server = FaultServer::start(move |req: &Req| {
        let Some((start, end)) = req.range else {
            return file.ranged(req);
        };
        if start >= LEN {
            return file
                .ranged(req)
                .header("Content-Range", format!("bytes */{LEN}"));
        }
        let end = end.unwrap_or(CLAIM).min(CLAIM);
        let mut asked = req.clone();
        asked.range = Some((start, Some(end.min(LEN))));
        let mut plan = file.ranged(&asked);
        plan.send = end.min(LEN) - start;
        plan.header(
            "Content-Range",
            format!("bytes {start}-{}/{CLAIM}", end - 1),
        )
        .header("Content-Length", (end - start).to_string())
    });
    refused_past_end("claim-larger", &server, 4);
}

/// The same, with answers that end cleanly at the real end, and a past-the-end answer that keeps to the claimed size.
#[test]
fn a_size_larger_than_the_real_file_with_clean_answers_is_refused() {
    const CLAIM: u64 = LEN + 2 * MIB;
    let file = Generated::new(5, LEN);
    let server = FaultServer::start(move |req: &Req| {
        let Some((start, end)) = req.range else {
            return file.ranged(req);
        };
        if start >= LEN {
            return file
                .ranged(req)
                .header("Content-Range", format!("bytes */{CLAIM}"));
        }
        let end = end.unwrap_or(CLAIM).min(LEN);
        let mut asked = req.clone();
        asked.range = Some((start, Some(end)));
        file.ranged(&asked).header(
            "Content-Range",
            format!("bytes {start}-{}/{CLAIM}", end - 1),
        )
    });
    refused_past_end("claim-larger-clean", &server, 5);
}

#[test]
fn the_size_in_later_answers_differs_from_the_first() {
    let file = Generated::new(6, LEN);
    let server = FaultServer::start(move |req: &Req| {
        let plan = file.ranged(req);
        match req.range {
            Some((start, end)) if req.no > 0 => {
                let end = end.unwrap_or(LEN).min(LEN);
                plan.header(
                    "Content-Range",
                    format!("bytes {start}-{}/{}", end - 1, LEN + MIB),
                )
            }
            _ => plan,
        }
    });
    let error = refused("total-differs", &server, 6);
    assert!(
        server
            .log()
            .iter()
            .any(|seen| seen.req.no > 0 && seen.status == 206),
        "no answer with the changed total: {error}"
    );
    assert!(error.contains(&Error::RemoteChanged.to_string()), "{error}");
}

/// A range request answered to the end of the file, as servers that ignore the last byte of a range do.
#[test]
fn answers_longer_than_the_range_asked_for() {
    let file = Generated::new(7, LEN);
    let server = FaultServer::start(move |req: &Req| {
        let mut open = req.clone();
        open.range = req.range.map(|(start, _)| (start, None));
        file.ranged(&open)
    });
    exact("longer-answers", &server, 7);
    let answers = server.log();
    assert!(
        answers.iter().any(|answer| {
            answer.status == 206
                && answer
                    .req
                    .range
                    .is_some_and(|(_, end)| end.is_some_and(|end| end < LEN))
        }),
        "no reply ran past the requested range: {answers:?}",
    );
}

#[test]
fn every_answer_is_short_with_matching_headers() {
    const PIECE: u64 = 256 * 1024;
    let file = Generated::new(8, LEN);
    let server = FaultServer::start(move |req: &Req| {
        let mut short = req.clone();
        let start = req.range.map_or(0, |(start, _)| start);
        short.range = Some((start, Some((start + PIECE).min(LEN))));
        file.ranged(&short)
    });
    exact("always-short", &server, 8);
}

#[test]
fn content_range_promises_more_than_content_length() {
    let file = Generated::new(9, LEN);
    let server = FaultServer::start(move |req: &Req| {
        let mut plan = file.ranged(req);
        if plan.status == 206 && plan.send > 1024 {
            plan.send /= 2;
            let send = plan.send;
            plan = plan.header("Content-Length", send.to_string());
        }
        plan
    });
    exact("range-over-length", &server, 9);
}

/// The body runs on past the range its headers name, even past the end of the file.
#[test]
fn content_length_longer_than_content_range() {
    let file = Generated::new(10, LEN);
    let server = FaultServer::start(move |req: &Req| {
        let mut plan = file.ranged(req);
        if plan.status == 206 {
            plan.send += MIB;
            let send = plan.send;
            plan = plan.header("Content-Length", send.to_string());
        }
        plan
    });
    exact("length-over-range", &server, 10);
}

#[test]
fn a_chunked_answer_cut_off_once() {
    let file = Generated::new(11, LEN);
    let server = FaultServer::start(move |req: &Req| {
        let mut plan = file.chunked();
        if req.no == 0 {
            plan.send = LEN / 3;
            plan.cut_off = true;
        }
        plan
    });
    exact("chunked-once", &server, 11);
}

/// Nothing ties the retry to the first answer, so the run starts over from byte 0 rather than joining them.
#[test]
fn a_chunked_answer_without_validators_cut_off_once_starts_over() {
    const RETRY_SEED: u64 = 18;
    let first = Generated::new(16, LEN).without_validators();
    let retry = Generated::new(RETRY_SEED, LEN).without_validators();
    let server = FaultServer::start(move |req: &Req| {
        if req.no == 0 {
            let mut plan = first.chunked();
            plan.send = LEN / 3;
            plan.cut_off = true;
            plan
        } else {
            retry.chunked()
        }
    });
    exact("chunked-once-untagged", &server, RETRY_SEED);
    let answers = server.log();
    assert_eq!(answers.len(), 2, "{answers:?}");
    assert!(answers.iter().all(|answer| answer.status == 200));
    assert_eq!(server.sent(), LEN / 3 + LEN);
}

/// Starting over never gets further than the last attempt, which is not progress: the run ends.
#[test]
fn a_chunked_answer_without_validators_cut_off_every_time_is_refused() {
    let file = Generated::new(17, LEN).without_validators();
    let server = FaultServer::start(move |_| {
        let mut plan = file.chunked();
        plan.send = LEN / 3;
        plan.cut_off = true;
        plan
    });
    refused_after_cutoff("chunked-always-untagged", &server, 17);
}

#[test]
fn a_chunked_answer_cut_off_every_time_is_refused() {
    let file = Generated::new(12, LEN);
    let server = FaultServer::start(move |_| {
        let mut plan = file.chunked();
        plan.send = LEN / 3;
        plan.cut_off = true;
        plan
    });
    refused_after_cutoff("chunked-always", &server, 12);
}

/// Partial answers with matching headers and no bytes at all, forever: the run has to end.
#[test]
fn empty_partial_answers_forever_end_the_run() {
    let file = Generated::new(13, LEN);
    let server = FaultServer::start(move |req: &Req| {
        let mut plan = file.ranged(req);
        if req.no == 0 {
            plan.send = MIB;
        } else if plan.status == 206 {
            plan.send = 0;
            plan = plan.header("Content-Length", "0");
        }
        plan
    });
    let error = refused("empty-answers", &server, 13);
    assert_eq!(server.sent(), MIB, "{error}");
    // One connection must exhaust its retries. Others can step back, and
    // a new owner can try the same offset with a fresh budget.
    let mut attempts = BTreeMap::<_, usize>::new();
    for answer in server.log() {
        if answer.req.no != 0 {
            assert_eq!(answer.status, 206, "{error}");
            let (start, _) = answer.req.range.expect("a request for a range");
            *attempts.entry(start).or_default() += 1;
        }
    }
    assert!(
        attempts
            .values()
            .any(|&count| count >= NO_PROGRESS_ATTEMPTS),
        "no range exhausted its retries: {attempts:?}: {error}"
    );
}

/// A partial answer may be shorter than asked (RFC 9110, section 15.3.7) and its headers say where it ends: asking for the rest is normal work, not a failure to wait out.
#[test]
fn a_clean_short_answer_is_not_treated_as_a_failure() {
    const PIECE: u64 = 256 * 1024;
    let scratch = Scratch::new("short-clean");
    let file = Generated::new(14, LEN);
    let server = FaultServer::start(move |req: &Req| {
        let mut short = req.clone();
        let start = req.range.map_or(0, |(start, _)| start);
        short.range = Some((start, Some((start + PIECE).min(LEN))));
        file.ranged(&short)
    });
    let ran = cli(EXE, &scratch, &server.url("f.bin")).ended(BOUND);
    assert_eq!(safe_end(&ran, &scratch, "f.bin", 14, LEN), Ended::Exact);
    assert_eq!(scratch.files(), ["f.bin"], "partial files left behind");
    assert!(
        server.log().len() > 1,
        "no follow-up for the short response"
    );
    let waits = ran.stderr.matches("connection failed, retrying").count();
    println!(
        "{} requests, {waits} waits, {:?}",
        server.log().len(),
        ran.took
    );
    assert_eq!(waits, 0, "valid short answers were waited out as failures");
}

/// A size no disk holds: the run ends with an error and leaves nothing behind. The server stops at 64 MiB in total, so this writes next to nothing even if the size were accepted.
#[test]
fn a_size_no_disk_can_hold_is_refused() {
    const CLAIM: u64 = 1 << 50;
    let scratch = Scratch::new("huge");
    let file = Generated::new(15, CLAIM);
    let server = FaultServer::start(move |req: &Req| {
        let mut plan = file.ranged(req);
        plan.send = if req.sent_before >= 64 * MIB {
            0
        } else {
            plan.send.min(8 * MIB)
        };
        plan
    });
    let ran = cli(EXE, &scratch, &server.url("f.bin")).ended(BOUND);
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert!(
        server.log().iter().any(|seen| seen.status == 206),
        "the file size was never offered"
    );
    assert!(
        ran.stderr.contains(&IoAction::CreateFile.to_string()),
        "{}",
        ran.stderr
    );
    println!("{}\nfiles: {:?}", ran.stderr.trim(), scratch.files());
    assert!(
        scratch.files().is_empty(),
        "left behind: {:?}",
        scratch.files()
    );
}
