//! A capturing logger for this crate's unit tests (test code only): it
//! keeps every logged line in memory, per thread, so a test can assert on
//! the lines its own code produced. `log::set_logger` may be called only
//! once per process, so [`install`] does it behind a `Once` and later
//! calls do nothing; the lines stay in the thread that logged them, so
//! tests that run on different threads never see each other's lines.

use std::cell::RefCell;

thread_local! {
    /// The lines this thread has logged since the last [`take_lines`].
    static LINES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Keeps every line in memory; nothing is printed.
struct Capture;

impl log::Log for Capture {
    fn enabled(&self, _metadata: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        let line = format!("{} {}", record.level(), record.args());
        // `try_with` fails during a thread's teardown, when its locals are
        // already gone; there is no one left to read the line then.
        let _ = LINES.try_with(|lines| lines.borrow_mut().push(line));
    }

    fn flush(&self) {}
}

static CAPTURE: Capture = Capture;

/// Installs [`Capture`] as the global logger and lets every level through,
/// once per process; later calls do nothing.
pub(crate) fn install() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // `set_logger` needs no `std` feature of the log crate.
        let _ = log::set_logger(&CAPTURE);
        log::set_max_level(log::LevelFilter::Trace);
    });
}

/// The lines this thread has captured so far, and clears them, so the next
/// test on the same thread starts clean.
pub(crate) fn take_lines() -> Vec<String> {
    LINES.with(|lines| std::mem::take(&mut *lines.borrow_mut()))
}
