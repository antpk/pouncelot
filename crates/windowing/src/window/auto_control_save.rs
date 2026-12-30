//! T12b task F — save the sources list's auto-control toggle to
//! `config.yaml` on ONE writer thread.
//!
//! The event loop never touches the disk: [`AutoControlSaver::submit`] is a
//! channel send, and the writer thread performs the in-place one-line edit
//! of `device_manager::set_auto_control` (task B: under `config.yaml.lock`,
//! verified before anything is written). Jobs are processed in FIFO order,
//! so two quick toggles are written in the order they were flipped. The
//! thread starts on the first save and is joined when the saver is dropped
//! (the [`WindowManager`] drop closes the channel first), so a toggle just
//! before quitting is not lost.
//!
//! A successful save records the new fingerprint in the shared "known"
//! slot ([`crate::config_watch`]) ON THIS THREAD, immediately after the
//! write — the same ticket-12 review fix the settings-panel save uses —
//! and ONLY when the slot still equalled the fingerprint the edit observed
//! (plan T12b Design Note 1 — an outside edit in between must still reach
//! the config watcher). Recording here, before the outcome travels, keeps
//! the watcher's debounced compare from mistaking this own save for an
//! external change.
//!
//! A finished outcome is drained by the event loop
//! ([`WindowManager::poll_auto_control_saves`]):
//! - success: logged; the fingerprint is already recorded above;
//! - failure: a `WindowCommand::AutoControlSaveFailed` goes through the
//!   event-loop proxy, which puts the flag back and shows a notice.

use std::sync::mpsc::{self, Receiver, Sender};

use log::{debug, warn};

/// One pending save request: the config file, the source to edit and the
/// value the toggle now asks for.
#[derive(Debug)]
pub struct AutoControlJob {
    pub path: std::path::PathBuf,
    pub source: String,
    pub on: bool,
}

/// The writer thread's report for one job.
#[derive(Debug)]
pub enum AutoControlOutcome {
    /// Written (or already in the wanted state). The writer thread already
    /// recorded the new fingerprint in the shared known slot (only when it
    /// still equalled the one the edit observed), so the outcome carries
    /// nothing more.
    Saved,
    /// The write failed; the file is untouched. `message` is the error text
    /// (the config file's own path, no secrets) for the log and the notice.
    Failed {
        source: String,
        wanted: bool,
        message: String,
    },
}

/// Save the auto-control flag of one source in `config.yaml` on ONE writer
/// thread (T12b task F). Started lazily on the first submit; joined on drop.
pub struct AutoControlSaver {
    /// The job channel's sender. `None` once stopped (drop or no thread).
    tx: Option<Sender<AutoControlJob>>,
    /// The outcome channel's receiver. `None` once the thread is gone.
    rx: Option<Receiver<AutoControlOutcome>>,
    /// Join handle of the writer thread.
    handle: Option<std::thread::JoinHandle<()>>,
    /// The shared "known fingerprint" slot, so the writer thread can
    /// record a successful save's fingerprint before the outcome travels
    /// to the event loop (the watcher race, see the module docs).
    known: crate::config_watch::KnownFingerprint,
}

impl AutoControlSaver {
    pub fn new(known: crate::config_watch::KnownFingerprint) -> Self {
        Self { tx: None, rx: None, handle: None, known }
    }

