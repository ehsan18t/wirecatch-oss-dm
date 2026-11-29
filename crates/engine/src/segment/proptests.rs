//! Property tests for the segment table: random sequences of acquire, claim,
//! flush and release, driven the way workers drive the table, must keep the
//! table consistent after every step and still finish the whole file.

use proptest::prelude::*;

use super::*;

const WORKERS: usize = 4;

#[derive(Debug, Clone)]
enum Op {
    /// An idle worker asks for work.
    Acquire(usize),
    /// A worker receives this many bytes.
    Claim(usize, u64),
    /// A worker's pending write completes, covering this percentage of what it
    /// has claimed but not yet written.
    Flush(usize, u8),
    /// A write lands after one that failed: it starts above the flushed offset.
    Gap(usize),
    /// A worker gives its segment back (error, cancel or stepping back).
    Release(usize),
}

fn ops(max_claim: u64) -> impl Strategy<Value = Vec<Op>> {
    let op = prop_oneof![
        3 => (0..WORKERS).prop_map(Op::Acquire),
        4 => (0..WORKERS, 1..=max_claim).prop_map(|(w, n)| Op::Claim(w, n)),
        2 => (0..WORKERS, 0u8..=100).prop_map(|(w, p)| Op::Flush(w, p)),
        1 => (0..WORKERS).prop_map(Op::Gap),
        1 => (0..WORKERS).prop_map(Op::Release),
    ];
    prop::collection::vec(op, 0..200)
}

/// Sizes up to `small`, and the ones past 4 GiB up to the largest known size.
fn file_len(small: u64) -> impl Strategy<Value = u64> {
    prop_oneof![
        8 => 1..=small,
        1 => (1u64 << 32)..=(1u64 << 40),
        1 => Just(UNKNOWN_END - 1),
    ]
}

/// The smallest piece worth splitting off, up to sizes whose double does not fit in a `u64`.
fn min_split(small: u64) -> impl Strategy<Value = u64> {
    prop_oneof![
        8 => 1..=small,
        1 => Just(u64::MAX / 2),
        1 => Just(u64::MAX / 2 + 1),
        1 => Just(u64::MAX),
    ]
}

/// The table plus what the test knows independently of it.
struct Model {
    table: SegmentTable,
    /// The byte ranges the table must cover: the whole file for a fresh
    /// download, the saved ranges for a resumed one.
    file: Vec<ByteRange>,
    /// Where each segment started; segment indexes never change.
    starts: Vec<u64>,
    /// The segment each worker is working on.
    current: [Option<usize>; WORKERS],
    /// Bytes written so far, counted from the flush calls alone.
    written: u64,
}

impl Model {
    fn new(table: SegmentTable, file: Vec<ByteRange>) -> Self {
        let starts = table.segments.iter().map(|s| s.flushed).collect();
        Self {
            table,
            file,
            starts,
            current: [None; WORKERS],
            written: 0,
        }
    }

    fn file_bytes(&self) -> u64 {
        self.file.iter().map(|r| r.end - r.start).sum()
    }

    fn apply(&mut self, op: &Op) {
        match *op {
            Op::Acquire(w) => {
                if let Some(i) = self.current[w] {
                    let seg = &self.table.segments[i];
                    if seg.flushed < seg.end {
                        return;
                    }
                    // Done and written: the worker asks for more and stays the finished segment's owner.
                    self.current[w] = None;
                }
                let Some(a) = self.table.acquire(w) else {
                    return;
                };
                assert!(a.from < a.to, "empty assignment {a:?}");
                if a.index == self.starts.len() {
                    self.starts.push(a.from);
                }
                let seg = &self.table.segments[a.index];
                assert_eq!((seg.flushed, seg.claimed, seg.end), (a.from, a.from, a.to));
                assert!(
                    !self.current.contains(&Some(a.index)),
                    "segment {} handed to two workers",
                    a.index
                );
                self.current[w] = Some(a.index);
            }
            Op::Claim(w, len) => {
                let Some(i) = self.current[w] else { return };
                let before = self.table.segments[i].claimed;
                let (allowed, done) = self.table.claim(i, len);
                let seg = &self.table.segments[i];
                assert!(allowed <= len);
                assert_eq!(seg.claimed, before + allowed);
                assert_eq!(done, seg.claimed == seg.end);
            }
            Op::Flush(w, percent) => {
                let Some(i) = self.current[w] else { return };
                let seg = &self.table.segments[i];
                let pending = u128::from(seg.claimed - seg.flushed);
                let part = u64::try_from(pending * u128::from(percent) / 100).unwrap();
                self.flush_to(i, seg.flushed + part);
            }
            Op::Gap(w) => {
                let Some(i) = self.current[w] else { return };
                let seg = &self.table.segments[i];
                if seg.claimed <= seg.flushed {
                    return;
                }
                let before = seg.flushed;
                let gap = ByteRange {
                    start: before + 1,
                    end: seg.claimed,
                };
                self.table.mark_flushed(i, gap);
                assert_eq!(
                    self.table.segments[i].flushed, before,
                    "a write past a hole counted"
                );
            }
            Op::Release(w) => {
                let Some(i) = self.current[w].take() else {
                    return;
                };
                self.table.release(i);
            }
        }
    }

