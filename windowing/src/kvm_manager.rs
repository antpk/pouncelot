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
use input_forwarder::{CH9329Message, Command, Worker, WorkerError};
use log::{debug, error, info, warn};
use project_x_config::ConfigDevice;

use crate::kvm_gesture::KvmState;

/// Creates the command/error channels for one target's CH9329 connection and
/// starts the worker thread. Returns the channels plus whether the worker was
/// started successfully — `false` means the thread spawn failed, and the
/// target is then marked unavailable (see-only) instead of panicking.
/// Production uses [`default_worker_factory`]; tests inject a factory that
/// observes the channels instead of spawning a real worker.
type WorkerFactory<'a> = &'a dyn Fn(&str, u32, usize)
    -> (Sender<CH9329Message>, Receiver<WorkerError>, bool);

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
        Ok(_handle) => (sender, error_rx, true),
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
    /// Sender to the CH9329 worker for this target.
    pub sender: Sender<CH9329Message>,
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

        Self {
            serial_path,
            baud_rate: kvm.baud_rate,
            sender,
            error_rx,
            enabled: available,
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
        Self {
            serial_path: String::new(),
            baud_rate: 9_600,
            sender,
            error_rx,
            enabled: false,
            mouse_buttons: 0,
            last_mouse_pos: None,
            kvm_state: KvmState::Passive,
        }
    }

    /// Try to get the sender for this target's CH9329 worker.
    /// Returns None if KVM is disabled for this target.
    pub fn active_sender(&self) -> Option<&Sender<CH9329Message>> {
        if self.enabled {
            Some(&self.sender)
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
                let _ = self.sender.try_send(CH9329Message {
                    id: 0,
                    command: Command::SendMouse {
                        buttons: self.mouse_buttons,
                        dx,
                        dy,
                        wheel: 0,
                    },
                });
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
        let _ = self.sender.try_send(CH9329Message {
            id: 0,
            command: Command::SendMouse {
                buttons: self.mouse_buttons,
                dx: 0,
                dy: 0,
                wheel: 0,
            },
        });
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
            let _ = self.sender.try_send(CH9329Message {
                id: 0,
                command: Command::SendMouse {
                    buttons: self.mouse_buttons,
                    dx: 0,
                    dy: 0,
                    wheel: wheel_val,
                },
            });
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
            let target = if let Some(ref kvm) = device.kvm {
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

    /// Get the sender for the currently active target.
    /// Returns None if no target is active or if the active target is see-only.
    pub fn active_sender(&self) -> Option<&Sender<CH9329Message>> {
        match (self.active_feed, self.active_feed.and_then(|idx| self.targets.get(idx))) {
            (Some(feed), Some(target)) => {
                if target.enabled {
                    debug!("KvmManager::active_sender: feed {} → {:?} (enabled)", feed, target.serial_path);
                    Some(&target.sender)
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
}
