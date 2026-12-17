//! Per-target KVM (CH9329) connection management.
//!
//! Manages independent CH9329 serial workers for each configured target device.
//! When the user switches feeds, the active target's CH9329 sender becomes the
//! one used by WindowManager for input forwarding.
//!
//! Each KVM-enabled target gets its own worker thread and crossbeam channel.
//! Targets without CH9329 configuration are silently skipped — no error,
//! just video display (see-only mode).

use crossbeam::channel::{Receiver, Sender};
use input_forwarder::{CH9329Message, Worker, WorkerError};
use log::{debug, error, info, warn};
use project_x_config::ConfigDevice;

use crate::gamestream_sink::GameStreamSink;
use crate::input_sink::{Ch9329Sink, InputSink};
use crate::kvm_gesture::KvmState;

/// Creates the command/error channels for one target's CH9329 connection and
/// starts the worker thread. Returns the channels plus whether the worker was
/// started successfully — `false` means the thread spawn failed, and the
/// target is then marked unavailable (see-only) instead of panicking.
/// Production uses [`default_worker_factory`]; tests inject a factory that
/// observes the channels instead of spawning a real worker.
type WorkerFactory<'a> = &'a dyn Fn(&str, u32, usize)
    -> (Sender<CH9329Message>, Receiver<WorkerError>, bool);

/// Join handles of the worker threads spawned by [`default_worker_factory`],
/// so shutdown can wait (bounded) for them to release their serial ports.
static WORKER_HANDLES: std::sync::Mutex<Vec<std::thread::JoinHandle<()>>> =
    std::sync::Mutex::new(Vec::new());

fn register_worker(handle: std::thread::JoinHandle<()>) {
    // Poison-safe: a panicked holder must not stop shutdown bookkeeping.
    WORKER_HANDLES.lock().unwrap_or_else(|e| e.into_inner()).push(handle);
}