    fn flush_to(&mut self, index: usize, upto: u64) {
        let before = self.table.segments[index].flushed;
        self.table.mark_flushed(
            index,
            ByteRange {
                start: before,
                end: upto,
            },
        );
        let after = self.table.segments[index].flushed;
        assert!(after >= before, "flushed offset went backwards");
        self.written += after - before;
    }

    fn check(&self) {
        let segs = &self.table.segments;
        assert_eq!(segs.len(), self.starts.len());

        // Offsets are ordered inside every segment.
        for (i, s) in segs.iter().enumerate() {
            assert!(
                self.starts[i] <= s.flushed && s.flushed <= s.claimed && s.claimed <= s.end,
                "segment {i}: start {} flushed {} claimed {} end {}",
                self.starts[i],
                s.flushed,
                s.claimed,
                s.end
            );
        }

        // Every busy worker owns its segment.
        for (w, current) in self.current.iter().enumerate() {
            if let Some(i) = current {
                assert_eq!(segs[*i].owner, Some(w));
            }
        }

        // Segments never overlap and together cover exactly the file: each lies
        // inside one file range, they are disjoint, and their lengths add up.
        let mut spans: Vec<(u64, u64)> = segs
            .iter()
            .enumerate()
            .map(|(i, s)| (self.starts[i], s.end))
            .collect();
        spans.sort_unstable();
        for (start, end) in &spans {
            assert!(start < end, "empty segment {start}..{end}");
            assert!(
                self.file.iter().any(|r| r.start <= *start && *end <= r.end),
                "segment {start}..{end} is outside the file"
            );
        }
        for pair in spans.windows(2) {
            assert!(pair[0].1 <= pair[1].0, "segments overlap: {pair:?}");
        }
        let covered: u64 = spans.iter().map(|(a, b)| b - a).sum();
        assert_eq!(covered, self.file_bytes(), "segments do not cover the file");

        // Written bytes as the table sees them match what was flushed.
        let flushed: u64 = segs
            .iter()
            .enumerate()
            .map(|(i, s)| s.flushed - self.starts[i])
            .sum();
        assert_eq!(flushed, self.written);

        // What the resume file would store: sorted, disjoint, and together with
        // the written bytes exactly the file.
        let remaining = self.table.remaining();
        for pair in remaining.windows(2) {
            assert!(pair[0].end <= pair[1].start, "remaining overlaps: {pair:?}");
        }
        let remaining_sum: u64 = remaining.iter().map(|r| r.end - r.start).sum();
        assert_eq!(remaining_sum, self.table.remaining_bytes());
        assert_eq!(
            self.table.remaining_bytes() + self.written,
            self.file_bytes()
        );
        assert_eq!(self.table.is_complete(), self.table.remaining_bytes() == 0);
    }

    /// Lets every worker run to the end with no more failures; the file must
    /// then be complete with every byte written exactly once.
    fn drain(&mut self) {
        loop {
            let mut busy = false;
            for w in 0..WORKERS {
                self.apply(&Op::Acquire(w));
                let Some(i) = self.current[w] else { continue };
                let seg = &self.table.segments[i];
                if seg.flushed == seg.end {
                    continue;
                }
                busy = true;
                self.apply(&Op::Claim(w, u64::MAX / 2));
                self.apply(&Op::Flush(w, 100));
                self.check();
            }
            if !busy {
                break;
            }
        }
        assert!(
            self.table.is_complete(),
            "work left over: {:?}",
            self.table.remaining()
        );
        assert_eq!(self.written, self.file_bytes());
    }
}

