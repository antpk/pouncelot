//! How long to wait before the sound output is tried again, and the small
//! named thread that does the trying.
//!
//! `RetryPause` is plain values and `Instant`s the caller passes in: no cpal,
//! no threads, no clock calls in here, so the rules can be tested without a
//! sound device. `OutputWatch` is the thread half: it runs a step function on
//! a thread of its own and can always be stopped. The next task (B) uses
//! both from `AudioPlaybackStream`.

use std::sync::mpsc;
use std::thread;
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

/// How long `stop` waits for the watch thread to end before it gives up and
/// leaves the thread to end by itself.
const STOP_WAIT: Duration = Duration::from_secs(1);

/// A small named thread that calls a step function again and again and can
/// always be stopped.
///
/// The thread waits [`spawn`](Self::spawn)'s `first_wait`, calls `step`,
/// waits the `Duration` `step` returned, and goes on like that until stopped
/// or dropped. All waiting is a `recv_timeout` on a channel whose `Sender`
/// this struct holds, so [`stop`](Self::stop) ends a wait of any length at
/// once; the thread then ends without another call of `step`. `stop` waits at
/// most [`STOP_WAIT`] for the thread to end, then leaves it to end by itself.
pub struct OutputWatch {
    /// The wait channel's `Sender`. Dropping it ends any wait in the thread
    /// at once. `None` once [`stop`](Self::stop) has run, so a second `stop`
    /// does nothing and does not wait again, even when the first one ran out
    /// of time.
    stop_tx: Option<mpsc::Sender<()>>,
    /// The thread-ended channel's `Receiver`. The thread owns the `Sender`
    /// and drops it when it ends, which wakes `stop` up. `None` once
    /// [`stop`](Self::stop) has run.
    ended_rx: Option<mpsc::Receiver<()>>,
}

impl OutputWatch {
    /// Starts the named thread. It waits `first_wait`, calls `step`, waits
    /// the `Duration` `step` returned, and goes on until [`stop`](Self::stop)
    /// or drop ends it. `step` runs on the thread and is dropped by the
    /// thread when it ends.
    pub fn spawn(
        name: &str,
        first_wait: Duration,
        mut step: impl FnMut() -> Duration + Send + 'static,
    ) -> std::io::Result<Self> {
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (ended_tx, ended_rx) = mpsc::channel::<()>();
        thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                let mut wait = first_wait;
                loop {
                    // The disconnect is checked before `step` runs, so even
                    // a zero wait never keeps a stopped thread calling.
                    match stop_rx.recv_timeout(wait) {
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        // A message never arrives; anything else means the
                        // `Sender` was dropped: stopped.
                        Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                    wait = step();
                }
                // The closure is dropped by the thread when it ends, and so
                // is `ended_tx`, which wakes up `stop`.
                drop(step);
                drop(ended_tx);
            })?;
        Ok(Self {
            stop_tx: Some(stop_tx),
            ended_rx: Some(ended_rx),
        })
    }

    /// Stops the thread and waits at most [`STOP_WAIT`] for it to end. When
    /// the wait runs out, the thread is left to end by itself and one warning
    /// is logged. A second call does nothing and does not wait again.
    pub fn stop(&mut self) {
        if self.stop_tx.take().is_none() {
            return;
        }
        // `stop_tx` was dropped here: any wait in the thread ends at once.
        if let Some(ended_rx) = self.ended_rx.take() {
            match ended_rx.recv_timeout(STOP_WAIT) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    log::warn!(
                        "the sound output watch thread did not end within {STOP_WAIT:?}; \
                         leaving it to end by itself"
                    );
                }
            }
        }
    }
}

