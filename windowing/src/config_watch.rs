//! Config file watching (ticket 12): applies settings saved in one window
//! in the others.
//!
//! The watcher thread watches the config file's *parent directory*
//! non-recursively with OS file notifications (`notify`: inotify on Linux),
//! because saves are "write tmp file + rename" — watching the file itself
//! would lose the inode on every save. Events whose path is not the config
//! file are ignored. After the first matching event the thread coalesces
//! bursts: it drains further events for [`DEBOUNCE`] before acting, so one
//! save produces one apply even when the OS reports several events.
//!
//! A change is only real when the file's fingerprint differs from the one
//! this window last knew ([`known`], shared with the [`WindowManager`],
//! updated on own saves and applied external changes). Otherwise the event
//! was our own save or a no-op and is ignored. Otherwise the new config is
//! loaded *on this thread* (never on the winit thread) and handed to
//! `on_change`, which sends it to the event loop. A load error (invalid
//! YAML, failed validation) is logged and the running config is kept.
//!
//! `state.yaml` is deliberately NOT synced: each window keeps its own active
//! source.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{select, Receiver, Sender};
use device_manager::{changed_since, fingerprint, load_config, ConfigFingerprint};
use log::{debug, info, warn};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use pouncelot_config::AppConfig;

/// After the first matching event, drain further events for this long before
/// acting once (burst coalescing). This is debounce after a real event —
/// there is no polling timer anywhere.
pub const DEBOUNCE: Duration = Duration::from_millis(200);

/// Handle to the watcher thread. Dropping it (or [`ConfigWatcher::stop`])
/// closes the control channel; the thread notices the disconnect and exits
/// promptly, so app shutdown never waits on the watcher.
pub struct ConfigWatcher {
    shutdown: Option<Sender<()>>,
}

impl ConfigWatcher {
    /// Ask the watcher thread to exit. Idempotent; the thread also exits on
    /// its own if the notification channel disconnects.
    pub fn stop(&mut self) {
        self.shutdown = None;
    }
}

/// The fingerprint of a config file this window last knew: taken when the
/// config was loaded at startup, replaced on every own save
/// (`WindowManager::poll_save_result`) and on every applied external change.
/// Shared with the watcher thread so own saves are never applied twice.
pub type KnownFingerprint = Arc<Mutex<Option<ConfigFingerprint>>>;

/// Watch `path` (a config file) for external changes. `known` is the shared
/// fingerprint state; `on_change` is called on the watcher thread with the
/// freshly loaded config and the file's fingerprint at load time.
///
/// Returns `Err` only when the watch itself cannot be set up (missing
/// directory, watch limit reached); the app keeps running without the
/// watcher in that case.
pub fn start(
    path: PathBuf,
    known: KnownFingerprint,
    on_change: impl Fn(Box<AppConfig>, ConfigFingerprint) + Send + 'static,
) -> notify::Result<ConfigWatcher> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    if !dir.is_dir() {
        return Err(notify::Error::new(notify::ErrorKind::PathNotFound).add_path(dir));
    }
    let file_name = path
        .file_name()
        .map(OsStr::to_owned)
        .unwrap_or_else(|| OsStr::new("").to_os_string());

    // Notify events arrive on an unbounded channel; the watcher thread is
    // the only receiver, so a send only fails once it is gone (shutdown).
    let (tx, rx) = crossbeam_channel::unbounded::<notify::Result<Event>>();
    let mut watcher: RecommendedWatcher = notify::recommended_watcher(move |res| {
        let _ = tx.send(res);
    })?;
    // Non-recursive: only the config directory and its immediate children.
    watcher.watch(&dir, RecursiveMode::NonRecursive)?;

    let (shutdown_tx, shutdown_rx) = crossbeam_channel::bounded::<()>(1);
    std::thread::Builder::new()
        .name("config-watch".to_string())
        .spawn(move || {
            watch_loop(&dir, &file_name, &rx, &shutdown_rx, known, path, on_change);
            // Dropping the notify watcher closes the inotify watch on exit.
            drop(watcher);
        })
        .map_err(|e| notify::Error::new(notify::ErrorKind::Generic(format!("could not start config watcher: {e}"))))?;
    Ok(ConfigWatcher { shutdown: Some(shutdown_tx) })
}

