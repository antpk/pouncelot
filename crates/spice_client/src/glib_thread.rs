//! The one `spice-glib` thread that runs GLib's default main context
//! (plan task 2, INV-1): [`run`] starts it on first use and sends every
//! piece of work to it; the caller never touches a GLib object.

use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;

/// Why the shared GLib thread could not start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GlibThreadError {
    #[error("the SPICE thread could not start: {0}")]
    Start(String),
}

/// The one thread, started on first use; concurrent callers all wait
/// for this one handshake.
static START: OnceLock<Result<(), GlibThreadError>> = OnceLock::new();

/// Send `work` to the `spice-glib` thread and return at once. The first
/// call starts the thread and waits until it owns GLib's default main
/// context; later calls only queue the work.
pub fn run(work: impl FnOnce() + Send + 'static) -> Result<(), GlibThreadError> {
    if let Err(error) = START.get_or_init(start_thread) {
        return Err(error.clone());
    }
    // Equal-priority sources run in the order they were added.
    let mut slot = Some(work);
    glib::idle_add_full(glib::Priority::DEFAULT, move || {
        if let Some(work) = slot.take() {
            work();
        }
        glib::ControlFlow::Break
    });
    Ok(())
}

/// Start the thread and wait for its handshake; the outcome is cached,
/// so every later caller sees the same result.
fn start_thread() -> Result<(), GlibThreadError> {
    let (tx, rx) = mpsc::channel();
    if let Err(error) =
        std::thread::Builder::new().name("spice-glib".into()).spawn(move || thread_body(tx))
    {
        return Err(GlibThreadError::Start(format!(
            "the spice-glib thread could not be spawned: {error}"
        )));
    }
    match rx.recv() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(text)) => Err(GlibThreadError::Start(text)),
        Err(_) => Err(GlibThreadError::Start(
            "the spice-glib thread ended before it started".to_string(),
        )),
    }
}

/// The thread body: take over the default context, install the log
/// handler, handshake, then run the main loop, which is never stopped.
fn thread_body(tx: Sender<Result<(), String>>) {
    let context = glib::MainContext::default();
    let _guard = match context.acquire() {
        Ok(guard) => guard,
        Err(error) => {
            let _ = tx.send(Err(error.to_string()));
            return;
        }
    };
    install_log_handler();
    // The microphone elements must be gone from GStreamer's registry
    // before any session can start; this thread runs once per process, so
    // two sessions starting together both wait for it (plan T10 task A0).
    // A failure is logged there and never ends the thread.
    crate::gst_block::block_spice_audio();
    let _ = tx.send(Ok(()));
    // The loop runs until the process ends; nothing stops it.
    glib::MainLoop::new(None, false).run();
}

/// Hand GLib log messages to the log crate, on the `spice_glib` target.
fn install_log_handler() {
    glib::log_set_default_handler(|domain, level, message| {
        let text = match domain {
            Some(domain) => format!("{domain}: {message}"),
            None => (*message).to_string(),
        };
        match mapped_level(level) {
            log::Level::Warn => log::warn!(target: "spice_glib", "{text}"),
            log::Level::Debug => log::debug!(target: "spice_glib", "{text}"),
            _ => log::trace!(target: "spice_glib", "{text}"),
        }
    });
}

/// The log level a GLib message level maps to.
fn mapped_level(level: glib::LogLevel) -> log::Level {
    match level {
        glib::LogLevel::Error | glib::LogLevel::Critical | glib::LogLevel::Warning => log::Level::Warn,
        glib::LogLevel::Message | glib::LogLevel::Info => log::Level::Debug,
        glib::LogLevel::Debug => log::Level::Trace,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    // How long a test may wait for the thread or its work. All tests
    // share the one real thread: none may stop it or block it for long.
    const WAIT: Duration = Duration::from_secs(5);

    /// Receive one item, failing the test instead of waiting forever.
    fn recv<T>(rx: &Receiver<T>) -> T {
        rx.recv_timeout(WAIT).expect("the spice-glib thread answered in time")
    }

    #[test]
    fn work_runs_on_the_spice_thread_not_the_caller() {
        let (tx, rx) = mpsc::channel();
        let caller = std::thread::current().name().map(str::to_string);
        run(move || {
            let _ = tx.send(std::thread::current().name().map(str::to_string));
        })
        .expect("the thread starts");
        let ran_on = recv(&rx);
        assert_eq!(ran_on.as_deref(), Some("spice-glib"));
        assert_ne!(ran_on.as_deref(), caller.as_deref());
    }

    #[test]
    fn a_hundred_pieces_of_work_keep_their_order() {
        let (tx, rx) = mpsc::channel();
        for i in 0..100 {
            let tx = tx.clone();
            run(move || { let _ = tx.send(i); }).expect("the thread starts");
        }
        drop(tx);
        let seen: Vec<usize> = (0..100).map(|_| recv(&rx)).collect();
        assert_eq!(seen, (0..100).collect::<Vec<_>>());
    }

    #[test]
    fn eight_callers_at_once_all_land_on_one_thread() {
        let (tx, rx) = mpsc::channel();
        let callers: Vec<_> = (0..8)
            .map(|i| {
                let tx = tx.clone();
                std::thread::spawn(move || run(move || {
                    let _ = tx.send((i, std::thread::current().id()));
                }).expect("the thread starts"))
            })
            .collect();
        for caller in callers {
            caller.join().expect("the caller finished");
        }
        drop(tx);
        let seen: Vec<(usize, std::thread::ThreadId)> = (0..8).map(|_| recv(&rx)).collect();
        let ids: HashSet<_> = seen.iter().map(|(_, id)| id).collect();
        assert_eq!(ids.len(), 1, "all work on one thread");
        let mut who: Vec<usize> = seen.iter().map(|(i, _)| *i).collect();
        who.sort_unstable();
        assert_eq!(who, (0..8).collect::<Vec<_>>());
    }

    #[test]
    fn work_sent_from_inside_work_runs_after_it() {
        let (tx, rx) = mpsc::channel();
        run(move || {
            let _ = tx.send("first");
            let tx2 = tx.clone();
            run(move || { let _ = tx2.send("second"); }).expect("the thread starts");
        })
        .expect("the thread starts");
        assert_eq!((recv(&rx), recv(&rx)), ("first", "second"));
    }

    #[test]
    fn a_timeout_created_inside_work_fires_on_the_same_thread() {
        let (tx, rx) = mpsc::channel();
        run(move || {
            let tx2 = tx.clone();
            glib::timeout_add_local_once(Duration::from_millis(10), move || {
                let _ = tx2.send(std::thread::current().name().map(str::to_string));
            });
        })
        .expect("the thread starts");
        assert_eq!(recv(&rx).as_deref(), Some("spice-glib"));
    }

    #[test]
    fn the_log_level_mapping() {
        use glib::LogLevel;
        use log::Level;
        assert_eq!(mapped_level(LogLevel::Error), Level::Warn);
        assert_eq!(mapped_level(LogLevel::Critical), Level::Warn);
        assert_eq!(mapped_level(LogLevel::Warning), Level::Warn);
        assert_eq!(mapped_level(LogLevel::Message), Level::Debug);
        assert_eq!(mapped_level(LogLevel::Info), Level::Debug);
        assert_eq!(mapped_level(LogLevel::Debug), Level::Trace);
    }
}
