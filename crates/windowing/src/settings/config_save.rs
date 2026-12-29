//! Saving the settings panel's working copy (epic 8, story "Settings panel
//! shell"): the worker thread that validates, checks for external edits and
//! writes the config, plus the restart helpers.
//!
//! The winit thread never touches the disk: it hands a [`SaveJob`] to
//! [`spawn_save`] and polls the returned receiver once per tick.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};

use device_manager::{
    changed_since, fingerprint, lock_config, save_config, save_state, ConfigFingerprint,
};
use log::{debug, info, warn};
use pouncelot_config::AppConfig;

use crate::config_watch::KnownFingerprint;
use crate::sources_list;

/// Everything the worker needs; owned so it can cross the thread boundary.
#[derive(Debug)]
pub struct SaveJob {
    pub path: PathBuf,
    pub config: AppConfig,
    /// Fingerprint of the file as the panel last saw it.
    pub snapshot: Option<ConfigFingerprint>,
    /// Skip the external-edit check (the user chose "Overwrite").
    pub overwrite: bool,
    /// Enabled source names as they were when the config was loaded/saved.
    pub old_enabled: Vec<String>,
    /// Index of the active feed among the enabled sources.
    pub active_feed: usize,
    /// The shared "last known" fingerprint state (ticket 12), owned by the
    /// WindowManager and shared with the config watcher. The worker records
    /// the new fingerprint here the moment the config is on disk, so the
    /// watcher can never mistake this save for an external change while the
    /// outcome is still travelling to the winit thread.
    pub known: KnownFingerprint,
    /// Whether to remap `state.yaml` alongside the config. `false` for a
    /// window without a StateSaver (a `--source` copy, ticket 11): writing
    /// state.yaml there would clobber the feed remembered by the copy that
    /// spawned it.
    pub write_state: bool,
}

/// What the worker reports back.
#[derive(Debug)]
pub enum SaveOutcome {
    /// Written and verified. Carries the file's new fingerprint and the
    /// config exactly as it was written (the panel may have been edited since).
    Saved { fingerprint: ConfigFingerprint, config: Box<AppConfig> },
    /// The file on disk changed since the panel saw it; nothing was written.
    Conflict,
    Failed(String),
}

/// Run `job` on a worker thread. The receiver yields exactly one outcome.
pub fn spawn_save(job: SaveJob) -> Receiver<SaveOutcome> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("config-save".to_string())
        .spawn({
            let tx = tx.clone();
            move || {
                // The receiver may be gone (shutdown): ignore send errors.
                let _ = tx.send(run_save(job));
            }
        });
    if let Err(e) = spawned {
        let _ = tx.send(SaveOutcome::Failed(format!("could not start save worker: {e}")));
    }
    rx
}

/// The blocking part: conflict check, save, state remap.
pub fn run_save(job: SaveJob) -> SaveOutcome {
    // T12b task B: hold the config lock from before the conflict check until
    // after the write and the fingerprint, so an in-place edit of one
    // source's `auto_control` (device_manager::set_auto_control) cannot slip
    // between the two. A lock failure is logged and the save goes on as
    // before.
    let _config_lock = match lock_config(&job.path) {
        Ok(lock) => Some(lock),
        Err(e) => {
            warn!("could not lock config {}: {e}; saving without the lock", job.path.display());
            None
        }
    };
    if !job.overwrite {
        if let Some(snapshot) = &job.snapshot {
            if changed_since(&job.path, snapshot) {
                return SaveOutcome::Conflict;
            }
        }
    }
    if let Err(e) = save_config(&job.path, &job.config) {
        return SaveOutcome::Failed(e.to_string());
    }
    // Ticket 12 review: record the new fingerprint on the config-save thread
    // immediately — before the outcome travels to the winit thread — so the
    // watcher cannot mistake this own save for an external change in the
    // race window. Poison-safe: a poisoned lock still carries a valid slot.
    let new_fp = fingerprint(&job.path);
    {
        let mut guard = job.known.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(new_fp.clone());
    }
    debug!("config saved; shared known fingerprint updated on the save thread");
    // The enabled list changed: state.yaml's index must follow the active
    // source, or fall back to the first one when it is gone (disabled or
    // removed) rather than keep a stale index.
    let new_enabled = sources_list::enabled_names(&job.config.devices);
    if job.write_state {
        let state_path = job.path.with_file_name("state.yaml");
        match state_path.to_str() {
            Some(p) => {
                let changed = job.old_enabled != new_enabled;
                let index = if changed {
                    Some(sources_list::state_remap(&job.old_enabled, &new_enabled, Some(job.active_feed)).unwrap_or(0))
                } else if device_manager::load_state(p).is_some_and(|stored| stored != job.active_feed) {
                    // Back to the running order after an earlier save moved it:
                    // point state.yaml at the running active feed again.
                    Some(job.active_feed)
                } else {
                    None
                };
                if let Some(index) = index {
                    match save_state(p, index) {
                        Ok(()) => info!("state.yaml: active feed remapped {} -> {}", job.active_feed, index),
                        Err(e) => warn!("could not remap state.yaml after save: {e}"),
                    }
                }
            }
            None => warn!("state path is not valid UTF-8; active feed not remapped"),
        }
    }
    SaveOutcome::Saved { fingerprint: new_fp, config: Box::new(job.config) }
}