/// The watcher thread's body: event filter, burst coalescing, fingerprint
/// comparison, load, hand-off. Exits on control-channel disconnect or when
/// the notify channel is gone.
fn watch_loop(
    dir: &Path,
    file_name: &OsStr,
    rx: &Receiver<notify::Result<Event>>,
    shutdown_rx: &Receiver<()>,
    known: KnownFingerprint,
    path: PathBuf,
    on_change: impl Fn(Box<AppConfig>, ConfigFingerprint) + Send + 'static,
) {
    info!("Config watcher started on {}", dir.display());
    loop {
        // Wait for the next event, but stay responsive to shutdown.
        let event = select! {
            recv(rx) -> msg => match msg {
                Ok(Ok(event)) => event,
                Ok(Err(e)) => {
                    warn!("Config watcher: notification error: {e}");
                    continue;
                }
                Err(_) => {
                    // The notify watcher was dropped (shutdown).
                    debug!("Config watcher: notification channel closed");
                    break;
                }
            },
            recv(shutdown_rx) -> _ => {
                debug!("Config watcher: shutdown requested");
                break;
            }
        };
        if !event_matches(&event, file_name) {
            continue;
        }
        // Coalesce bursts: a save produces several events (tmp create, tmp
        // writes, rename). Drain for DEBOUNCE after the first matching one,
        // then act once. The drain also watches the shutdown channel (review
        // fix): a stop during the burst must return without applying.
        let deadline = Instant::now() + DEBOUNCE;
        let mut shutdown = false;
        while Instant::now() < deadline && !shutdown {
            let timeout = deadline.saturating_duration_since(Instant::now());
            select! {
                recv(rx) -> msg => match msg {
                    Ok(Ok(_event)) => {
                        // Any event keeps the burst draining; unrelated
                        // files do not extend it — the deadline bounds it.
                    }
                    Ok(Err(e)) => warn!("Config watcher: notification error: {e}"),
                    Err(_) => {
                        // The notify watcher was dropped (shutdown).
                        debug!("Config watcher: notification channel closed during burst drain");
                        shutdown = true;
                    }
                },
                recv(shutdown_rx) -> _ => {
                    debug!("Config watcher: shutdown requested during burst drain");
                    shutdown = true;
                }
                default(timeout) => break,
            }
        }
        if shutdown {
            break;
        }
        apply_change(&path, &known, &on_change);
    }
    info!("Config watcher stopped");
}

/// True when the event concerns the config file itself. Saves rename a tmp
/// file over the config, so the rename event carries the config's name.
fn event_matches(event: &Event, file_name: &OsStr) -> bool {
    // Access (attribute-only) events say nothing about contents; the
    // fingerprint comparison would catch them anyway, but skipping keeps the
    // log clean.
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    event.paths.iter().any(|p| p.file_name() == Some(file_name))
}