impl Drop for OutputWatch {
    fn drop(&mut self) {
        self.stop();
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

#[cfg(test)]
mod output_watch_tests {
    //! Tests of `OutputWatch`. None may depend on lucky timing: every wait
    //! is synchronised with channels and bounded by [`TEST_TIMEOUT`], so a
    //! hang fails instead of blocking the run; no test sleeps.

    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// Generous bound for every test wait.
    const TEST_TIMEOUT: Duration = Duration::from_secs(5);

    /// Signals the test when it is dropped, which happens when the watch
    /// thread ends and its closure goes with it.
    struct EndSignal(mpsc::Sender<()>);

    impl Drop for EndSignal {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }

    /// A step that counts its calls on `calls`, reports every call on
    /// `calls_tx`, waits `wait` between calls, and signals the test through
    /// the captured [`EndSignal`] when the thread ends and the closure is
    /// dropped.
    struct CountingStep {
        calls: Arc<AtomicUsize>,
        wait: Duration,
        calls_tx: mpsc::Sender<()>,
        /// Held only so the signal fires when the closure is dropped;
        /// never read (hence the underscore).
        _ended: EndSignal,
    }

    fn run_step(step: &mut CountingStep) -> Duration {
        step.calls.fetch_add(1, Ordering::SeqCst);
        let _ = step.calls_tx.send(());
        step.wait
    }

    /// Spawns a watch with a [`CountingStep`]. Returns the watch, the channel
    /// each call arrives on, the channel the end signal arrives on, and the
    /// shared call counter.
    fn spawn_counting(
        name: &str,
        first_wait: Duration,
        wait: Duration,
    ) -> (OutputWatch, mpsc::Receiver<()>, mpsc::Receiver<()>, Arc<AtomicUsize>) {
        let (calls_tx, calls_rx) = mpsc::channel();
        let (ended_tx, ended_rx) = mpsc::channel();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut step = CountingStep {
            calls: calls.clone(),
            wait,
            calls_tx,
            _ended: EndSignal(ended_tx),
        };
        let watch =
            OutputWatch::spawn(name, first_wait, move || run_step(&mut step)).expect("spawn");
        (watch, calls_rx, ended_rx, calls)
    }

    #[test]
    fn the_step_is_called_again_and_again_with_a_zero_wait() {
        let (mut watch, calls_rx, ended_rx, _calls) =
            spawn_counting("t12c-a2-zero", Duration::ZERO, Duration::ZERO);

        for _ in 1..=3 {
            calls_rx
                .recv_timeout(TEST_TIMEOUT)
                .expect("the step was called again");
        }

        watch.stop();
        ended_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("the closure was dropped when the thread ended");
    }

    #[test]
    fn stop_during_a_one_hour_wait_ends_the_thread_without_another_step() {
        // The thread waits an hour; `stop` must end that wait at once.
        let (mut watch, _calls_rx, ended_rx, calls) =
            spawn_counting("t12c-a2-hour", Duration::from_secs(3600), Duration::ZERO);

        watch.stop();

        ended_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("the thread ended after stop");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "step was not called");
    }

    #[test]
    fn drop_without_stop_ends_the_thread() {
        // The thread waits an hour before its first step; dropping the watch
        // must end it without the step ever running.
        let (watch, _calls_rx, ended_rx, calls) =
            spawn_counting("t12c-a2-drop", Duration::from_secs(3600), Duration::ZERO);

        drop(watch);

        ended_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("the closure was dropped when the thread ended");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "step was not called");
    }

    #[test]
    fn stop_while_the_step_is_blocked_returns_in_about_a_second() {
        // The step blocks on a channel the test holds, so the thread is
        // inside `step` when `stop` runs.
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (ended_tx, ended_rx) = mpsc::channel();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_in_step = Arc::clone(&calls);

        // The signal is sent when the closure is dropped, which happens when
        // the thread ends and the closure goes with it.
        let ended_signal = EndSignal(ended_tx);
        let mut watch = OutputWatch::spawn(
            "t12c-a2-blocked",
            Duration::ZERO,
            move || {
                let _keep = &ended_signal;
                let n = calls_in_step.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    // Tell the test the thread is inside the step, then
                    // block until the test releases it.
                    let _ = started_tx.send(());
                    let _ = release_rx.recv_timeout(TEST_TIMEOUT);
                }
                Duration::ZERO
            },
        )
        .expect("spawn");

        // Synchronise: wait until the thread is really inside the step, so
        // `stop` cannot race ahead of it and end the thread before it ever
        // called `step`.
        started_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("the thread reached the step");

        let start = Instant::now();
        watch.stop();
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_millis(900),
            "stop gave up before its 1 s budget, took {elapsed:?}"
        );
        assert!(elapsed < TEST_TIMEOUT, "stop took far too long, {elapsed:?}");

        // Releasing the step lets the thread end; it must not call the step
        // again.
        let _ = release_tx.send(());
        ended_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("the thread ended after the step was released");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "the step ran exactly once"
        );
    }

    #[test]
    fn a_second_stop_returns_at_once_even_after_a_timeout() {
        // The step blocks until the test releases it, so the first `stop`
        // runs out of its 1 s budget.
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let mut watch = OutputWatch::spawn(
            "t12c-a2-second-stop",
            Duration::ZERO,
            move || {
                let _ = started_tx.send(());
                let _ = release_rx.recv_timeout(TEST_TIMEOUT);
                Duration::ZERO
            },
        )
        .expect("spawn");

        started_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("the thread reached the step");
        watch.stop(); // times out: the step is still blocked

        // The second `stop` must do nothing and not wait again.
        let start = Instant::now();
        watch.stop();
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "the second stop waited, took {:?}",
            start.elapsed()
        );

        // And the drop after the stops must not wait again either.
        let start = Instant::now();
        drop(watch);
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "the drop after stop waited, took {:?}",
            start.elapsed()
        );

        let _ = release_tx.send(());
    }
}
