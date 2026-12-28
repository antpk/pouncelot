/// Thread-safe state saver for persisting the active feed index.
///
/// Runs on a dedicated background thread and debounces saves to
/// prevent excessive disk I/O during rapid feed switching.
///
/// # Thread Safety
///
/// - `StateSaver::request_save()` can be called from any thread.
/// - The background thread performs all file I/O.
/// - The caller must never panic — all errors are silently logged.
/// - The background thread does NOT use `catch_unwind`. If it panics
///   (which it shouldn't — all I/O is wrapped in `match`), the thread
///   dies and no further saves will happen. The application continues
///   with the last saved state.
///
/// # Lifecycle
///
/// 1. **Create:** `StateSaver::new(path)` — spawns background thread
/// 2. **Use:** `request_save(feed)` from any thread — fire-and-forget
/// 3. **Shutdown:** `stop()` — waits for background thread to drain
/// 4. **Drop:** `Drop` impl calls `stop()` automatically
///
/// # Concurrency
///
/// **Multiple app instances:** If two instances of the app run
/// simultaneously and both write to the same state file, the last
/// write wins. No file locking is implemented. This is acceptable
/// for the use case (single-user desktop utility) but should be
/// documented as a limitation.
///
/// # Debouncing
///
/// Saves are debounced to a maximum of 1 per 500ms. During rapid
/// feed switching, multiple `request_save()` calls are coalesced
/// into a single save. The last received feed index is saved.
///
/// # Channel Capacity
///
/// The internal channel has a capacity of 4. If more than 4
/// `request_save()` calls are made within a 500ms window, the
/// channel fills up and subsequent calls use `try_send()` which
/// **silently drops** the request. The debounce logic will save
/// the last request that was successfully queued.
///
/// For typical usage (user pressing keys at human speed), the
/// channel will never fill. Only extreme automated testing could
/// trigger the drop behavior.
///
/// # Error Handling
///
/// All I/O errors in the background thread are logged via `log::warn`
/// and silently ignored. The background thread never panics. If saves
/// fail, the application continues with the last successfully saved
/// state.

use crossbeam::channel::{bounded, Receiver, RecvTimeoutError, Sender};
use log::{debug, error, warn};
use std::thread;
use std::time::{Duration, Instant};

/// Maximum number of pending save requests in the channel.
/// If the channel is full, `try_send()` silently drops the request.
const CHANNEL_CAPACITY: usize = 4;

/// Minimum time between saves (debounce interval).
const DEBOUNCE_INTERVAL: Duration = Duration::from_millis(500);

/// A save request sent from the window thread to the background thread.
struct SaveRequest {
    /// The feed index to save.
    feed_index: usize,
}

/// Thread-safe state saver for persisting the active feed index.
///
/// # Usage
///
/// ```no_run
/// use windowing::StateSaver;
///
/// let mut saver = StateSaver::new("~/.config/pouncelot/state.yaml".to_string());
///
/// // On feed switch (from the window thread):
/// saver.request_save(3);
///
/// // When shutting down:
/// saver.stop();
/// ```
pub struct StateSaver {
    /// Sender for the save request channel. Dropped by `stop()`: closing the
    /// channel is what wakes and ends the background thread.
    sender: Option<Sender<SaveRequest>>,
    /// Handle to the background thread.
    thread_handle: Option<thread::JoinHandle<()>>,
}

impl StateSaver {
    /// Create a new `StateSaver` and start the background thread.
    ///
    /// # Arguments
    ///
    /// * `state_path` — Path to the state file (supports `~` for home directory).
    pub fn new(state_path: String) -> Self {
        let (tx, rx) = bounded::<SaveRequest>(CHANNEL_CAPACITY);
        let path_for_thread = state_path.clone();

        let handle = thread::Builder::new()
            .name("state-saver".to_string())
            .spawn(move || {
                Self::run_background_thread(rx, &path_for_thread);
            })
            .expect("Failed to spawn state saver thread");

        debug!("StateSaver started for path: {}", state_path);
        Self {
            sender: Some(tx),
            thread_handle: Some(handle),
        }
    }

