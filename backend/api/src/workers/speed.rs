use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};

use common::metadata::Format;

/// What the files per second are counted over.
const WINDOW: Duration = Duration::from_secs(60);
/// Shortest time they are counted over, so one quick file is not a speed.
const SHORTEST: Duration = Duration::from_secs(1);
/// How many files the averages are of.
const AVERAGED: usize = 100;

/// The files processed in the last minute, and never fewer than the last 100
/// (design/pipeline.md), oldest first. In memory: it starts empty.
#[derive(Debug, Default)]
pub(crate) struct Processed(Mutex<VecDeque<File>>);

#[derive(Debug, Clone, Copy)]
struct File {
    format: Format,
    /// When its result was stored.
    at: Instant,
    /// Since its job was claimed.
    took: Duration,
}

/// How fast files are processed.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Speed {
    /// In the last minute; `None` with none.
    pub(crate) files_per_second: Option<f64>,
    /// The average time per file of the last 100; `None` with none.
    pub(crate) average: Option<Duration>,
    /// Of the photos among them.
    pub(crate) photo_average: Option<Duration>,
    /// Of the videos among them.
    pub(crate) video_average: Option<Duration>,
}

impl Processed {
    /// Adds a file stored at `now`, whose job `took` that long.
    pub(super) fn add(&self, format: Format, took: Duration, now: Instant) {
        let mut files = self.0.lock().expect("lock poisoned");
        files.push_back(File {
            format,
            at: now,
            took,
        });
        while files.len() > AVERAGED
            && files
                .front()
                .is_some_and(|file| now.saturating_duration_since(file.at) >= WINDOW)
        {
            files.pop_front();
        }
    }

    /// The speed at `now`.
    pub(crate) fn speed(&self, now: Instant) -> Speed {
        let files = self.0.lock().expect("lock poisoned");
        let mut count = 0_u32;
        // Since the first of them was claimed, so a queue that has just
        // started does not look slow.
        let mut span = SHORTEST;
        for file in files.iter().rev() {
            let age = now.saturating_duration_since(file.at);
            if age >= WINDOW {
                break;
            }
            count += 1;
            span = span.max(age.saturating_add(file.took)).min(WINDOW);
        }
        let last = || files.iter().rev().take(AVERAGED);
        Speed {
            files_per_second: (count > 0).then(|| f64::from(count) / span.as_secs_f64()),
            average: average(last()),
            photo_average: average(last().filter(|file| !file.format.is_video())),
            video_average: average(last().filter(|file| file.format.is_video())),
        }
    }
}

fn average<'a>(files: impl Iterator<Item = &'a File>) -> Option<Duration> {
    let (count, total) = files.fold((0_u32, Duration::ZERO), |(count, total), file| {
        (count + 1, total.saturating_add(file.took))
    });
    total.checked_div(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn rate(processed: &Processed, now: Instant) -> f64 {
        let rate = processed.speed(now).files_per_second;
        rate.expect("something was processed")
    }

    fn assert_near(got: f64, want: f64) {
        assert!((got - want).abs() < 1e-9, "{got} is not {want}");
    }

    #[test]
    fn nothing_processed_has_no_speed() {
        assert_eq!(
            Processed::default().speed(Instant::now()),
            Speed::default(),
            "every part is None"
        );
    }

    #[test]
    fn files_are_counted_since_the_first_claim_up_to_a_minute() {
        let processed = Processed::default();
        let start = Instant::now();
        // One after another, from the very start.
        for n in 1..=10 {
            processed.add(Format::Jpeg, 2 * SECOND, start + 2 * SECOND * n);
        }
        assert_near(rate(&processed, start + 20 * SECOND), 0.5);
        assert_near(rate(&processed, start + 40 * SECOND), 0.25);
        // Those of the seconds 12 to 20.
        assert_near(rate(&processed, start + 71 * SECOND), 5.0 / 60.0);
        let speed = processed.speed(start + 80 * SECOND);
        assert_eq!(speed.files_per_second, None, "all are a minute old");
        assert_eq!(speed.average, Some(2 * SECOND), "it stays");
    }

    #[test]
    fn one_quick_file_counts_over_a_second() {
        let processed = Processed::default();
        let now = Instant::now();
        processed.add(Format::Jpeg, SECOND / 100, now);
        assert_near(rate(&processed, now), 1.0);
    }

    #[test]
    fn the_averages_are_of_the_last_100() {
        let processed = Processed::default();
        let now = Instant::now();
        processed.add(Format::Mp4, 1000 * SECOND, now);
        for _ in 0..75 {
            processed.add(Format::Webp, SECOND, now);
        }
        for _ in 0..25 {
            processed.add(Format::Mov, 5 * SECOND, now);
        }
        let speed = processed.speed(now);
        assert_eq!(speed.average, Some(2 * SECOND), "{speed:?}");
        assert_eq!(speed.photo_average, Some(SECOND), "{speed:?}");
        assert_eq!(speed.video_average, Some(5 * SECOND), "{speed:?}");
    }

    #[test]
    fn it_keeps_the_last_minute_and_at_least_100() {
        let processed = Processed::default();
        let start = Instant::now();
        let kept = || processed.0.lock().expect("lock").len();
        for _ in 0..500 {
            processed.add(Format::Jpeg, SECOND, start);
        }
        assert_eq!(kept(), 500, "all of the last minute");
        assert_near(rate(&processed, start), 500.0);
        processed.add(Format::Jpeg, SECOND, start + WINDOW);
        assert_eq!(kept(), 100, "the rest are older");
    }
}