/// Wait up to `timeout` for every registered worker thread to exit, joining
/// the ones that did. Workers exit once their command sender is dropped.
/// Returns `true` if all workers finished in time; stragglers are logged and
/// left running.
pub fn join_workers(timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    let mut handles: Vec<_> = std::mem::take(&mut *WORKER_HANDLES.lock().unwrap_or_else(|e| e.into_inner()));
    while !handles.is_empty() {
        let (done, pending): (Vec<_>, Vec<_>) = handles.into_iter().partition(|h| h.is_finished());
        for h in done {
            if h.join().is_err() {
                warn!("KVM worker thread panicked");
            }
        }
        handles = pending;
        if handles.is_empty() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            warn!("{} KVM worker thread(s) did not exit within {:?}", handles.len(), timeout);
            // Keep them registered so a later call can still observe them.
            WORKER_HANDLES.lock().unwrap_or_else(|e| e.into_inner()).extend(handles);
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    true
}

/// Default factory: build a [`Worker`] that opens the serial port at
/// `baud_rate`, spawn it on a dedicated thread, and return its channels.
///
/// A failed thread spawn is logged and reported as `false` — never a panic:
/// release builds use `panic = "abort"`, so a panic would kill the whole app.
/// On failure the worker is dropped with the failed spawn closure, which also
/// drops its channel receivers, so the returned sender is already disconnected.
fn default_worker_factory(
    serial_path: &str,
    baud_rate: u32,
    idx: usize,
) -> (Sender<CH9329Message>, Receiver<WorkerError>, bool) {
    let (worker, sender, error_rx) = Worker::new_with_baud(serial_path, baud_rate);
    match std::thread::Builder::new()
        .name(format!("kvm-worker-{}", idx))
        .spawn(move || {
            let _ = worker.run();
        })
    {
        Ok(handle) => {
            register_worker(handle);
            (sender, error_rx, true)
        }
        Err(e) => {
            error!(
                "Failed to spawn KVM worker thread for {} (idx {}): {} — target marked unavailable",
                serial_path, idx, e
            );
            (sender, error_rx, false)
        }
    }
}

/// Per-target KVM state and connection handle.
pub struct TargetKvmState {
    /// Serial port path for this target's CH9329 device.
    pub serial_path: String,
    /// Baud rate (default: 115200).
    pub baud_rate: u32,
    /// Input sink for this target (a [`Ch9329Sink`] over its worker's channel).
    pub sender: Box<dyn InputSink>,
    /// Error receiver from this target's worker (crossbeam for async drain).
    pub error_rx: Receiver<WorkerError>,
    /// Whether KVM input forwarding is enabled for this target.
    pub enabled: bool,
    /// Current tracked mouse button state bitmask (bit 0=left, bit 1=right, bit 2=middle).
    pub mouse_buttons: u8,
    /// Last known mouse position in pixels (for delta calculation).
    pub last_mouse_pos: Option<(i32, i32)>,
    /// KVM toggle state (passive ↔ active).
    pub kvm_state: KvmState,
}

impl TargetKvmState {
    /// Create a new target state for a KVM-enabled device, using `factory`
    /// to create the worker channels (production passes
    /// [`default_worker_factory`], which spawns the worker thread).
    fn new_from_config_with(
        device: &ConfigDevice,
        idx: usize,
        factory: WorkerFactory,
    ) -> Self {
        let kvm = device.kvm.as_ref().expect("device should have kvm config");
        let serial_path = kvm
            .serial_port
            .clone()
            .unwrap_or_else(|| format!("/dev/ttyUSB{}", idx));

        info!(
            "TargetKvmState: {} — KVM enabled, serial={}, baud={}",
            device.name, serial_path, kvm.baud_rate
        );

        // Create the CH9329 worker at the configured baud rate. The chip is
        // NOT reconfigured here — its baud rate must already match `kvm.baud_rate`.
        //
        // NOTE: `kvm.keyboard_release_delay_ms` is deliberately NOT consumed
        // here. Its only consumer was the startup config sync (GetConfig /
        // SetConfig), which was removed — the app must never write CH9329
        // configuration automatically (config writes have bricked devices).
        // The field remains in the YAML schema for compatibility only; do not
        // reintroduce a config write to use it.
        let (sender, error_rx, available) = factory(&serial_path, kvm.baud_rate, idx);
        if !available {
            error!(
                "TargetKvmState: {} — worker unavailable; target degraded to see-only",
                serial_path
            );
        }

        Self::new(
            serial_path,
            kvm.baud_rate,
            Box::new(Ch9329Sink::new(sender)),
            error_rx,
            available,
        )
    }

    /// Create a target state that forwards input to `sender`.
    fn new(
        serial_path: String,
        baud_rate: u32,
        sender: Box<dyn InputSink>,
        error_rx: Receiver<WorkerError>,
        enabled: bool,
    ) -> Self {
        Self {
            serial_path,
            baud_rate,
            sender,
            error_rx,
            enabled,
            mouse_buttons: 0,
            last_mouse_pos: None,
            kvm_state: KvmState::Passive,
        }
    }

    /// Create a new target state for a non-KVM (see-only) device.
    fn disabled(name: &str) -> Self {
        // Create a no-op sender/receiver pair using a bounded channel.
        // The no-op sender is never used — this just satisfies the type system.
        let (sender, _rx) = crossbeam::channel::bounded::<CH9329Message>(1);
        let (_error_tx, error_rx) = crossbeam::channel::unbounded::<WorkerError>();
        info!(
            "TargetKvmState: {} — KVM disabled (see-only mode)",
            name
        );
        Self::new(
            String::new(),
            9_600,
            Box::new(Ch9329Sink::new(sender)),
            error_rx,
            false,
        )
    }

    /// Try to get the input sink for this target.
    /// Returns None if KVM is disabled for this target.
    pub fn active_sender(&self) -> Option<&dyn InputSink> {
        if self.enabled {
            Some(self.sender.as_ref())
        } else {
            None
        }
    }

    /// Check if this target has any pending worker errors.
    pub fn drain_errors(&mut self) -> Vec<WorkerError> {
        let mut errors = Vec::new();
        while let Ok(err) = self.error_rx.try_recv() {
            warn!("KVM worker error for serial {}: {}", self.serial_path, err);
            errors.push(err);
        }
        errors
    }

    /// Update the KVM toggle state and perform transition actions.
    pub fn set_kvm_state(&mut self, new_state: KvmState) {
        if self.kvm_state == new_state {
            return;
        }
        debug!(
            "KVM toggle target {}: {:?} → {:?}",
            self.serial_path, self.kvm_state, new_state
        );
        self.kvm_state = new_state;
    }



    /// Handle mouse cursor movement: calculate delta and send to CH9329.
    pub fn handle_mouse_move(&mut self, px: i32, py: i32) {
        if !self.enabled {
            return;
        }
        if let Some((old_x, old_y)) = self.last_mouse_pos {
            let dx = (px - old_x).max(-127_i32).min(127) as i8;
            let dy = (py - old_y).max(-127_i32).min(127) as i8;
            if dx != 0 || dy != 0 {
                let _ = self.sender.send_mouse_report(self.mouse_buttons, dx, dy, 0);
            }
        }
        self.last_mouse_pos = Some((px, py));
    }

    /// Handle mouse button press/release.
    pub fn handle_mouse_button(&mut self, pressed: bool, button: &winit::event::MouseButton) {
        if !self.enabled {
            return;
        }
        match (button, pressed) {
            (winit::event::MouseButton::Left, true) => self.mouse_buttons |= 0x01,
            (winit::event::MouseButton::Left, false) => self.mouse_buttons &= !0x01,
            (winit::event::MouseButton::Right, true) => self.mouse_buttons |= 0x02,
            (winit::event::MouseButton::Right, false) => self.mouse_buttons &= !0x02,
            (winit::event::MouseButton::Middle, true) => self.mouse_buttons |= 0x04,
            (winit::event::MouseButton::Middle, false) => self.mouse_buttons &= !0x04,
            _ => {}
        }
        let _ = self.sender.send_mouse_report(self.mouse_buttons, 0, 0, 0);
    }

    /// Handle mouse scroll wheel.
    pub fn handle_mouse_wheel(&mut self, delta: &winit::event::MouseScrollDelta) -> Option<i8> {
        if !self.enabled {
            return None;
        }
        let wheel_val = match delta {
            winit::event::MouseScrollDelta::LineDelta(_, dy) => {
                (*dy as i32 * 4).max(-127_i32).min(127) as i8
            }
            winit::event::MouseScrollDelta::PixelDelta(pos) => {
                (pos.y as i32 * 4).max(-127_i32).min(127) as i8
            }
        };
        if wheel_val != 0 {
            let _ = self.sender.send_mouse_report(self.mouse_buttons, 0, 0, wheel_val);
        }
        Some(wheel_val)
    }

    /// Set the active feed index (used to track which target is currently shown).
    pub fn set_active_feed(&mut self, idx: usize) {
        // Update tracking state — nothing more needed since we maintain
        // all connections open and only toggle forwarding per target.
        debug!("Target {}: now tracking feed {}", self.serial_path, idx);
    }
}

/// Manages CH9329 connections for all configured targets.
///
/// On startup, creates a worker thread for each KVM-enabled target.
/// All connections remain open; input forwarding toggles per target via the
/// triple-Ctrl gesture detection on whichever target is currently active.
pub struct KvmManager {
    /// Per-target state keyed by feed index (0-based).
    targets: Vec<TargetKvmState>,
    /// Currently active target feed index.
    active_feed: Option<usize>,
}

impl KvmManager {
    /// Create a new KVM manager from per-device configuration.
    ///
    /// Spawns one worker thread per KVM-enabled device. Devices without KVM
    /// config or with KVM disabled are created in "see-only" mode (no connection).
    ///
    /// The app NEVER writes CH9329 device configuration automatically — no
    /// GetConfig/SetConfig/Reset or any other config command is sent at
    /// startup or any other time (config writes have bricked devices). The
    /// dongle must already be configured out-of-band; `kvm.baud_rate` in the
    /// YAML must match the baud rate the chip is already set to and is only
    /// used to open the serial port.
    pub fn new(devices: &[ConfigDevice]) -> Self {
        Self::new_with_factory(devices, &default_worker_factory)
    }

    /// Internal constructor allowing tests to inject a worker factory.
    fn new_with_factory(devices: &[ConfigDevice], factory: WorkerFactory) -> Self {
        let mut targets = Vec::with_capacity(devices.len());

        for (idx, device) in devices.iter().enumerate() {
            let target = if device.gamestream.is_some() {
                // Network feeds forward input over GameStream, never CH9329:
                // `kvm.serial_port` is ignored for them (see sample_config.yaml).
                if device.kvm.as_ref().is_some_and(|k| k.serial_port.is_some()) {
                    warn!(
                        "Target '{}' is a gamestream feed — ignoring kvm.serial_port",
                        device.name
                    );
                }
                if device.kvm.as_ref().is_some_and(|k| k.enabled) {
                    // GameStream input needs no serial worker: the moonlight
                    // library owns its own network queue, so LiSend* calls are
                    // process-global and safe from the event-loop thread.
                    // Until a live session exists every LiSend* returns -2;
                    // the sink logs at debug level and never panics.
                    // Resolved (story 3): the session needs no error channel
                    // here — session lifecycle events flow through the
                    // capture thread's SessionEvent status channel instead,
                    // and input is fire-and-forget on a best-effort basis.
                    let (_error_tx, error_rx) = crossbeam::channel::unbounded::<WorkerError>();
                    info!(
                        "Target '{}' KVM: GameStream network input (no serial worker)",
                        device.name
                    );
                    TargetKvmState::new(
                        String::new(),
                        0,
                        Box::new(GameStreamSink::new()),
                        error_rx,
                        true,
                    )
                } else {
                    TargetKvmState::disabled(&device.name)
                }
            } else if let Some(ref kvm) = device.kvm {
                if kvm.enabled && !kvm.serial_port.as_ref().map_or(true, |p| p.is_empty()) {
                    let target = TargetKvmState::new_from_config_with(device, idx, factory);
                    info!(
                        "Target '{}' KVM: {} — baud={}",
                        device.name,
                        target.serial_path,
                        kvm.baud_rate
                    );
                    target
                } else {
                    info!(
                        "Target '{}' KVM: enabled={}, serial_port={:?} — see-only mode",
                        device.name, kvm.enabled, kvm.serial_port
                    );
                    TargetKvmState::disabled(&device.name)
                }
            } else {
                // No KVM config at all — treat as see-only
                TargetKvmState::disabled(&device.name)
            };
            targets.push(target);
        }

        info!(
            "KvmManager created: {} targets, {} with active connections",
            targets.len(),
            targets.iter().filter(|t| t.enabled).count()
        );

        Self {
            targets,
            active_feed: None,
        }
    }

    /// Get the number of configured targets.
    pub fn target_count(&self) -> usize {
        self.targets.len()
    }

    /// Switch to a new active feed index.
    ///
    /// - If KVM is disabled for this target: no-op (just video display).
    /// - If KVM is enabled: the target's connection is already open from startup.
    ///   Any previous target's forwarding state is preserved (won't interfere).
    pub fn switch_target(&mut self, feed_index: usize) -> Result<(), String> {
        if feed_index >= self.targets.len() {
            return Err(format!(
                "Feed index {} out of range ({} targets)",
                feed_index,
                self.targets.len()
            ));
        }

        let old_feed = self.active_feed;
        if old_feed == Some(feed_index) {
            // Already on this target — no-op
            return Ok(());
        }

        info!("KVM switch: feed {:?} → {}", old_feed, feed_index);

        // If we had a previous active target and it's now becoming passive,
        // send ReleaseAll to clear any stuck keys.
        if let Some(prev) = old_feed {
            if self.targets[prev].enabled {
                // The target was already in passive mode (default on switch),
                // so no additional teardown needed. Forwarding only toggles
                // via the gesture detector in WindowManager.
            }
        }

        self.active_feed = Some(feed_index);
        self.targets[feed_index].set_active_feed(feed_index);

        info!(
            "Active KVM target now: feed {} ({})",
            feed_index,
            if self.targets[feed_index].enabled {
                &self.targets[feed_index].serial_path
            } else {
                "(see-only)"
            }
        );

        Ok(())
    }

    /// Get the input sink for the currently active target.
    /// Returns None if no target is active or if the active target is see-only.
    pub fn active_sender(&self) -> Option<&dyn InputSink> {
        match (self.active_feed, self.active_feed.and_then(|idx| self.targets.get(idx))) {
            (Some(feed), Some(target)) => {
                if target.enabled {
                    debug!("KvmManager::active_sender: feed {} → {:?} (enabled)", feed, target.serial_path);
                    Some(target.sender.as_ref())
                } else {
                    debug!("KvmManager::active_sender: feed {} → see-only (disabled)", feed);
                    None
                }
            }
            (Some(feed), None) => {
                warn!("KvmManager::active_sender: feed {} out of range ({} targets)", feed, self.targets.len());
                None
            }
            (None, _) => {
                debug!("KvmManager::active_sender: no active_feed set");
                None
            }
        }
    }

    /// Mutable variant of [`KvmManager::active_sender`], for sending input.
    pub fn active_sender_mut(&mut self) -> Option<&mut (dyn InputSink + 'static)> {
        let Some(feed) = self.active_feed else {
            debug!("KvmManager::active_sender: no active_feed set");
            return None;
        };
        let target_count = self.targets.len();
        let Some(target) = self.targets.get_mut(feed) else {
            warn!("KvmManager::active_sender: feed {} out of range ({} targets)", feed, target_count);
            return None;
        };
        if target.enabled {
            debug!("KvmManager::active_sender: feed {} → {:?} (enabled)", feed, target.serial_path);
            Some(target.sender.as_mut())
        } else {
            debug!("KvmManager::active_sender: feed {} → see-only (disabled)", feed);
            None
        }
    }

    /// Build a manager with one enabled target per sink, feed 0 active.
    #[cfg(test)]
    pub(crate) fn with_sinks(sinks: Vec<Box<dyn InputSink>>) -> Self {
        let targets = sinks
            .into_iter()
            .enumerate()
            .map(|(idx, sink)| {
                let (_error_tx, error_rx) = crossbeam::channel::unbounded();
                TargetKvmState::new(format!("test-sink-{}", idx), 9_600, sink, error_rx, true)
            })
            .collect();
        Self {
            targets,
            active_feed: Some(0),
        }
    }

    /// Drop every target (and with it each worker's command sender), then wait
    /// up to `timeout` for the worker threads to exit and close their ports.
    /// The worker protocol is unchanged: workers already stop when their
    /// channel disconnects. Returns `true` if all workers finished in time.
    pub fn shutdown(&mut self, timeout: std::time::Duration) -> bool {
        self.targets.clear();
        self.active_feed = None;
        join_workers(timeout)
    }

    /// Get the KVM state of the currently active target.
    pub fn active_kvm_state(&self) -> KvmState {
        let state = self.active_feed
            .and_then(|idx| self.targets.get(idx).map(|t| t.kvm_state))
            .unwrap_or(KvmState::Passive);
        debug!("KvmManager::active_kvm_state: feed={:?} → {:?}", self.active_feed, state);
        state
    }

    /// Set the KVM state for the currently active target.
    pub fn set_active_kvm_state(&mut self, state: KvmState) {
        if let Some(idx) = self.active_feed {
            if idx < self.targets.len() {
                self.targets[idx].set_kvm_state(state);
            }
        }
    }

    /// Get the currently active feed index.
    pub fn active_feed(&self) -> Option<usize> {
        self.active_feed
    }

    /// Check whether the active target's KVM connection is enabled.
    /// Returns `false` if no target is active or the active target is see-only.
    pub fn active_target_enabled(&self) -> bool {
        self.active_feed().is_some_and(|idx| self.targets.get(idx).map_or(false, |t| t.enabled))
    }

    /// Check for errors from any worker thread.
    /// Returns a list of all accumulated errors (draining each receiver).
    pub fn check_errors(&mut self) -> Vec<WorkerError> {
        let mut all_errors = Vec::new();
        for target in &mut self.targets {
            let errs = target.drain_errors();
            if !errs.is_empty() {
                all_errors.extend(errs);
            }
        }
        all_errors
    }

    /// Set mouse buttons for the active target (from WindowManager event handling).
    pub fn set_mouse_buttons(&mut self, idx: usize, buttons: u8) {
        if let Some(ref mut target) = self.targets.get_mut(idx) {
            target.mouse_buttons = buttons;
        }
    }

    /// Handle mouse movement for the active target.
    pub fn handle_active_mouse_move(&mut self, px: i32, py: i32) {
        if let Some(idx) = self.active_feed {
            if idx < self.targets.len() {
                self.targets[idx].handle_mouse_move(px, py);
            }
        }
    }

    /// Handle mouse button for the active target.
    pub fn handle_active_mouse_button(&mut self, pressed: bool, button: &winit::event::MouseButton) {
        if let Some(idx) = self.active_feed {
            if idx < self.targets.len() {
                self.targets[idx].handle_mouse_button(pressed, button);
            }
        }
    }

    /// Handle scroll wheel for the active target.
    pub fn handle_active_mouse_wheel(&mut self, delta: &winit::event::MouseScrollDelta) -> Option<i8> {
        if let Some(idx) = self.active_feed {
            if idx < self.targets.len() {
                return self.targets[idx].handle_mouse_wheel(delta);
            }
        }
        None
    }

    /// Set the current KVM state for the active target, triggering transition actions.
    pub fn set_kvm_state_for_active(&mut self, new_state: KvmState) {
        if let Some(idx) = self.active_feed {
            if idx < self.targets.len() {
                let state_changed = self.targets[idx].kvm_state != new_state;
                if state_changed {
                    debug!(
                        "KVM toggle target {}: {:?} → {:?}",
                        self.targets[idx].serial_path,
                        self.targets[idx].kvm_state,
                        new_state
                    );
                    self.targets[idx].set_kvm_state(new_state);

                    // NOTE: ReleaseAll on the Passive transition is owned by
                    // window.rs — WindowManager::toggle_to_passive sends it
                    // via the active sender and latches pending_release_all
                    // for retry when the channel is Full (must-deliver
                    // path). Do NOT duplicate it here: a second best-effort
                    // ReleaseAll would race the window's retry path and could
                    // arrive after a newer key press. WindowManager is the
                    // only caller of this method, and it always follows the
                    // Active → Passive transition with toggle_to_passive,
                    // which owns the release.
                }
            }
        }
    }

    /// Reset mouse tracking state (called when feed changes).
    pub fn reset_mouse_state(&mut self, idx: usize) {
        if let Some(ref mut target) = self.targets.get_mut(idx) {
            target.last_mouse_pos = None;
            target.mouse_buttons = 0;
        }
    }

    /// Reset mouse tracking for all targets.
    pub fn reset_all_mouse_state(&mut self) {
        for target in &mut self.targets {
            target.last_mouse_pos = None;
            target.mouse_buttons = 0;
        }
    }

    /// Reset mouse state for the previously active target when switching.
    pub fn reset_inactive_mouse_state(&mut self) {
        if let Some(idx) = self.active_feed {
            if idx < self.targets.len() {
                // Reset the target we're switching away from (if it had one)
            }
        }
        // Reset current target's mouse state too
        if let Some(idx) = self.active_feed {
            if idx < self.targets.len() {
                self.targets[idx].mouse_buttons = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use project_x_config::KvmConfig;

    fn make_test_device(name: &str, kvm_enabled: bool) -> ConfigDevice {
        let mut device = ConfigDevice {
            name: name.to_string(),
            enabled: true,
            by_id: format!("/dev/v4l/by-id/usb-Test_{}_video-if00", name),
            video_node: None,
            yuv_color_range: project_x_config::YuvColorRange::Full,
            yuv_color_matrix: project_x_config::YuvColorMatrix::default(),
            brightness_offset: None,
            contrast: None,
            preferred_format: None,
            target_resolution: None,
            target_fps: None,
            audio_enabled: None,
            audio_input_device: None,
            controls: None,
            kvm: None,
            gamestream: None,
        };
        if kvm_enabled {
            device.kvm = Some(KvmConfig {
                enabled: true,
                serial_port: Some(format!("/dev/ttyUSB{}", name.len() % 10)),
                baud_rate: 9_600,
                toggle_window: 1.0,
                default_mode: "relative".to_string(),
                keyboard_release_delay_ms: 1,
            });
        }
        device
    }

    #[test]
    fn test_join_workers_waits_for_registered_threads() {
        let (tx, rx) = crossbeam::channel::bounded::<()>(1);
        register_worker(std::thread::spawn(move || {
            let _ = rx.recv();
        }));
        // Still running: the bounded wait gives up.
        assert!(!join_workers(std::time::Duration::from_millis(30)));
        drop(tx);
        assert!(join_workers(std::time::Duration::from_secs(2)));
    }

    #[test]
    fn test_kvm_manager_with_no_devices() {
        let manager = KvmManager::new(&[]);
        assert_eq!(manager.target_count(), 0);
        assert_eq!(manager.active_feed(), None);
        assert!(manager.active_sender().is_none());
    }

    #[test]
    fn test_kvm_manager_with_disabled_device() {
        let devices = vec![make_test_device("device1", false)];
        let manager = KvmManager::new(&devices);
        assert_eq!(manager.target_count(), 1);
        // The enabled device should have its worker spawned (blocking for port open)
        // In test env, serial port won't exist — so the worker will fail to connect.
        // We only verify that the manager was created without panicking.
    }

    /// Pins the bricking fix: `KvmManager::new` must not send ANY command to
    /// the CH9329 at startup — in particular no GetConfig/SetConfig/Reset.
    /// The worker's command channel is not observable through the public API
    /// (the receiver lives inside `Worker`), so the test injects a factory
    /// that captures the channel instead of spawning a real worker. The
    /// captured baud rate also pins that the worker is created at the
    /// configured `kvm.baud_rate`, not the 9600 default.
    #[test]
    fn test_kvm_manager_startup_sends_no_commands() {
        use std::sync::Mutex;

        let observed_rxs: Mutex<Vec<Receiver<CH9329Message>>> = Mutex::new(Vec::new());
        let observed_bauds: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let factory = |_serial_path: &str, baud_rate: u32, _idx: usize| {
            let (tx, rx) = crossbeam::channel::bounded::<CH9329Message>(32);
            observed_rxs.lock().unwrap().push(rx);
            observed_bauds.lock().unwrap().push(baud_rate);
            let (_err_tx, err_rx) = crossbeam::channel::unbounded::<WorkerError>();
            (tx, err_rx, true)
        };

        let mut device = make_test_device("kvm-target", true);
        // Use a baud rate distinct from the Worker default (9600) and a path
        // that does not exist — no real serial device is ever opened.
        device.kvm.as_mut().unwrap().baud_rate = 115_200;
        device.kvm.as_mut().unwrap().serial_port =
            Some("/dev/ttyUSB-no-such-device".to_string());

        let manager = KvmManager::new_with_factory(&[device], &factory);

        assert_eq!(manager.target_count(), 1);
        assert!(manager.active_sender().is_none()); // no feed active yet

        // The worker must be created at the YAML-configured baud rate.
        assert_eq!(*observed_bauds.lock().unwrap(), vec![115_200]);

        // Startup must queue zero commands: the old code sent
        // GetConfig + SetConfig + Reset here, which bricked devices.
        for rx in observed_rxs.lock().unwrap().iter() {
            let queued = rx.try_recv();
            assert!(
                queued.is_err(),
                "KvmManager::new queued a command at startup ({:?}); \
                 the app must never write CH9329 config automatically",
                queued.ok()
            );
        }
    }

    /// A gamestream feed never gets a CH9329 worker, even if its kvm block
    /// carries a serial_port copied from a capture-card entry.
    #[test]
    fn test_gamestream_device_never_spawns_serial_worker() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let spawned = AtomicUsize::new(0);
        let factory = |_serial_path: &str, _baud_rate: u32, _idx: usize| {
            spawned.fetch_add(1, Ordering::SeqCst);
            let (tx, _rx) = crossbeam::channel::bounded::<CH9329Message>(32);
            let (_err_tx, err_rx) = crossbeam::channel::unbounded::<WorkerError>();
            (tx, err_rx, true)
        };

        let mut device = make_test_device("office-pc", true);
        device.by_id = String::new();
        device.gamestream = Some(project_x_config::GameStreamConfig {
            host: "192.0.2.10".to_string(),
            ..Default::default()
        });
        device.kvm.as_mut().unwrap().serial_port =
            Some("/dev/ttyUSB-no-such-device".to_string());

        let manager = KvmManager::new_with_factory(&[device], &factory);

        assert_eq!(manager.target_count(), 1);
        assert_eq!(spawned.load(Ordering::SeqCst), 0);
    }

    use crate::input_sink::fake::{Call, RecordingSink};
    use winit::event::{MouseButton, MouseScrollDelta};

    fn report(buttons: u8, dx: i8, dy: i8, wheel: i8) -> Call {
        Call::MouseReport { buttons, dx, dy, wheel }
    }

    fn manager_with_fake() -> (KvmManager, RecordingSink) {
        let fake = RecordingSink::default();
        let manager = KvmManager::with_sinks(vec![Box::new(fake.clone())]);
        (manager, fake)
    }

    #[test]
    fn test_mouse_move_routes_through_sink() {
        let (mut manager, fake) = manager_with_fake();
        manager.handle_active_mouse_move(100, 100);
        assert_eq!(fake.take(), vec![], "the first position only seeds the delta");
        manager.handle_active_mouse_move(110, 95);
        manager.handle_active_mouse_move(500, -500);
        assert_eq!(fake.take(), vec![report(0, 10, -5, 0), report(0, 127, -127, 0)]);
    }

    #[test]
    fn test_click_routes_through_sink() {
        let (mut manager, fake) = manager_with_fake();
        manager.handle_active_mouse_button(true, &MouseButton::Left);
        manager.handle_active_mouse_button(true, &MouseButton::Right);
        manager.handle_active_mouse_button(false, &MouseButton::Left);
        manager.handle_active_mouse_button(false, &MouseButton::Right);
        assert_eq!(
            fake.take(),
            vec![report(1, 0, 0, 0), report(3, 0, 0, 0), report(2, 0, 0, 0), report(0, 0, 0, 0)]
        );
    }

    #[test]
    fn test_scroll_routes_through_sink() {
        let (mut manager, fake) = manager_with_fake();
        manager.set_mouse_buttons(0, 0x04);
        assert_eq!(
            manager.handle_active_mouse_wheel(&MouseScrollDelta::LineDelta(0.0, -2.0)),
            Some(-8)
        );
        assert_eq!(
            manager.handle_active_mouse_wheel(&MouseScrollDelta::LineDelta(0.0, 0.0)),
            Some(0)
        );
        assert_eq!(fake.take(), vec![report(0x04, 0, 0, -8)]);
    }

    #[test]
    fn test_active_sender_follows_the_active_target() {
        let (first, second) = (RecordingSink::default(), RecordingSink::default());
        let mut manager =
            KvmManager::with_sinks(vec![Box::new(first.clone()), Box::new(second.clone())]);
        manager.switch_target(1).unwrap();
        let _ = manager.active_sender_mut().unwrap().release_all();
        assert_eq!(first.take(), vec![]);
        assert_eq!(second.take(), vec![Call::ReleaseAll]);
        assert!(manager.active_sender().unwrap().same_channel(&second));
        manager.targets[1].enabled = false;
        assert!(manager.active_sender_mut().is_none());
    }
}
