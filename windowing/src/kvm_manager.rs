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
use input_forwarder::protocol::CH9329Config;
use input_forwarder::{CH9329Message, Command, Worker, WorkerError};
use log::{debug, info, warn};
use project_x_config::{ConfigDevice, KvmConfig};

use crate::kvm_gesture::KvmState;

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
    /// Create a new target state for a KVM-enabled device.
    fn new_from_config(device: &ConfigDevice, idx: usize) -> Self {
        let kvm = device.kvm.as_ref().expect("device should have kvm config");
        let serial_path = kvm
            .serial_port
            .clone()
            .unwrap_or_else(|| format!("/dev/ttyUSB{}", idx));

        info!(
            "TargetKvmState: {} — KVM enabled, serial={}, baud={}",
            device.name, serial_path, kvm.baud_rate
        );

        // Create the CH9329 worker — spawns a background thread internally
        let (worker, sender, error_rx) = Worker::new(&serial_path);
        // Spawn worker on a dedicated thread (name it for debugging)
        std::thread::Builder::new()
            .name(format!("kvm-worker-{}", idx))
            .spawn(move || {
                let _ = worker.run();
            })
            .expect("Failed to spawn KVM worker thread");

        Self {
            serial_path,
            baud_rate: kvm.baud_rate,
            sender,
            error_rx,
            enabled: true,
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

    /// Sync device configuration: apply app settings to the CH9329 dongle.
    ///
    /// Sends GET_CONFIG (for logging current state), then SET_CONFIG with
    /// values from app_config and reasonable defaults for unchanged fields.
    /// All operations are fire-and-forget — no port restart needed for
    /// non-baud changes. Baud changes require a full worker restart after.
    pub fn sync_device_config(&mut self, app_config: &KvmConfig) {
        if !self.enabled {
            return;
        }

        let target_baud = app_config.baud_rate;
        let target_delay = app_config.keyboard_release_delay_ms;

        // 1. Read current config (worker logs it internally via GET_CONFIG)
        let _ = self.sender.send(CH9329Message::new(Command::GetConfig));

        // 2. Build SET_CONFIG payload with target values + sensible defaults
        //    for fields we don't want to zero out (e.g. serial_mode).
        let mut config = CH9329Config::new();
        config.set_baud_rate(target_baud);
        config.set_keyboard_release_delay_ms(target_delay);

        // Set known-good defaults for fields we don't override from YAML.
        // VID/PID are hardcoded to CH9329 composite device values
        // (0x1A86 = WCH/QinHeng, 0x29E1 = CH9329 KVM HID composite PID).
        config.set_vid(0x1A86);                      // WCH vendor ID
        config.set_pid(0x29E1);                      // CH9329 KVM PID
        config.set_chip_mode(0x80);                  // HW composite mode (keyboard+mouse)
        config.set_serial_mode(0x80);                // serial protocol mode
        config.set_address(0x01);                    // UART bus address
        config.set_packet_interval_ms(3);            // packet interval=3ms
        config.set_keyboard_submission_interval_ms(0); // kb_submit=0ms
        config.set_auto_enter_flag(false);           // auto_enter disabled
        config.set_keyboard_fast_submission(false);  // kb_fast_submission disabled

        let _ = self.sender.send(CH9329Message::new(Command::SetConfig(config.to_bytes().to_vec())));

        info!(
            "Target {} — SET_CONFIG: baud={} release_delay={}ms",
            self.serial_path, target_baud, target_delay
        );

        // 3. Send RESET — required for baud changes; harmless (no-op) for others.
        // The worker will detect port disconnect and reopen at new baud if changed.
        let _ = self.sender.send(CH9329Message::new(Command::Reset));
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
    pub fn new(devices: &[ConfigDevice]) -> Self {
        let mut targets = Vec::with_capacity(devices.len());

        for (idx, device) in devices.iter().enumerate() {
            let target = if let Some(ref kvm) = device.kvm {
                if kvm.enabled && !kvm.serial_port.as_ref().map_or(true, |p| p.is_empty()) {
                    let mut target = TargetKvmState::new_from_config(device, idx);
                    // Sync CH9329 device config from app settings (fire-and-forget)
                    target.sync_device_config(kvm);
                    info!(
                        "Target '{}' KVM: {} — baud={}, release_delay={}ms",
                        device.name,
                        target.serial_path,
                        kvm.baud_rate,
                        kvm.keyboard_release_delay_ms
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

                    // If transitioning to passive, also release all keys on the OLD target's worker.
                    // This handles the case where we switch feeds mid-toggle: the previous feed's
                    // CH9329 may still have forwarding active.
                    if new_state == KvmState::Passive {
                        // Send ReleaseAll to current target as safety net
                        let _ = self.targets[idx].sender.send(CH9329Message {
                            id: 0,
                            command: Command::ReleaseAll,
                        });
                    }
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
}
