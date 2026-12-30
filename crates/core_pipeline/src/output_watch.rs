//! How long to wait before the sound output is tried again.
//!
//! Plain values and `Instant`s the caller passes in: no cpal, no threads, no
//! clock calls in here, so the rules can be tested without a sound device.
//! The next task (B) uses this from `AudioPlaybackStream`.

use std::time::{Duration, Instant};

/// How long an output has to work before losing it counts as new.
const WORKED_LONG_ENOUGH: Duration = Duration::from_secs(10);

/// The waits between tries, in order; the last one repeats for ever.
const WAITS: [Duration; 4] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];

/// What to do after the output was found dead, or could not be opened at
/// program start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loss {
    /// How long to wait before the first try.
    pub wait: Duration,
    /// Whether this loss is to be logged as if the output had never been
    /// there: true when no output was opened before, or when the last one
    /// had worked for [`WORKED_LONG_ENOUGH`] or more.
    pub counts_as_new: bool,
}

/// The pause between tries to open the sound output again.
#[derive(Debug, Clone)]
pub struct RetryPause {
    /// Index into [`WAITS`] of the wait to hand out next; `lost` and `failed`
    /// both move it on, so the waits grow 500 ms, 1 s, 2 s, 4 s, 4 s, ...
    next: usize,
    /// When the last open succeeded, if one did.
    opened_at: Option<Instant>,
    /// Whether the last loss counted as new and no open has happened since.
    awaiting_log: bool,
}

impl RetryPause {
    /// A pause that has seen nothing yet.
    pub fn new() -> Self {
        Self {
            next: 0,
            opened_at: None,
            awaiting_log: false,
        }
    }

    /// The output is gone. Starts the waits again from the first one when the
    /// output had never been opened or had worked for long enough; otherwise
    /// the pause goes on growing from where it was.
    pub fn lost(&mut self, now: Instant) -> Loss {
        let counts_as_new = match self.opened_at {
            None => true,
            Some(at) => now.saturating_duration_since(at) >= WORKED_LONG_ENOUGH,
        };
        if counts_as_new {
            self.next = 0;
            self.awaiting_log = true;
        }
        let wait = WAITS[self.next];
        if self.next < WAITS.len() - 1 {
            self.next += 1;
        }
        Loss { wait, counts_as_new }
    }

    /// A try to open failed. Hands out the wait before the next try; the last
    /// one (4 s) repeats for ever.
    pub fn failed(&mut self) -> Duration {
        let wait = WAITS[self.next];
        if self.next < WAITS.len() - 1 {
            self.next += 1;
        }
        wait
    }

