//! Wall-clock time, injected so schedules can be tested without waiting.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use wirecatch_protocol::UnixMillis;

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, ZonedDateTime};
use tokio::sync::watch;

/// A future returned by [`Clock::sleep_until`].
pub type Sleep<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// The longest the system clock sleeps in one go. The wall clock can jump (the
/// machine sleeps, the user changes the time, daylight saving starts), so waits are
/// cut into pieces short enough to notice.
const MAX_SYSTEM_SLEEP: Duration = Duration::from_secs(60);

/// Where the manager reads the time of day from.
///
/// Schedules use local wall-clock time; timestamps shown to the user use Unix time.
/// Production code uses [`SystemClock`]; tests use [`ManualClock`] and move time by
/// hand, so a schedule spanning hours is tested in milliseconds.
pub trait Clock: Send + Sync + 'static {
    /// The current local date and time, as shown on the user's own clock.
    fn local_now(&self) -> DateTime;

    /// The current moment, for timestamps.
    fn unix_millis(&self) -> UnixMillis;

    /// Waits until this clock shows `deadline` or later. May return early, so
    /// callers read the time again after waking.
    fn sleep_until(&self, deadline: DateTime) -> Sleep<'_>;
}

/// The real clock of the machine.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn local_now(&self) -> DateTime {
        ZonedDateTime::now().datetime()
    }

    fn unix_millis(&self) -> UnixMillis {
        UnixMillis(Timestamp::now().as_millisecond())
    }

    fn sleep_until(&self, deadline: DateTime) -> Sleep<'_> {
        let wait = Duration::try_from(self.local_now().duration_until(deadline))
            .unwrap_or(Duration::ZERO)
            .min(MAX_SYSTEM_SLEEP);
        Box::pin(tokio::time::sleep(wait))
    }
}

/// A clock that only moves when told to. Meant for tests and simulations.
#[derive(Debug)]
pub struct ManualClock {
    now: Mutex<DateTime>,
    moved: watch::Sender<()>,
}

impl ManualClock {
    /// A clock showing `now` as local time.
    #[must_use]
    pub fn new(now: DateTime) -> Self {
        Self {
            now: Mutex::new(now),
            moved: watch::Sender::new(()),
        }
    }

    /// Locks the time shown. A lock poisoned by a panic in another holder is
    /// taken over as it is: the time is replaced whole, so it is never half
    /// written, and release builds abort on panic, so there it cannot happen.
    fn now(&self) -> MutexGuard<'_, DateTime> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sets the clock to `now` and wakes everything sleeping on it.
    pub fn set(&self, now: DateTime) {
        *self.now() = now;
        self.moved.send_replace(());
    }

    /// Moves the clock forward by `by` and wakes everything sleeping on it.
    pub fn advance(&self, by: Span) {
        self.set(self.local_now() + by);
    }
}

impl Clock for ManualClock {
    fn local_now(&self) -> DateTime {
        *self.now()
    }

    fn unix_millis(&self) -> UnixMillis {
        // A civil time past what a timestamp can hold reads as the epoch.
        let at = TimeZone::UTC
            .to_timestamp(self.local_now())
            .unwrap_or_default();
        UnixMillis(at.as_millisecond())
    }

    fn sleep_until(&self, deadline: DateTime) -> Sleep<'_> {
        // Subscribing before the first check means a move between the two is not missed.
        let mut moved = self.moved.subscribe();
        Box::pin(async move {
            while self.local_now() < deadline {
                if moved.changed().await.is_err() {
                    return;
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::ToSpan as _;

    fn at(hour: i8, minute: i8) -> DateTime {
        jiff::civil::datetime(2026, 10, 12, hour, minute, 0, 0)
    }

    #[tokio::test]
    async fn manual_clock_sleeps_until_moved_past_the_deadline() {
        let clock = ManualClock::new(at(1, 0));
        let mut sleep = clock.sleep_until(at(1, 30));
        let short = Duration::from_millis(20);
        assert!(tokio::time::timeout(short, &mut sleep).await.is_err());

        clock.advance(10.minutes());
        assert!(tokio::time::timeout(short, &mut sleep).await.is_err());

        clock.advance(20.minutes());
        tokio::time::timeout(wirecatch_test_support::PATIENCE, sleep)
            .await
            .unwrap();
    }

    #[test]
    fn manual_clock_past_deadline_returns_at_once() {
        use std::task::{Context, Poll, Waker};

        let clock = ManualClock::new(at(2, 0));
        let mut sleep = clock.sleep_until(at(1, 0));
        let mut context = Context::from_waker(Waker::noop());

        assert_eq!(sleep.as_mut().poll(&mut context), Poll::Ready(()));
    }
}
