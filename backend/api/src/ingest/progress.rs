//! The minimum progress of an upload body (design/ingest.md, upload gates):
//! less than 256 KiB in any 60 s window cuts it.

use std::{collections::VecDeque, time::Duration};

use tokio::time::Instant;

/// Least a body must bring in any window.
pub(super) const MIN_BYTES: u64 = 256 * 1024;
/// The window.
pub(super) const WINDOW: Duration = Duration::from_secs(60);
/// Bytes that arrive this close to the last ones are counted as arriving with
/// them, so the history holds about one entry per second of the window. It
/// can only bring the deadline forward, by at most this.
const GRAIN: Duration = Duration::from_secs(1);

/// How a body has been arriving.
#[derive(Debug)]
pub(super) struct Progress {
    started: Instant,
    received: u64,
    /// When bytes arrived, and the total received with them, oldest first:
    /// only those a window ending from now on may still need.
    arrivals: VecDeque<(Instant, u64)>,
}

impl Progress {
    /// A body whose first byte is awaited from `now`.
    pub(super) fn new(now: Instant) -> Self {
        Self {
            started: now,
            received: 0,
            arrivals: VecDeque::new(),
        }
    }

    /// Counts `bytes` that arrived at `now`.
    pub(super) fn record(&mut self, now: Instant, bytes: u64) {
        if bytes == 0 {
            return;
        }
        self.received = self.received.saturating_add(bytes);
        match self.arrivals.back_mut() {
            Some((at, total)) if now.saturating_duration_since(*at) < GRAIN => {
                *total = self.received;
            }
            _ => self.arrivals.push_back((now, self.received)),
        }
        // Bytes before the last `MIN_BYTES` no longer decide any window.
        if let Some(floor) = self.received.checked_sub(MIN_BYTES) {
            while self
                .arrivals
                .front()
                .is_some_and(|&(_, total)| total <= floor)
            {
                self.arrivals.pop_front();
            }
        }
    }

    /// When the body is cut if nothing more arrives: once the window ending
    /// then holds less than `MIN_BYTES`, that is a window after the arrival
    /// where the last `MIN_BYTES` began, or after the start before there
    /// are that many.
    pub(super) fn deadline(&self) -> Instant {
        let since = if self.received < MIN_BYTES {
            self.started
        } else {
            self.arrivals.front().map_or(self.started, |&(at, _)| at)
        };
        since + WINDOW
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIB: u64 = 1024;

    fn at(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    #[test]
    fn a_body_has_a_window_for_its_first_256_kib() {
        let start = Instant::now();
        let mut progress = Progress::new(start);
        assert_eq!(progress.deadline(), at(start, 60_000));
        progress.record(at(start, 10_000), 255 * KIB);
        assert_eq!(progress.deadline(), at(start, 60_000), "still short");
        progress.record(at(start, 50_000), KIB);
        assert_eq!(
            progress.deadline(),
            at(start, 70_000),
            "after the first arrival"
        );
    }

    #[test]
    fn the_deadline_is_a_window_after_the_last_256_kib_began() {
        let start = Instant::now();
        let mut progress = Progress::new(start);
        progress.record(at(start, 1_000), 200 * KIB);
        progress.record(at(start, 20_000), 100 * KIB);
        // The last 256 KiB began inside the first arrival.
        assert_eq!(progress.deadline(), at(start, 61_000));
        progress.record(at(start, 40_000), 200 * KIB);
        // 300 KiB in the last two arrivals: the first one no longer counts.
        assert_eq!(progress.deadline(), at(start, 80_000));
        progress.record(at(start, 41_000), 300 * KIB);
        assert_eq!(progress.deadline(), at(start, 101_000), "only the last");
    }

    #[test]
    fn a_trickle_cannot_keep_a_body_alive() {
        let start = Instant::now();
        let mut progress = Progress::new(start);
        progress.record(start, 256 * KIB);
        // One KiB every 5 s is 12 KiB a minute.
        for second in (5..=60).step_by(5) {
            progress.record(at(start, second * 1_000), KIB);
            assert_eq!(progress.deadline(), at(start, 60_000), "{second} s");
        }
    }

    #[test]
    fn a_steady_body_moves_its_deadline_and_keeps_a_short_history() {
        let start = Instant::now();
        let mut progress = Progress::new(start);
        // 8 KiB every 100 ms for ten minutes: 80 KiB/s.
        for tick in 1..=6_000 {
            progress.record(at(start, tick * 100), 8 * KIB);
            assert!(progress.deadline() > at(start, tick * 100), "{tick}");
            assert!(progress.arrivals.len() <= 5, "{}", progress.arrivals.len());
        }
        // The last 256 KiB took 3.2 s, counted from the second they began in.
        let deadline = progress.deadline();
        assert!(
            deadline >= at(start, 600_000 - 4_100 + 60_000),
            "{deadline:?}"
        );
        assert!(
            deadline <= at(start, 600_000 - 3_100 + 60_000),
            "{deadline:?}"
        );
    }

    #[test]
    fn empty_arrivals_change_nothing() {
        let start = Instant::now();
        let mut progress = Progress::new(start);
        progress.record(at(start, 30_000), 0);
        assert!(progress.arrivals.is_empty());
        assert_eq!(progress.deadline(), at(start, 60_000));
    }
}