/// Executable to re-launch.
///
/// On Unix the restart is an `exec`, which keeps the PID. Inside an AppImage
/// `current_exe` is the binary within the already-mounted `/tmp/.mount_*`, so
/// exec-ing it reuses the live mount and its `APPDIR` / `LD_LIBRARY_PATH`
/// environment. Exec-ing `$APPIMAGE` instead would make the runtime create a
/// second FUSE mount while the old one (owned by this same PID) is never
/// unmounted, leaking a mount per restart and inheriting stale env. Only the
/// non-Unix spawn fallback, which starts a separate process, uses `$APPIMAGE`.
pub fn restart_exe(appimage: Option<OsString>, current_exe: PathBuf) -> PathBuf {
    if cfg!(unix) {
        let _ = appimage;
        return current_exe;
    }
    match appimage {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => current_exe,
    }
}

/// The arguments a restart re-launches with: the process's own arguments
/// without `--picked` (task G). A restart reuses the command line of a copy
/// that may have been opened as a pick; the new process must treat it as an
/// ordinary start-up, so the marker goes.
pub fn restart_args(args: &[OsString]) -> Vec<OsString> {
    args.iter()
        .filter(|arg| arg.as_os_str() != "--picked")
        .cloned()
        .collect()
}

static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Ask the process to re-exec itself once it has shut down cleanly.
pub fn request_restart() {
    RESTART_REQUESTED.store(true, Ordering::SeqCst);
}

pub fn restart_requested() -> bool {
    RESTART_REQUESTED.load(Ordering::SeqCst)
}