    /// A try succeeded. Returns true once for each loss that counted as new,
    /// on the first open after it; false otherwise.
    pub fn opened(&mut self, now: Instant) -> bool {
        self.opened_at = Some(now);
        if self.awaiting_log {
            self.awaiting_log = false;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A time `secs` after the moment the test starts from. No test sleeps.
    fn at(secs: u64) -> Instant {
        // One start for all calls, so the gaps between two times are exact.
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *START.get_or_init(Instant::now) + Duration::from_secs(secs)
    }

    #[test]
    fn a_fresh_pause_logs_nothing() {
        let mut p = RetryPause::new();
        assert!(!p.opened(at(0)), "lost was never called");
    }

    #[test]
    fn the_first_loss_waits_half_a_second_and_counts_as_new() {
        let mut p = RetryPause::new();
        let loss = p.lost(at(0));
        assert_eq!(loss.wait, Duration::from_millis(500));
        assert!(loss.counts_as_new, "no output was opened before");
    }

    #[test]
    fn after_a_new_loss_the_waits_grow_to_four_seconds() {
        // Rule 1: lost returns 500 ms; each failed try to open waits longer,
        // 1 s, 2 s, 4 s, and 4 s for ever.
        let mut p = RetryPause::new();
        assert_eq!(p.lost(at(0)).wait, Duration::from_millis(500));
        assert_eq!(p.failed(), Duration::from_secs(1));
        assert_eq!(p.failed(), Duration::from_secs(2));
        assert_eq!(p.failed(), Duration::from_secs(4));
        for _ in 0..5 {
            assert_eq!(p.failed(), Duration::from_secs(4), "4 s for ever");
        }
    }

    #[test]
    fn the_waits_follow_the_example_in_the_rules() {
        // Rule 3: lost -> 500 ms, opened, lost 2 s later -> 1 s, opened,
        // lost 3 s later -> 2 s, then 4 s for ever.
        let mut p = RetryPause::new();
        assert_eq!(p.lost(at(0)).wait, Duration::from_millis(500));
        assert!(p.opened(at(1)));

        let loss = p.lost(at(3));
        assert!(!loss.counts_as_new);
        assert_eq!(loss.wait, Duration::from_secs(1));
        assert!(!p.opened(at(4)), "a loss that is not new logs nothing");

        let loss = p.lost(at(7));
        assert!(!loss.counts_as_new);
        assert_eq!(loss.wait, Duration::from_secs(2));
        assert!(!p.opened(at(8)));

        assert_eq!(p.failed(), Duration::from_secs(4));
        assert_eq!(p.failed(), Duration::from_secs(4));
    }

    #[test]
    fn an_output_that_worked_ten_seconds_counts_as_new() {
        let mut p = RetryPause::new();
        assert_eq!(p.lost(at(0)).wait, Duration::from_millis(500));
        assert!(p.opened(at(1)));

        // 10 s of work: the loss counts as new and the waits start again.
        let loss = p.lost(at(11));
        assert!(loss.counts_as_new);
        assert_eq!(loss.wait, Duration::from_millis(500));
        assert!(p.opened(at(12)), "the first open after it");
        assert!(!p.opened(at(13)), "and only once");
    }

    #[test]
    fn ten_seconds_exactly_still_counts_as_new() {
        let mut p = RetryPause::new();
        let _ = p.lost(at(0));
        assert!(p.opened(at(1)));
        assert!(p.lost(at(11)).counts_as_new, "exactly 10 s");
    }

    #[test]
    fn just_below_ten_seconds_does_not_count_as_new() {
        let mut p = RetryPause::new();
        assert_eq!(p.lost(at(0)).wait, Duration::from_millis(500));
        assert!(p.opened(at(1)));

        let loss = p.lost(at(10));
        assert!(!loss.counts_as_new, "9 s of work is not long enough");
        assert_eq!(loss.wait, Duration::from_secs(1), "pause keeps growing");
        assert!(!p.opened(at(11)), "nothing new to log");
        assert_eq!(p.failed(), Duration::from_secs(2));
    }

    #[test]
    fn short_losses_go_on_growing_from_where_they_were() {
        let mut p = RetryPause::new();
        assert_eq!(p.lost(at(0)).wait, Duration::from_millis(500));
        assert!(p.opened(at(1)));

        let loss = p.lost(at(3));
        assert!(!loss.counts_as_new);
        assert_eq!(loss.wait, Duration::from_secs(1));
        assert!(!p.opened(at(4)));

        let loss = p.lost(at(6));
        assert!(!loss.counts_as_new);
        assert_eq!(loss.wait, Duration::from_secs(2));
        assert!(!p.opened(at(7)));

        assert_eq!(p.failed(), Duration::from_secs(4));
        assert_eq!(p.failed(), Duration::from_secs(4));
    }

    #[test]
    fn the_log_line_comes_once_per_new_loss() {
        let mut p = RetryPause::new();
        assert!(p.lost(at(0)).counts_as_new);
        assert!(p.opened(at(1)), "the first open after the loss");
        assert!(!p.opened(at(2)), "and only once");

        assert!(p.lost(at(20)).counts_as_new);
        assert!(p.opened(at(21)));
        assert!(!p.opened(at(22)));
    }

    #[test]
    fn a_loss_that_is_not_new_logs_nothing_even_after_a_new_one() {
        let mut p = RetryPause::new();
        assert!(p.lost(at(0)).counts_as_new);
        assert!(p.opened(at(1)));
        assert!(!p.lost(at(2)).counts_as_new);
        assert!(!p.opened(at(3)), "the pause grows, nothing to log");
    }

    #[test]
    fn a_new_loss_after_short_openings_starts_the_waits_again() {
        let mut p = RetryPause::new();
        assert_eq!(p.lost(at(0)).wait, Duration::from_millis(500));
        assert!(p.opened(at(2)));

        let loss = p.lost(at(3));
        assert!(!loss.counts_as_new);
        assert_eq!(loss.wait, Duration::from_secs(1));
        assert!(!p.opened(at(4)));

        assert!(p.lost(at(30)).counts_as_new, "26 s of work");
        assert_eq!(p.failed(), Duration::from_secs(1));
        assert_eq!(p.failed(), Duration::from_secs(2));
        assert_eq!(p.failed(), Duration::from_secs(4));
    }
}