    /// Request a state save for the given feed index.
    ///
    /// This is a fire-and-forget call — it returns immediately.
    /// If the channel is full (extremely unlikely), the request is
    /// silently dropped and retried on the next switch.
    ///
    /// # Arguments
    ///
    /// * `feed_index` — The feed index to persist.
    pub fn request_save(&self, feed_index: usize) {
        // Try to send; if channel is full, drop silently (latest state wins)
        if let Some(sender) = &self.sender {
            let _ = sender.try_send(SaveRequest { feed_index });
        }
    }

    /// Stop the background thread and wait for it to finish.
    ///
    /// Closes the request channel, which wakes the thread at once; it writes
    /// any save still waiting out the debounce window, then exits. Call
    /// during shutdown so the last state is saved before the process exits.
    pub fn stop(&mut self) {
        // Dropping the only sender disconnects the channel.
        self.sender = None;
        if let Some(handle) = self.thread_handle.take() {
            debug!("Stopping StateSaver...");
            match handle.join() {
                Ok(()) => debug!("StateSaver stopped cleanly"),
                Err(_) => error!("StateSaver thread panicked"),
            }
        }
    }

    /// Background thread loop.
    ///
    /// Event-driven: with nothing pending it blocks until a request arrives
    /// (no timer, no polling). A request is saved at once unless a save
    /// happened within `DEBOUNCE_INTERVAL`; then it waits out the rest of the
    /// window, keeping only the latest request, and saves that. When the
    /// channel closes (`stop()`), it saves anything pending and exits.
    fn run_background_thread(rx: Receiver<SaveRequest>, state_path: &str) {
        let mut last_save: Option<Instant> = None;
        let mut pending_feed: Option<usize> = None;

        loop {
            let received = match pending_feed {
                // Idle: sleep until a change actually happens.
                None => match rx.recv() {
                    Ok(req) => Some(req),
                    Err(_) => break,
                },
                // A save is waiting out the debounce window.
                Some(_) => {
                    let wait = last_save.map_or(Duration::ZERO, |t| DEBOUNCE_INTERVAL.saturating_sub(t.elapsed()));
                    match rx.recv_timeout(wait) {
                        Ok(req) => Some(req),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            };
            if let Some(req) = received {
                // Latest request wins.
                pending_feed = Some(req.feed_index);
            }

            let window_passed = last_save.map_or(true, |t| t.elapsed() >= DEBOUNCE_INTERVAL);
            if window_passed {
                if let Some(feed) = pending_feed.take() {
                    Self::save(state_path, feed);
                    last_save = Some(Instant::now());
                }
            }
        }

        // Channel closed: queued requests were already received above (a
        // disconnected channel still yields its buffered messages first).
        if let Some(feed) = pending_feed.take() {
            Self::save(state_path, feed);
        }
        debug!("StateSaver exiting cleanly");
    }

    fn save(state_path: &str, feed: usize) {
        match device_manager::save_state(state_path, feed) {
            Ok(()) => debug!("State saved: feed={}", feed),
            Err(e) => warn!("Failed to save state: {}", e),
        }
    }
}

impl Drop for StateSaver {
    fn drop(&mut self) {
        self.stop();
    }
}

// ============================================================
// Tests
// ============================================================

/// Path of `state.yaml`: next to the config file (same rule as the settings
/// save worker in `config_save`).
pub fn state_path_for(config_path: &std::path::Path) -> std::path::PathBuf {
    config_path.with_file_name("state.yaml")
}

/// Pick the feed to start on from the saved index.
///
/// Returns the saved index when it is within the runtime device list, else 0
/// (also for a missing state, or an empty list).
pub fn initial_feed_index(saved: Option<usize>, device_count: usize) -> usize {
    match saved {
        Some(index) if index < device_count => index,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn state_saver_saves_state() {
        let temp = TempDir::new().unwrap();
        let state_path = temp.path().join("state.yaml");
        let path = state_path.to_str().unwrap().to_string();

        let mut saver = StateSaver::new(path.clone());
        saver.request_save(5);

        // Give the background thread time to process
        thread::sleep(Duration::from_millis(600));

        let loaded = device_manager::load_state(&path);
        assert_eq!(loaded, Some(5));

        saver.stop();
    }

    #[test]
    fn state_saver_debounces_rapid_saves() {
        let temp = TempDir::new().unwrap();
        let state_path = temp.path().join("state.yaml");
        let path = state_path.to_str().unwrap().to_string();

        let mut saver = StateSaver::new(path.clone());

        // Send rapid saves
        for i in 0..10 {
            saver.request_save(i);
            thread::sleep(Duration::from_millis(50));
        }

        // Wait for debounce to fire
        thread::sleep(Duration::from_millis(600));

        // Should have saved the last value (or close to it)
        let loaded = device_manager::load_state(&path);
        assert!(loaded.is_some());
        let feed = loaded.unwrap();
        assert!(feed >= 7, "Expected feed >= 7 (debounced), got {}", feed);

        saver.stop();
    }

    #[test]
    fn state_saver_request_save_is_non_blocking() {
        let temp = TempDir::new().unwrap();
        let state_path = temp.path().join("state.yaml");
        let path = state_path.to_str().unwrap().to_string();

        let saver = StateSaver::new(path);

        let start = std::time::Instant::now();
        for _ in 0..100 {
            saver.request_save(42);
        }
        let elapsed = start.elapsed();

        // 100 request_save calls should complete in well under 1ms
        assert!(
            elapsed < Duration::from_millis(10),
            "request_save took {}ms, expected < 10ms",
            elapsed.as_millis()
        );
    }

    #[test]
    fn state_saver_stop_waits_for_pending() {
        let temp = TempDir::new().unwrap();
        let state_path = temp.path().join("state.yaml");
        let path = state_path.to_str().unwrap().to_string();

        let mut saver = StateSaver::new(path.clone());
        saver.request_save(7);

        // Stop immediately — the background thread should process
        // the pending save before exiting
        saver.stop();

        let loaded = device_manager::load_state(&path);
        assert_eq!(loaded, Some(7));
    }

    #[test]
    fn state_saver_stop_is_prompt_long_after_the_last_save() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("state.yaml").to_str().unwrap().to_string();

        let mut saver = StateSaver::new(path.clone());
        saver.request_save(2);
        // Idle for a while. The old loop slept for the time since the last
        // save before checking for stop, so stop() blocked about that long
        // (hours in real use, with the capture card still held open).
        std::thread::sleep(Duration::from_millis(1500));

        let started = std::time::Instant::now();
        saver.stop();
        assert!(started.elapsed() < Duration::from_millis(200), "stop took {:?}", started.elapsed());
        assert_eq!(device_manager::load_state(&path), Some(2));
    }

    #[test]
    fn state_saver_stop_flushes_a_debounced_save_without_waiting() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("state.yaml").to_str().unwrap().to_string();

        let mut saver = StateSaver::new(path.clone());
        saver.request_save(1); // saved at once
        std::thread::sleep(Duration::from_millis(50));
        saver.request_save(4); // inside the debounce window: held
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(device_manager::load_state(&path), Some(1));

        let started = std::time::Instant::now();
        saver.stop();
        assert!(started.elapsed() < Duration::from_millis(200), "stop took {:?}", started.elapsed());
        assert_eq!(device_manager::load_state(&path), Some(4));
    }

    #[test]
    fn state_saver_debounced_save_lands_after_the_window() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("state.yaml").to_str().unwrap().to_string();

        let saver = StateSaver::new(path.clone());
        saver.request_save(1);
        std::thread::sleep(Duration::from_millis(50));
        saver.request_save(3);
        std::thread::sleep(Duration::from_millis(800));
        assert_eq!(device_manager::load_state(&path), Some(3));
    }

    // Linux only: on Windows this is an ordinary path on the current drive.
    #[cfg(target_os = "linux")]
    #[test]
    fn state_saver_handles_io_error_gracefully() {
        // Use a non-writable path
        let mut saver = StateSaver::new("/proc/nonexistent/state.yaml".to_string());

        // Should not panic
        saver.request_save(3);
        thread::sleep(Duration::from_millis(200));
        saver.stop();
    }

    #[test]
    fn initial_feed_index_clamps_to_device_list() {
        assert_eq!(initial_feed_index(None, 3), 0);
        assert_eq!(initial_feed_index(Some(2), 3), 2);
        assert_eq!(initial_feed_index(Some(3), 3), 0);
        assert_eq!(initial_feed_index(Some(99), 3), 0);
        assert_eq!(initial_feed_index(Some(0), 0), 0);
        assert_eq!(initial_feed_index(Some(1), 0), 0);
    }

    #[test]
    fn state_path_sits_next_to_config() {
        let p = state_path_for(std::path::Path::new("/a/b/config.yaml"));
        assert_eq!(p, std::path::PathBuf::from("/a/b/state.yaml"));
    }
}