/// If a restart was requested, re-launch with the original arguments. Call
/// only after a clean shutdown, once every device (audio, serial, video) has
/// been released. On Unix this replaces the process image with `exec`, so the
/// PID stays the same (Steam / systemd keep tracking it) and the function only
/// returns if the exec failed. Elsewhere it spawns a child and returns whether
/// that worked.
pub fn restart_if_requested() -> bool {
    if !restart_requested() {
        return false;
    }
    let current = match std::env::current_exe() {
        Ok(path) => path,
        Err(e) => {
            log::error!("restart: cannot resolve the current executable: {e}");
            return false;
        }
    };
    let exe = restart_exe(std::env::var_os("APPIMAGE"), current);
    // Task G: a restart is never a pick — the reused arguments lose
    // `--picked`, so the re-launched process does not arm the wish.
    let args = restart_args(&std::env::args_os().skip(1).collect::<Vec<OsString>>());
    info!("Restarting: {} {:?}", exe.display(), args);
    let mut command = std::process::Command::new(&exe);
    command.args(&args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Only returns on failure.
        let e = command.exec();
        log::error!("restart: exec of {} failed: {e}", exe.display());
        false
    }
    #[cfg(not(unix))]
    match command.spawn() {
        Ok(_) => true,
        Err(e) => {
            log::error!("restart: failed to spawn {}: {e}", exe.display());
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pouncelot_config::ConfigDevice;
    use std::path::Path;

    fn config_two() -> AppConfig {
        let mut cfg = AppConfig::default();
        cfg.devices = vec![
            ConfigDevice::with_defaults("A", "/dev/v4l/by-id/a"),
            ConfigDevice::with_defaults("B", "/dev/v4l/by-id/b"),
        ];
        cfg
    }

    fn job(dir: &Path, cfg: AppConfig, overwrite: bool, snapshot: Option<ConfigFingerprint>) -> SaveJob {
        SaveJob {
            path: dir.join("config.yaml"),
            config: cfg,
            snapshot,
            overwrite,
            old_enabled: vec!["A".to_string(), "B".to_string()],
            active_feed: 1,
            known: std::sync::Arc::new(std::sync::Mutex::new(None)),
            write_state: true,
        }
    }

    #[test]
    fn restart_args_drop_the_picked_flag() {
        let o = OsString::from;
        // The pick marker goes; everything else stays, in order.
        assert_eq!(
            restart_args(&[o("--source"), o("Cam Link"), o("--picked")]),
            vec![o("--source"), o("Cam Link")]
        );
        // A word that merely contains "picked" is not the flag.
        assert_eq!(
            restart_args(&[o("--picked-up"), o("--picked")]),
            vec![o("--picked-up")]
        );
        // Without the flag every argument stays.
        let args = vec![o("--source"), o("cam")];
        assert_eq!(restart_args(&args), args);
        // Empty in, empty out.
        assert!(restart_args(&[]).is_empty());
    }

    #[test]
    fn restart_exe_uses_current_exe_on_unix_and_appimage_elsewhere() {
        let cur = PathBuf::from("/tmp/.mount_pxAbC/usr/bin/pouncelot");
        let expected = if cfg!(unix) {
            cur.clone()
        } else {
            PathBuf::from("/home/u/px.AppImage")
        };
        assert_eq!(
            restart_exe(Some(OsString::from("/home/u/px.AppImage")), cur.clone()),
            expected
        );
        assert_eq!(restart_exe(None, cur.clone()), cur);
        assert_eq!(restart_exe(Some(OsString::new()), cur.clone()), cur);
    }

    #[test]
    fn save_writes_file_and_remaps_state() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let mut cfg = config_two();
        cfg.devices.swap(0, 1); // B, A: the old active feed 1 (B) is now 0
        match run_save(job(dir.path(), cfg, false, None)) {
            SaveOutcome::Saved { .. } => {}
            other => panic!("expected Saved, got {other:?}"),
        }
        assert!(dir.path().join("config.yaml").exists());
        let state = dir.path().join("state.yaml");
        assert_eq!(device_manager::load_state(state.to_str().expect("utf8")), Some(0));
    }

    #[test]
    fn removed_active_source_resets_state_to_first() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let state = dir.path().join("state.yaml");
        std::fs::write(&state, "active_feed: 1\n").ok();
        let mut cfg = config_two();
        cfg.devices[1].enabled = false; // active feed 1 (B) is gone
        match run_save(job(dir.path(), cfg, false, None)) {
            SaveOutcome::Saved { .. } => {}
            other => panic!("expected Saved, got {other:?}"),
        }
        assert_eq!(device_manager::load_state(state.to_str().expect("utf8")), Some(0));
    }

    #[test]
    fn save_without_source_change_leaves_state_alone() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        match run_save(job(dir.path(), config_two(), false, None)) {
            SaveOutcome::Saved { .. } => {}
            other => panic!("expected Saved, got {other:?}"),
        }
        assert!(!dir.path().join("state.yaml").exists());
    }

    #[test]
    fn external_edit_is_a_conflict_until_overwrite() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, "devices: []\n").expect("write");
        let snapshot = fingerprint(&path);
        std::fs::write(&path, "devices: []\n# edited by hand\n").expect("edit");

        let outcome = run_save(job(dir.path(), config_two(), false, Some(snapshot.clone())));
        assert!(matches!(outcome, SaveOutcome::Conflict), "got {outcome:?}");
        // Nothing was written.
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            "devices: []\n# edited by hand\n"
        );
        let outcome = run_save(job(dir.path(), config_two(), true, Some(snapshot)));
        assert!(matches!(outcome, SaveOutcome::Saved { .. }), "got {outcome:?}");
    }

    #[test]
    fn invalid_config_fails_without_writing() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let mut cfg = config_two();
        cfg.devices[0].name.clear();
        let outcome = run_save(job(dir.path(), cfg, false, None));
        assert!(matches!(outcome, SaveOutcome::Failed(_)), "got {outcome:?}");
        assert!(!dir.path().join("config.yaml").exists());
    }

    #[test]
    fn save_takes_the_config_lock_and_releases_it() {
        // T12b task B: run_save locks the sibling <name>.lock and lets it go
        // when it returns.
        let dir = tempfile::TempDir::new().expect("tempdir");
        match run_save(job(dir.path(), config_two(), false, None)) {
            SaveOutcome::Saved { .. } => {}
            other => panic!("expected Saved, got {other:?}"),
        }
        let lock = dir.path().join("config.yaml.lock");
        assert!(lock.exists(), "the sibling <name>.lock must be created");
        // Released when the save ended: a fresh file description can lock.
        let file = std::fs::File::open(&lock).expect("open lock file");
        assert!(file.try_lock().is_ok(), "the lock must be released after the save");
    }

    #[test]
    fn save_waits_for_a_held_config_lock() {
        // T12b task B: while another writer holds the lock, run_save waits
        // (the blocking semantics themselves are pinned by the
        // device_manager lock_config tests; here we prove run_save takes the
        // same lock and completes once it is released — channels only, no
        // timing assumptions).
        let dir = tempfile::TempDir::new().expect("tempdir");
        let held = device_manager::lock_config(&dir.path().join("config.yaml"))
            .expect("hold the config lock");
        let (tx, rx) = std::sync::mpsc::channel();
        let j = job(dir.path(), config_two(), false, None);
        let worker = std::thread::spawn(move || {
            let outcome = run_save(j);
            tx.send(outcome).expect("send outcome");
        });
        // The save cannot finish while the lock is held.
        assert!(rx.try_recv().is_err(), "must still be blocked while the lock is held");
        drop(held);
        match rx.recv().expect("outcome after release") {
            SaveOutcome::Saved { .. } => {}
            other => panic!("expected Saved, got {other:?}"),
        }
        worker.join().expect("save thread");
        assert!(dir.path().join("config.yaml").exists(), "the config is written once unblocked");
    }

    #[test]
    fn a_lock_failure_does_not_stop_the_save() {
        // T12b task B: a lock error is logged and the save goes on as before.
        let dir = tempfile::TempDir::new().expect("tempdir");
        // A directory where the lock file would be: opening it fails.
        std::fs::create_dir(dir.path().join("config.yaml.lock")).expect("create lock dir");
        match run_save(job(dir.path(), config_two(), false, None)) {
            SaveOutcome::Saved { .. } => {}
            other => panic!("expected Saved despite the lock failure, got {other:?}"),
        }
        assert!(dir.path().join("config.yaml").exists());
    }

    #[test]
    fn spawn_save_delivers_one_outcome() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let rx = spawn_save(job(dir.path(), config_two(), false, None));
        let outcome = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("outcome");
        assert!(matches!(outcome, SaveOutcome::Saved { .. }));
    }

    #[test]
    fn save_job_updates_the_shared_known_fingerprint_itself() {
        // Ticket 12 review: the save worker must record the new fingerprint
        // in the shared state itself — the winit thread only learns of the
        // save later via poll_save_result, and the watcher must not see the
        // own save as an external change in between.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, "devices: []\n").expect("write");
        let known: KnownFingerprint = std::sync::Arc::new(std::sync::Mutex::new(Some(fingerprint(&path))));
        let mut j = job(dir.path(), config_two(), false, Some(fingerprint(&path)));
        j.known = std::sync::Arc::clone(&known);
        match run_save(j) {
            SaveOutcome::Saved { .. } => {}
            other => panic!("expected Saved, got {other:?}"),
        }
        // The worker wrote the file's new fingerprint into the shared slot —
        // no winit-thread bookkeeping involved.
        assert_eq!(
            *known.lock().expect("known lock"),
            Some(fingerprint(&path)),
            "the save job must update the shared fingerprint itself"
        );
    }

    #[test]
    fn save_without_state_saver_does_not_write_state_yaml() {
        // Ticket 11 review: a --source copy has no StateSaver; its saves must
        // not touch state.yaml, or they clobber the feed remembered by the
        // copy that spawned it.
        let dir = tempfile::TempDir::new().expect("tempdir");
        let state = dir.path().join("state.yaml");
        std::fs::write(&state, "active_feed: 1\n").expect("write state");
        let mut cfg = config_two();
        cfg.devices.swap(0, 1); // would remap state.yaml to 0 if allowed
        let mut j = job(dir.path(), cfg, false, None);
        j.write_state = false;
        match run_save(j) {
            SaveOutcome::Saved { .. } => {}
            other => panic!("expected Saved, got {other:?}"),
        }
        assert!(dir.path().join("config.yaml").exists(), "the config itself is still written");
        assert_eq!(
            std::fs::read_to_string(&state).expect("read state"),
            "active_feed: 1\n",
            "a --source copy must not remap state.yaml"
        );
    }
}
