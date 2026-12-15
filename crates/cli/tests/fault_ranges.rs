//! Servers whose byte ranges do not work as advertised, through the real command line.

use std::time::Duration;

use wirecatch_engine::Error;
use wirecatch_test_support::PATIENCE;
use wirecatch_test_support::faults::{
    Ended, FaultServer, Generated, Plan, Req, Scratch, cli, safe_end,
};

const EXE: &str = env!("CARGO_BIN_EXE_wirecatch");
const MIB: u64 = 1024 * 1024;
const LEN: u64 = 32 * MIB;
const BOUND: Duration = PATIENCE.saturating_mul(2);

fn run(name: &str, server: &FaultServer, seed: u64) -> (Ended, String) {
    let scratch = Scratch::new(name);
    let ran = cli(EXE, &scratch, &server.url("f.bin")).ended(BOUND);
    let ended = safe_end(&ran, &scratch, "f.bin", seed, LEN);
    if ended == Ended::Exact {
        assert_eq!(scratch.files(), ["f.bin"], "partial files left behind");
    }
    (ended, ran.stderr)
}

fn first_piece(file: &Generated, req: &Req) -> Plan {
    let mut head = req.clone();
    if let Some((0, end)) = req.range {
        head.range = Some((0, Some(end.unwrap_or(MIB / 4).min(MIB / 4))));
    }
    file.ranged(&head)
}

fn refuses_wrong_range(
    name: &str,
    server: &FaultServer,
    seed: u64,
    status: u16,
    returned: impl Fn(u64) -> Option<u64>,
) {
    let (end, error) = run(name, server, seed);
    assert_eq!(end, Ended::Refused, "{error}");
    let answers = server.log();
    assert!(
        answers
            .iter()
            .any(|answer| answer.req.no == 0 && answer.status == 206),
        "no valid first response: {answers:?}",
    );
    assert!(
        answers.iter().any(|answer| {
            answer.req.no > 0
                && answer.status == status
                && answer.req.range.is_some_and(|(expected, _)| {
                    error.contains(
                        &Error::RangeNotHonored {
                            expected,
                            got: returned(expected),
                        }
                        .to_string(),
                    )
                })
        }),
        "no ranged response reflected in the refusal: {answers:?}; {error}",
    );
}

#[test]
fn ranges_advertised_but_every_answer_is_the_whole_file() {
    let file = Generated::new(1, LEN);
    let server = FaultServer::start(move |_| file.whole().header("Accept-Ranges", "bytes"));
    assert_eq!(run("advertised", &server, 1).0, Ended::Exact);
}

#[test]
fn the_first_answer_is_partial_and_later_ones_are_whole() {
    let file = Generated::new(2, LEN);
    let server = FaultServer::start(move |req| {
        if req.no == 0 {
            first_piece(&file, req)
        } else {
            file.whole()
        }
    });
    refuses_wrong_range("then-whole", &server, 2, 200, |_| None);
}

#[test]
fn partial_answers_start_at_another_offset_than_asked() {
    let file = Generated::new(3, LEN);
    let moved = |start: u64| start.saturating_sub(MIB);
    let server = FaultServer::start(move |req| {
        let Some((start, end)) = req.range else {
            return file.ranged(req);
        };
        if start == 0 {
            return first_piece(&file, req);
        }
        let mut asked = req.clone();
        asked.range = Some((moved(start), end));
        file.ranged(&asked)
    });
    refuses_wrong_range("other-offset", &server, 3, 206, |start| Some(moved(start)));
}

#[test]
fn partial_answers_without_a_content_range_header() {
    let file = Generated::new(4, LEN);
    let server = FaultServer::start(move |req| {
        if req.no == 0 {
            first_piece(&file, req)
        } else {
            file.ranged(req).without("Content-Range")
        }
    });
    refuses_wrong_range("no-content-range", &server, 4, 206, |_| None);
}
