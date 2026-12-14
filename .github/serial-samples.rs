// Appended only to the test helper in the disposable diagnostic checkout.
// Accumulate on the thread polling the test body. No per-block output or I/O.
pub mod profile {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::io::Write;
    use std::time::Instant;

    thread_local! {
        static SAMPLES: RefCell<BTreeMap<&'static str, (u128, u64)>> = RefCell::default();
    }

    pub fn record(key: &'static str, value: u128) {
        SAMPLES.with_borrow_mut(|s| {
            let row = s.entry(key).or_default();
            row.0 += value;
            row.1 += 1;
        });
    }

    pub struct Span(&'static str, Instant);

    pub fn time(name: &'static str) -> Span {
        Span(name, Instant::now())
    }

    impl Drop for Span {
        fn drop(&mut self) {
            record(self.0, self.1.elapsed().as_micros());
        }
    }

    pub struct Case(&'static str, Instant, Option<Instant>);

    pub fn case(name: &'static str) -> Case {
        SAMPLES.with_borrow_mut(BTreeMap::clear);
        Case(name, Instant::now(), None)
    }

    impl Case {
        pub fn teardown(&mut self) {
            self.2 = Some(Instant::now());
        }
    }

    impl Drop for Case {
        fn drop(&mut self) {
            if let Some(start) = self.2 {
                record("teardown", start.elapsed().as_micros());
            }
            record("body", self.1.elapsed().as_micros());
            let fields = SAMPLES.with_borrow(|s| {
                s.iter().map(|(k,(us,count))| format!("{k}={us}/{count}"))
                    .collect::<Vec<_>>().join(" ")
            });
            let _ = writeln!(std::io::stdout().lock(), "SAMPLE {} {}", self.0, fields);
        }
    }
}