    /// Hand one save to the writer thread, starting it on the first call.
    /// Returns `false` when the thread could not be started; the caller
    /// then keeps the flag in memory only (the failure is logged there).
    pub fn submit(&mut self, job: AutoControlJob) -> bool {
        if self.tx.is_none() {
            let (tx, rx) = mpsc::channel::<AutoControlJob>();
            let (out_tx, out_rx) = mpsc::channel::<AutoControlOutcome>();
            let known = self.known.clone();
            let spawned = std::thread::Builder::new()
                .name("auto-control-save".to_string())
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        // The outcome channel may be gone (shutdown): ignore.
                        let _ = out_tx.send(run_save(job, &known));
                    }
                });
            match spawned {
                Ok(handle) => {
                    self.tx = Some(tx);
                    self.rx = Some(out_rx);
                    self.handle = Some(handle);
                }
                Err(e) => {
                    warn!("Auto-control save: could not start the writer thread: {e}");
                    return false;
                }
            }
        }
        let Some(tx) = self.tx.as_ref() else {
            return false;
        };
        if tx.send(job).is_err() {
            // The thread died between start and send: treat as a failure so
            // the flag goes back.
            return false;
        }
        true
    }

    /// Drain finished outcomes without blocking (call from the event loop).
    pub fn drain(&mut self) -> Vec<AutoControlOutcome> {
        let mut out = Vec::new();
        let Some(rx) = self.rx.as_mut() else {
            return out;
        };
        while let Ok(outcome) = rx.try_recv() {
            out.push(outcome);
        }
        out
    }

    /// Whether a writer thread is running (tests).
    #[cfg(test)]
    pub fn is_running(&self) -> bool {
        self.tx.is_some()
    }
}

impl AutoControlSaver {
    /// Close the channel and join the writer thread. The outcomes already
    /// produced stay in [`Self::drain`]. Used by [`Drop`] and by tests that
    /// must wait for a save without sleeping.
    pub fn join(&mut self) {
        self.tx = None;
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AutoControlSaver {
    fn drop(&mut self) {
        // Close the channel first: the writer finishes the queued jobs and
        // then exits. The join waits for it, so a toggle just before
        // quitting is written before the app goes away.
        self.join();
    }
}

/// The blocking part: one verified in-place edit of `config.yaml`, then —
/// on THIS thread, before the outcome travels — the shared known
/// fingerprint update (the watcher race; see the module docs).
fn run_save(job: AutoControlJob, known: &crate::config_watch::KnownFingerprint) -> AutoControlOutcome {
    let AutoControlJob { path, source, on } = job;
    match device_manager::set_auto_control(&path, &source, on) {
        Ok(saved) => {
            debug!("Auto-control of {source} = {on} written to {}", path.display());
            record_saved_fingerprint(known, &saved.before, &saved.after);
            AutoControlOutcome::Saved
        }
        Err(e) => {
            let message = e.to_string();
            warn!("Auto-control of {source} = {on} could not be saved: {message}");
            AutoControlOutcome::Failed { source, wanted: on, message }
        }
    }
}

/// Record a successful save's fingerprint (plan T12b Design Note 1): the
/// known fingerprint becomes `after` ONLY when it still equalled `before`.
/// Compare and set happen in one lock of the shared slot, so an outside edit
/// between the two reads still reaches the config watcher (its own compare
/// then sees the new file and applies it). Runs on the writer thread,
/// immediately after the write. Returns whether the slot was updated.
fn record_saved_fingerprint(
    known: &crate::config_watch::KnownFingerprint,
    before: &device_manager::ConfigFingerprint,
    after: &device_manager::ConfigFingerprint,
) -> bool {
    // Poison-safe: a poisoned lock still carries the last known fingerprint.
    let mut guard = known.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref() == Some(before) {
        *guard = Some(after.clone());
        true
    } else {
        debug!("Auto-control save: the known fingerprint moved on; leaving it alone");
        false
    }
}

/// The short overlay notice shown when a save failed (the detail goes to
/// the log; the notice names only the source).
pub fn failure_notice(source: &str) -> String {
    format!("Auto-control for {source} was not saved")
}

/// Put a failed save's flag back (event-loop side): flip `auto_control` of
/// source `name` back to `!wanted` in both configs, by source name, ONLY
/// while it still holds `wanted` — a later toggle or a config change since
/// wins. Marks the list rows dirty so an open list redraws. Returns whether
/// anything changed.
pub(crate) fn roll_back_failed_toggle(
    wm: &mut crate::window::WindowManager,
    name: &str,
    wanted: bool,
) -> bool {
    let mut changed = false;
    for devices in [&mut wm.running_config.devices, &mut wm.full_config.devices] {
        if let Some(device) = devices.iter_mut().find(|device| device.name == name) {
            if device.auto_control == wanted {
                device.auto_control = !wanted;
                changed = true;
            }
        }
    }
    if changed {
        wm.list_sections_dirty = true;
    }
    changed
}