/// Random disjoint ranges inside a file, some of them empty, or none: the parts a resumed download still needs.
fn saved_ranges() -> impl Strategy<Value = Vec<ByteRange>> {
    let cut = (
        file_len(4_000_000),
        prop::collection::vec(any::<u64>(), 0..10),
        prop::collection::vec(any::<prop::sample::Index>(), 0..3),
    )
        .prop_map(|(len, cuts, twice)| {
            let mut points: Vec<u64> = cuts.into_iter().map(|c| c % (len + 1)).collect();
            points.push(0);
            points.push(len);
            for at in twice {
                points.push(points[at.index(points.len())]);
            }
            points.sort_unstable();
            points
                .windows(2)
                .step_by(2)
                .map(|w| ByteRange {
                    start: w[0],
                    end: w[1],
                })
                .collect()
        });
    prop_oneof![9 => cut, 1 => Just(Vec::new())]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn fresh_table_stays_consistent(
        len in file_len(8_000_000),
        min_split in min_split(1_000_000),
        ops in ops(2_000_000),
    ) {
        let mut model = Model::new(
            SegmentTable::new(Some(len), min_split),
            vec![ByteRange { start: 0, end: len }],
        );
        model.check();
        for op in &ops {
            model.apply(op);
            model.check();
        }
        model.drain();
        prop_assert_eq!(model.table.file_len(), len);
    }

    /// One connection fetches its segment in requests of at most `limit` bytes
    /// while other connections keep taking the upper half of what it has not
    /// received yet. Every request starts where the connection got to, asks
    /// for at most `limit` bytes, stays inside the segment as it was when the
    /// request was sent, and together the requests fetch the segment exactly
    /// once, however it shrinks.
    #[test]
    fn limited_requests_cover_a_shrinking_segment(
        len in 1u64..=8_000_000,
        limit in 1u64..=3_000_000,
        min_split in min_split(500_000),
        steps in prop::collection::vec((1u64..=1_000_000, any::<bool>()), 1..300),
    ) {
        let mut table = SegmentTable::new(Some(len), min_split);
        let first = table.acquire(0).unwrap();
        let mut steps = steps.into_iter().cycle();
        let mut other = 1;
        let mut requests = 0u64;
        let mut received = 0u64;
        loop {
            let (from, to) = table.position(first.index);
            if from >= to {
                break;
            }
            let end = request_end(from, to, Some(limit));
            prop_assert!(from < end && end <= to && end - from <= limit);
            requests += 1;
            prop_assert!(requests <= len, "more requests than bytes");
            // The body of `[from, end)` arrives in pieces; meanwhile other
            // connections may take part of the segment.
            let mut at = from;
            loop {
                let (step, split) = steps.next().unwrap();
                if split && table.acquire(other).is_some() {
                    other += 1;
                }
                let (allowed, done) = table.claim(first.index, step.min(end - at));
                at += allowed;
                received += allowed;
                prop_assert_eq!(table.position(first.index).0, at);
                if done {
                    break;
                }
                if at == end {
                    // The request's body ended; the next one picks up from here.
                    break;
                }
            }
        }
        let (claimed, end) = table.position(first.index);
        prop_assert_eq!(claimed, end);
        prop_assert_eq!(received, end - first.from);
    }

    #[test]
    fn request_end_respects_the_limit(
        (from, to) in (0..UNKNOWN_END - 1).prop_flat_map(|from| (Just(from), from + 1..UNKNOWN_END)),
        limit in prop::option::of(prop_oneof![0..=u64::MAX / 4, u64::MAX - 1..=u64::MAX]),
    ) {
        let end = request_end(from, to, limit);
        prop_assert!(from < end && end <= to);
        match limit {
            Some(n) if n > 0 => prop_assert!(end - from == n || (end == to && to - from < n)),
            _ => prop_assert_eq!(end, to),
        }
        // A range of unknown length is never cut.
        prop_assert_eq!(request_end(from, UNKNOWN_END, limit), UNKNOWN_END);
    }

    #[test]
    fn resumed_table_stays_consistent(
        saved in saved_ranges(),
        min_split in min_split(500_000),
        ops in ops(1_000_000),
    ) {
        let mut model = Model::new(SegmentTable::from_remaining(&saved, min_split), saved.clone());
        model.check();
        for op in &ops {
            model.apply(op);
            model.check();
        }
        model.drain();
    }
}