/// Compare the file with the last known fingerprint; load and hand over on a
/// real change. Runs on the watcher thread — disk I/O is fine here.
fn apply_change(
    path: &Path,
    known: &KnownFingerprint,
    on_change: &impl Fn(Box<AppConfig>, ConfigFingerprint),
) {
    // Clone the snapshot under the lock, then release it BEFORE the disk I/O
    // below: the lock is shared with the save worker (review fix), which
    // must never wait on a stat/read. Poison-safe: a poisoned lock still
    // carries the last known fingerprint.
    let snapshot = {
        let guard = known.lock().unwrap_or_else(|e| e.into_inner());
        guard.clone()
    };
    let unchanged = match snapshot.as_ref() {
        Some(snapshot) => !changed_since(path, snapshot),
        // Nothing known yet (first run): any event is a change.
        None => false,
    };
    if unchanged {
        debug!("Config watcher: file unchanged since last known fingerprint; ignoring");
        return;
    }
    let Some(path_str) = path.to_str() else {
        warn!("Config watcher: config path is not valid UTF-8; ignoring change");
        return;
    };
    match load_config(path_str) {
        Ok(config) => {
            let fp = fingerprint(path);
            info!("Config watcher: config changed on disk; applying");
            on_change(Box::new(config), fp);
        }
        Err(e) => {
            // Invalid YAML / failed validation: keep the running config.
            warn!("Config watcher: ignoring changed config: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc as std_mpsc;

    /// Write `content` the way the app saves: tmp file + rename into `dir`.
    fn save_like_app(dir: &Path, content: &str) {
        let tmp = dir.join("config.yaml.tmp-test");
        std::fs::write(&tmp, content).expect("write tmp");
        std::fs::rename(&tmp, dir.join("config.yaml")).expect("rename");
    }

    fn config_yaml(hotkey: &str) -> String {
        format!(
            "devices: []\ninput:\n  settings_key: \"{hotkey}\"\n",
        )
    }

    struct Harness {
        rx: std_mpsc::Receiver<(AppConfig, ConfigFingerprint)>,
        watcher: ConfigWatcher,
        known: KnownFingerprint,
        dir: tempfile::TempDir,
    }

    fn harness(initial: Option<&str>) -> Harness {
        let dir = tempfile::TempDir::new().expect("tempdir");
        if let Some(content) = initial {
            save_like_app(dir.path(), content);
        }
        let path = dir.path().join("config.yaml");
        let known: KnownFingerprint = Arc::new(Mutex::new(if path.exists() {
            Some(fingerprint(&path))
        } else {
            None
        }));
        let (tx, rx) = std_mpsc::channel();
        let watcher = start(
            path.clone(),
            Arc::clone(&known),
            move |config, fp| {
                let _ = tx.send((*config, fp));
            },
        )
        .expect("watcher starts");
        Harness { rx, watcher, known, dir }
    }

    /// Wait up to `timeout` for one change; asserts none arrives afterwards
    /// within a short grace period when `exactly_one` is set.
    fn recv_exactly_one(h: &Harness, timeout: Duration) -> Option<(AppConfig, ConfigFingerprint)> {
        let first = h.rx.recv_timeout(timeout).ok()?;
        assert!(
            h.rx.recv_timeout(Duration::from_millis(400)).is_err(),
            "expected exactly one change, a second arrived"
        );
        Some(first)
    }

    #[test]
    fn external_write_produces_exactly_one_change() {
        let h = harness(Some("devices: []\n"));
        save_like_app(h.dir.path(), &config_yaml("F5"));
        let (config, fp) = recv_exactly_one(&h, Duration::from_secs(3)).expect("change within 3 s");
        assert_eq!(config.input.settings_key.as_str(), "F5");
        // The fingerprint matches the file as it is now.
        assert!(!changed_since(&h.dir.path().join("config.yaml"), &fp));
    }

    #[test]
    fn own_save_fingerprint_is_ignored() {
        let h = harness(Some("devices: []\n"));
        // The window saves and records that save's fingerprint (as
        // poll_save_result does): no change may be applied. Holding the lock
        // across both steps keeps a slow machine from letting the watcher
        // compare before the fingerprint is recorded.
        {
            let mut known = h.known.lock().unwrap();
            save_like_app(h.dir.path(), &config_yaml("F5"));
            *known = Some(fingerprint(&h.dir.path().join("config.yaml")));
        }
        assert!(
            h.rx.recv_timeout(Duration::from_millis(800)).is_err(),
            "own save must not come back as an external change"
        );
        // A genuinely different file still gets through afterwards.
        save_like_app(h.dir.path(), &config_yaml("F6"));
        let (config, _) = recv_exactly_one(&h, Duration::from_secs(3)).expect("change within 3 s");
        assert_eq!(config.input.settings_key.as_str(), "F6");
    }

    #[test]
    fn invalid_yaml_is_ignored_with_warning() {
        let h = harness(Some("devices: []\n"));
        save_like_app(h.dir.path(), "devices: [this is not: valid: yaml\n");
        // The watcher loads on its thread; a failed load must not deliver
        // anything, and the watcher must stay alive for the next valid write.
        assert!(h.rx.recv_timeout(Duration::from_millis(600)).is_err());
        save_like_app(h.dir.path(), &config_yaml("F7"));
        let (config, _) = recv_exactly_one(&h, Duration::from_secs(3)).expect("valid change within 3 s");
        assert_eq!(config.input.settings_key.as_str(), "F7");
    }

    #[test]
    fn other_files_are_ignored() {
        let h = harness(Some("devices: []\n"));
        std::fs::write(h.dir.path().join("state.yaml"), "active_feed: 0\n").expect("write");
        std::fs::write(h.dir.path().join("other.yaml"), "devices: []\n").expect("write");
        assert!(h.rx.recv_timeout(Duration::from_millis(600)).is_err());
        save_like_app(h.dir.path(), &config_yaml("F8"));
        let (config, _) = recv_exactly_one(&h, Duration::from_secs(3)).expect("change within 3 s");
        assert_eq!(config.input.settings_key.as_str(), "F8");
    }

    #[test]
    fn watcher_stops_promptly_on_drop() {
        let mut h = harness(Some("devices: []\n"));
        h.watcher.stop();
        // Give the thread a moment to notice; then the dir is gone with the
        // TempDir and nothing may crash.
        drop(h.watcher);
        std::thread::sleep(Duration::from_millis(300));
    }
}