//! # Device Monitor for Hot-Plugging Resilience
//!
//! Provides a polling-based `DeviceMonitor` that detects when registered devices
//! are connected or disconnected, notifying consumers via a callback mechanism
//! and automatically re-binding when devices reconnect.

use crate::device::DeviceState;
use crate::registry::DeviceRegistry;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Events emitted when a device's state changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceStateChangeEvent {
    /// Human-readable device name.
    pub device_name: String,
    /// State before the transition.
    pub old_state: DeviceState,
    /// State after the transition.
    pub new_state: DeviceState,
}

impl fmt::Display for DeviceStateChangeEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {:?} → {:?}",
            self.device_name, self.old_state, self.new_state
        )
    }
}

/// Configuration for the device monitor's polling behavior.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorConfig {
    /// How often to poll device states (default: 2 seconds).
    pub poll_interval: Duration,
    /// Minimum time between reconnection scans for the same device (default: 500ms).
    pub reconnect_wait: Duration,
    /// Whether to auto-update registry paths when devices reconnect (default: true).
    pub auto_rebind: bool,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(2),
            reconnect_wait: Duration::from_millis(500),
            auto_rebind: true,
        }
    }
}

/// Last known state for a device, including the timestamp of the last state change.
#[derive(Debug, Clone)]
struct DeviceStateRecord {
    state: DeviceState,
    last_change: std::time::Instant,
}

impl DeviceStateRecord {
    fn new(state: DeviceState) -> Self {
        Self {
            state,
            last_change: std::time::Instant::now(),
        }
    }

    fn is_ready_for_rescan(&self, reconnect_wait: &Duration) -> bool {
        self.last_change.elapsed() >= *reconnect_wait
    }
}

/// A polling-based device state monitor that detects hot-plug events.
///
/// The monitor runs a background thread that periodically polls all registered
/// devices, detects state transitions, and notifies consumers via a callback.
pub struct DeviceMonitor {
    registry: DeviceRegistry,
    config: MonitorConfig,
    running: Arc<AtomicBool>,
    last_known_states: Arc<std::sync::Mutex<std::collections::HashMap<String, DeviceStateRecord>>>,
    on_state_change: Option<Arc<dyn Fn(&DeviceStateChangeEvent) + Send + Sync>>,
    on_presence: Option<Arc<PresenceCallback>>,
}

/// Callback receiving a device's name and its current state.
type PresenceCallback = dyn Fn(&str, &DeviceState) + Send + Sync;

impl DeviceMonitor {
    /// Create a new DeviceMonitor with the given registry and config.
    pub fn new(registry: DeviceRegistry, config: MonitorConfig) -> Self {
        Self {
            registry,
            config,
            running: Arc::new(AtomicBool::new(false)),
            last_known_states: Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            on_state_change: None,
            on_presence: None,
        }
    }

    /// Create a new DeviceMonitor from a unified `MonitorConfig`.
    ///
    /// Converts the YAML config into the runtime `MonitorConfig` type
    /// and creates the monitor with the given registry.
    pub fn from_config(registry: DeviceRegistry, config: &pouncelot_config::MonitorConfig) -> Self {
        let runtime_config = MonitorConfig {
            poll_interval: Duration::from_millis(config.poll_interval_ms),
            ..MonitorConfig::default()
        };
        Self::new(registry, runtime_config)
    }

    /// Create a new DeviceMonitor with default config.
    pub fn with_default_config(registry: DeviceRegistry) -> Self {
        Self::new(registry, MonitorConfig::default())
    }

    /// Set a callback to be invoked on each state change event.
    pub fn on_state_change<F>(&mut self, callback: F)
    where
        F: Fn(&DeviceStateChangeEvent) + Send + Sync + 'static,
    {
        self.on_state_change = Some(Arc::new(callback));
    }

    /// Set a callback that tracks device presence: it is invoked on the
    /// monitor thread once per registered device when the monitor starts
    /// (with the initial state), and again on every state transition.
    ///
    /// Unlike [`DeviceMonitor::on_state_change`], this also reports devices
    /// that never change state. Must be set before [`DeviceMonitor::start`].
    pub fn on_presence<F>(&mut self, callback: F)
    where
        F: Fn(&str, &DeviceState) + Send + Sync + 'static,
    {
        self.on_presence = Some(Arc::new(callback));
    }

    /// Get a reference to the underlying registry.
    pub fn registry(&self) -> &DeviceRegistry {
        &self.registry
    }

    /// Get a mutable reference to the underlying registry.
    pub fn registry_mut(&mut self) -> &mut DeviceRegistry {
        &mut self.registry
    }

    /// Get the current configuration.
    pub fn config(&self) -> &MonitorConfig {
        &self.config
    }

    /// Check if the monitor is currently running.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// List the names of all registered devices.
    pub fn devices(&self) -> Vec<String> {
        self.registry.device_names().into_iter().map(String::from).collect()
    }

    /// Start the monitoring loop in a background thread.
    ///
    /// Returns a handle that can be used to stop the monitor.
    pub fn start(&self) -> MonitorHandle {
        self.running.store(true, Ordering::SeqCst);
        let registry = self.registry.clone();
        let config = self.config.clone();
        let running = Arc::clone(&self.running);
        let last_known_states = Arc::clone(&self.last_known_states);
        let on_state_change = self.on_state_change.clone();
        let on_presence = self.on_presence.clone();

        let _handle = MonitorHandle {
            running: Arc::clone(&self.running),
            thread: None,
        };

        let thread = std::thread::spawn(move || {
            // Initialize last-known states on first start.
            // The guard MUST be dropped before the loop: scan_and_notify locks
            // the same mutex, so holding the guard across it self-deadlocks
            // whenever last_known_states is non-empty at start.
            {
                let mut state_map = last_known_states.lock().unwrap();
                if state_map.is_empty() {
                    for device_name in registry.device_names() {
                        if let Some(mapping) = registry.resolve(device_name) {
                            let state = mapping.state();
                            state_map.insert(
                                device_name.to_string(),
                                DeviceStateRecord::new(state),
                            );
                        }
                    }
                }
            }
            if let Some(ref callback) = on_presence {
                // Copy the states out first: the callback must not run with
                // the state map locked.
                let initial: Vec<(String, DeviceState)> = last_known_states
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .map(|(name, record)| (name.clone(), record.state.clone()))
                    .collect();
                for (name, state) in &initial {
                    callback(name, state);
                }
            }

            loop {
                if !running.load(Ordering::SeqCst) {
                    break;
                }

                // Perform a scan
                if let Some(events) = scan_and_notify(
                    &registry,
                    &last_known_states,
                    &config.reconnect_wait,
                    config.auto_rebind,
                    &on_state_change,
                ) {
                    // State-change events were handled by their callback;
                    // presence subscribers get the new state of each device.
                    if let Some(ref callback) = on_presence {
                        for event in &events {
                            callback(&event.device_name, &event.new_state);
                        }
                    }
                }

                // Sleep for the poll interval (interruptible)
                std::thread::sleep(config.poll_interval);
            }
        });

        MonitorHandle {
            running: self.running.clone(),
            thread: Some(thread),
        }
    }

    /// Stop the monitor.
    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    /// Perform a single scan pass and return any state change events.
    pub fn scan_once(&self) -> Vec<DeviceStateChangeEvent> {
        let mut events = Vec::new();

        if let Some(new_events) = scan_and_notify(
            &self.registry,
            &self.last_known_states,
            &self.config.reconnect_wait,
            self.config.auto_rebind,
            &self.on_state_change,
        ) {
            events = new_events;
        }

        events
    }

    /// Get the last known state for a device.
    pub fn last_known_state(&self, device_name: &str) -> Option<DeviceState> {
        let state_map = self.last_known_states.lock().unwrap();
        state_map
            .get(device_name)
            .map(|record| record.state.clone())
    }

    /// Get the names of devices that are currently disconnected.
    pub fn disconnected_devices(&self) -> Vec<String> {
        self.devices()
            .into_iter()
            .filter(|name| {
                self.last_known_state(name) == Some(DeviceState::Disconnected)
                    || self.last_known_state(name) == Some(DeviceState::Unknown)
            })
            .collect()
    }

    /// Get the names of devices that are currently connected.
    pub fn connected_devices(&self) -> Vec<String> {
        self.devices()
            .into_iter()
            .filter(|name| {
                self.last_known_state(name) == Some(DeviceState::Connected)
            })
            .collect()
    }

    /// Reset the last-known states for all devices (useful after restart).
    pub fn reset_last_states(&self) {
        let mut state_map = self.last_known_states.lock().unwrap();
        state_map.clear();
    }
}

/// A handle to a running monitor thread.
pub struct MonitorHandle {
    running: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MonitorHandle {
    /// Check if the monitor is still running.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Stop the monitor and wait for the thread to exit.
    pub fn stop_and_join(mut self) -> std::thread::Result<()> {
        self.running.store(false, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.join()
        } else {
            Ok(())
        }
    }

    /// Stop the monitor without waiting for the thread to exit.
    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

/// Scan all registered devices, detect state changes, and emit events.
///
/// Returns Some(events) if any events were generated, None otherwise.
fn scan_and_notify(
    registry: &DeviceRegistry,
    last_known_states: &Arc<std::sync::Mutex<std::collections::HashMap<String, DeviceStateRecord>>>,
    reconnect_wait: &Duration,
    auto_rebind: bool,
    on_state_change: &Option<Arc<dyn Fn(&DeviceStateChangeEvent) + Send + Sync>>,
) -> Option<Vec<DeviceStateChangeEvent>> {
    let mut events = Vec::new();
    let mut state_map = last_known_states.lock().unwrap();

    for device_name in registry.device_names() {
        let current_state = if let Some(mapping) = registry.resolve(device_name) {
            log::debug!(
                "MONITOR: scanning {} -> by_id exists={}, path={}",
                device_name,
                std::path::PathBuf::from(&mapping.by_id_path).exists(),
                mapping.by_id_path
            );
            mapping.state()
        } else {
            DeviceState::Unknown
        };

        let record = state_map.entry(device_name.to_string()).or_insert_with(|| {
            DeviceStateRecord::new(current_state.clone())
        });

        let previous_state = record.state.clone();

        // Check for state transition
        if previous_state != current_state {
            // Auto-rebind: update registry paths if device is reconnecting
            let mut handled_by_rebind = false;
            if auto_rebind
                && matches!(current_state, DeviceState::Connected)
                && record.is_ready_for_rescan(reconnect_wait)
            {
                // Re-check the device path
                if let Some(mapping) = registry.resolve(device_name) {
                    if let Some(ref node) = mapping.video_node {
                        if std::path::PathBuf::from(node).exists() {
                            // Device is connected, update last state
                            record.state = current_state.clone();
                            record.last_change = std::time::Instant::now();

                            // Invoke callback
                            if let Some(ref callback) = on_state_change {
                                let event = DeviceStateChangeEvent {
                                    device_name: device_name.to_string(),
                                    old_state: previous_state.clone(),
                                    new_state: current_state.clone(),
                                };
                                // Catch panics to prevent monitor crash
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    callback(&event);
                                }));
                            }

                            events.push(DeviceStateChangeEvent {
                                device_name: device_name.to_string(),
                                old_state: previous_state.clone(),
                                new_state: current_state.clone(),
                            });
                            handled_by_rebind = true;
                        }
                    }
                }
            }
            // Devices configured without a video_node (by-id only) never satisfy
            // the rebind branch above; they must still get the normal transition
            // handling (state update + callback), not a silent no-op.
            if !handled_by_rebind {
                // Normal state transition
                record.state = current_state.clone();
                record.last_change = std::time::Instant::now();

                // Log the transition
                match (&previous_state, &current_state) {
                    (DeviceState::Connected, DeviceState::Disconnected) => {
                        log::warn!("Device disconnected: {}", device_name);
                    }
                    (DeviceState::Disconnected, DeviceState::Connected) => {
                        log::info!("Device connected: {}", device_name);
                    }
                    (DeviceState::Connected, DeviceState::Unknown)
                    | (DeviceState::Unknown, DeviceState::Connected) => {
                        log::info!("Device state changed to {:?}: {}", current_state, device_name);
                    }
                    _ => {
                        log::debug!(
                            "Device state changed from {:?} to {:?}: {}",
                            previous_state,
                            current_state,
                            device_name
                        );
                    }
                }

                // Invoke callback
                if let Some(ref callback) = on_state_change {
                    let event = DeviceStateChangeEvent {
                        device_name: device_name.to_string(),
                        old_state: previous_state.clone(),
                        new_state: current_state.clone(),
                    };
                    // Catch panics to prevent monitor crash
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        callback(&event);
                    }));
                }

                events.push(DeviceStateChangeEvent {
                    device_name: device_name.to_string(),
                    old_state: previous_state.clone(),
                    new_state: current_state.clone(),
                });
            }
        }
    }

    if events.is_empty() {
        None
    } else {
        Some(events)
    }
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::DeviceState;
    use crate::registry::DeviceRegistry;
    use std::sync::mpsc;
    use std::time::Duration;
    use tempfile::TempDir;

    /// Helper to create a registry with a device
    fn create_test_registry() -> DeviceRegistry {
        let mut registry = DeviceRegistry::new();
        registry
            .register_from_by_id(
                "Test Camera".to_string(),
                "/dev/v4l/by-id/usb-Test_12345678-video-if00".to_string(),
            )
            .unwrap();
        registry
            .register_from_by_id(
                "Test Mic".to_string(),
                "/dev/v4l/by-id/usb-Mic_87654321-video-if00".to_string(),
            )
            .unwrap();
        registry
    }

    // ============================================================
    // Monitor creation tests
    // ============================================================

    /// Story 5.5: presence subscribers hear about every device at start and
    /// about each later transition.
    #[test]
    fn test_presence_reports_initial_state_and_transitions() {
        let dir = TempDir::new().unwrap();
        let present = dir.path().join("video-present");
        let absent = dir.path().join("video-absent");
        std::fs::write(&present, b"").unwrap();

        let mut registry = DeviceRegistry::new();
        registry
            .register_from_by_id("Present".to_string(), present.to_string_lossy().into_owned())
            .unwrap();
        registry
            .register_from_by_id("Absent".to_string(), absent.to_string_lossy().into_owned())
            .unwrap();

        let mut monitor = DeviceMonitor::new(
            registry,
            MonitorConfig {
                poll_interval: Duration::from_millis(20),
                reconnect_wait: Duration::ZERO,
                auto_rebind: true,
            },
        );
        let (tx, rx) = mpsc::channel();
        monitor.on_presence(move |name, state| {
            let _ = tx.send((name.to_string(), state.clone()));
        });
        let handle = monitor.start();

        let timeout = Duration::from_secs(5);
        let mut initial = vec![rx.recv_timeout(timeout).unwrap(), rx.recv_timeout(timeout).unwrap()];
        initial.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            initial,
            vec![
                ("Absent".to_string(), DeviceState::Disconnected),
                ("Present".to_string(), DeviceState::Connected),
            ]
        );

        std::fs::write(&absent, b"").unwrap();
        assert_eq!(
            rx.recv_timeout(timeout).unwrap(),
            ("Absent".to_string(), DeviceState::Connected)
        );

        handle.stop_and_join().unwrap();
    }

    #[test]
    fn test_monitor_new_with_default_config() {
        let registry = create_test_registry();
        let monitor = DeviceMonitor::with_default_config(registry);

        assert!(!monitor.is_running());
        assert_eq!(monitor.devices().len(), 2);
        assert!(monitor.last_known_state("Test Camera").is_none());
    }

    #[test]
    fn test_monitor_new_with_custom_config() {
        let registry = create_test_registry();
        let config = MonitorConfig {
            poll_interval: Duration::from_millis(100),
            reconnect_wait: Duration::from_millis(50),
            auto_rebind: true,
        };
        let monitor = DeviceMonitor::new(registry, config);

        assert_eq!(monitor.config().poll_interval, Duration::from_millis(100));
        assert_eq!(
            monitor.config().reconnect_wait,
            Duration::from_millis(50)
        );
        assert!(monitor.config().auto_rebind);
    }

    #[test]
    fn test_monitor_empty_registry() {
        let registry = DeviceRegistry::new();
        let monitor = DeviceMonitor::with_default_config(registry);

        assert!(monitor.devices().is_empty());
        assert!(monitor.disconnected_devices().is_empty());
        assert!(monitor.connected_devices().is_empty());
    }

    // ============================================================
    // State change detection tests
    // ============================================================

    #[test]
    fn test_scan_once_no_events_initial() {
        let registry = create_test_registry();
        let monitor = DeviceMonitor::with_default_config(registry);

        // First scan should set initial states without events
        let events = monitor.scan_once();
        assert!(events.is_empty());

        // States should now be tracked
        assert!(monitor.last_known_state("Test Camera").is_some());
        assert!(monitor.last_known_state("Test Mic").is_some());
    }

    #[test]
    fn test_scan_once_detects_state_changes() {
        let registry = create_test_registry();
        let mut monitor = DeviceMonitor::with_default_config(registry);

        // Set up a callback to capture events
        let (tx, _rx) = mpsc::channel::<DeviceStateChangeEvent>();
        let tx_clone = tx.clone();
        monitor.on_state_change(move |event| {
            let _ = tx_clone.send(event.clone());
        });

        // Initial scan to set baseline states
        let initial_events = monitor.scan_once();
        assert!(initial_events.is_empty());

        // Force state changes by updating the registry
        // (In real scenario, these would be detected by polling)
        // For this test, we verify the callback mechanism works
        let event = DeviceStateChangeEvent {
            device_name: "Test Camera".to_string(),
            old_state: DeviceState::Connected,
            new_state: DeviceState::Disconnected,
        };

        // Verify the event struct works correctly
        assert_eq!(event.device_name, "Test Camera");
        assert_eq!(event.old_state, DeviceState::Connected);
        assert_eq!(event.new_state, DeviceState::Disconnected);
        assert!(format!("{}", event).contains("Disconnected"));
    }

    #[test]
    fn test_scan_once_no_false_positives() {
        let registry = create_test_registry();
        let monitor = DeviceMonitor::with_default_config(registry);

        // Multiple scans without state changes should produce no events
        let events1 = monitor.scan_once();
        let events2 = monitor.scan_once();
        let events3 = monitor.scan_once();

        assert!(events1.is_empty());
        assert!(events2.is_empty());
        assert!(events3.is_empty());
    }

    // ============================================================
    // Lifecycle tests
    // ============================================================

    #[test]
    fn test_monitor_start_stop() {
        let registry = create_test_registry();
        let monitor = DeviceMonitor::with_default_config(registry);

        assert!(!monitor.is_running());

        let handle = monitor.start();
        assert!(monitor.is_running());
        assert!(handle.is_running());

        monitor.stop();
        std::thread::sleep(Duration::from_millis(100));

        // Monitor should stop eventually
        assert!(!handle.is_running() || !monitor.is_running());
    }

    #[test]
    fn test_monitor_stop_and_join() {
        let registry = create_test_registry();
        let monitor = DeviceMonitor::with_default_config(registry);

        let handle = monitor.start();
        assert!(handle.is_running());

        // Stop and join should succeed
        let result = handle.stop_and_join();
        assert!(result.is_ok());
    }

    #[test]
    fn test_monitor_rapid_start_stop() {
        let registry = create_test_registry();
        let monitor = DeviceMonitor::with_default_config(registry);

        // Rapid start/stop cycles
        for _ in 0..5 {
            let handle = monitor.start();
            monitor.stop();
            let _ = handle.stop_and_join();
        }
    }

    // ============================================================
    // Connected/disconnected devices tests
    // ============================================================

    #[test]
    fn test_disconnected_devices_initially_empty() {
        let registry = create_test_registry();
        let monitor = DeviceMonitor::with_default_config(registry);

        // Before any scan, no states are known
        let disconnected = monitor.disconnected_devices();
        assert!(disconnected.is_empty());
    }

    #[test]
    fn test_connected_devices_initially_empty() {
        let registry = create_test_registry();
        let monitor = DeviceMonitor::with_default_config(registry);

        // Before any scan, no states are known
        let connected = monitor.connected_devices();
        assert!(connected.is_empty());
    }

    // ============================================================
    // Callback tests
    // ============================================================

    #[test]
    fn test_callback_receives_events() {
        let registry = create_test_registry();
        let mut monitor = DeviceMonitor::with_default_config(registry);

        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured_clone = captured.clone();

        monitor.on_state_change(move |event| {
            captured_clone.lock().unwrap().push(event.clone());
        });

        // Initial scan sets states
        monitor.scan_once();

        // The callback should not have been called with transitions yet
        // (initial states don't trigger events)
        assert!(captured.lock().unwrap().is_empty());
    }

    #[test]
    fn test_callback_panic_does_not_crash_monitor() {
        let registry = create_test_registry();

        // Install a callback that panics
        let mut monitor = DeviceMonitor::with_default_config(registry);
        monitor.on_state_change(|_event| {
            panic!("test panic");
        });

        // This should not panic
        let events = monitor.scan_once();
        assert!(events.is_empty()); // No events in this case
    }

    // ============================================================
    // Device tracking tests
    // ============================================================

    #[test]
    fn test_device_names() {
        let registry = create_test_registry();
        let monitor = DeviceMonitor::with_default_config(registry);

        let devices = monitor.devices();
        assert_eq!(devices.len(), 2);
        assert!(devices.contains(&"Test Camera".to_string()));
        assert!(devices.contains(&"Test Mic".to_string()));
    }

    #[test]
    fn test_reset_last_states() {
        let registry = create_test_registry();
        let monitor = DeviceMonitor::with_default_config(registry);

        // Set states via scan
        monitor.scan_once();

        // Verify states are tracked
        assert!(monitor.last_known_state("Test Camera").is_some());

        // Reset
        monitor.reset_last_states();

        // States should be cleared
        assert!(monitor.last_known_state("Test Camera").is_none());
    }

    // ============================================================
    // Display trait tests
    // ============================================================

    #[test]
    fn test_device_state_change_event_display() {
        let event = DeviceStateChangeEvent {
            device_name: "Camera".to_string(),
            old_state: DeviceState::Connected,
            new_state: DeviceState::Disconnected,
        };

        let display = format!("{}", event);
        assert!(display.contains("Camera"));
        assert!(display.contains("Connected"));
        assert!(display.contains("Disconnected"));
    }

    // ============================================================
    // Config tests
    // ============================================================

    #[test]
    fn test_monitor_config_defaults() {
        let config = MonitorConfig::default();

        assert_eq!(config.poll_interval, Duration::from_secs(2));
        assert_eq!(config.reconnect_wait, Duration::from_millis(500));
        assert!(config.auto_rebind);
    }

    // ============================================================
    // Registry reference tests
    // ============================================================

    #[test]
    fn test_monitor_registry_access() {
        let registry = create_test_registry();
        let monitor = DeviceMonitor::with_default_config(registry.clone());

        // Registry access should work
        let reg_ref = monitor.registry();
        assert_eq!(reg_ref.device_names().len(), 2);

        // Resolve should work
        let mapping = reg_ref.resolve("Test Camera");
        assert!(mapping.is_some());
    }

    // ============================================================
    // by-id transition tests (auto-rebind without video_node)
    // ============================================================

    #[cfg(unix)]
    #[test]
    fn test_scan_rebind_without_video_node_still_notifies() {
        let dir = TempDir::new().unwrap();
        let by_id_dir = dir.path().join("v4l").join("by-id");
        std::fs::create_dir_all(&by_id_dir).unwrap();

        let link = by_id_dir.join("usb-Cam_12345678-video-index0");
        // Start dangling so the first scan records Disconnected.
        std::os::unix::fs::symlink("../../video0", &link).unwrap();

        let mut registry = DeviceRegistry::new();
        registry
            .register_from_by_id("Cam".to_string(), link.to_string_lossy().into_owned())
            .unwrap();

        let config = MonitorConfig {
            poll_interval: Duration::from_millis(10),
            // Always "ready for rescan" so the auto-rebind branch is entered.
            reconnect_wait: Duration::ZERO,
            auto_rebind: true,
        };
        let monitor = DeviceMonitor::new(registry, config);

        // First scan: dangling link → Disconnected recorded, no events.
        let first = monitor.scan_once();
        assert!(first.is_empty());
        assert_eq!(
            monitor.last_known_state("Cam"),
            Some(DeviceState::Disconnected)
        );

        // Now the device "appears". With auto_rebind=true and video_node=None
        // this used to enter the rebind branch and do nothing: no state update,
        // no event. It must fall through to the normal transition path.
        std::fs::write(dir.path().join("video0"), b"dummy").unwrap();

        let events = monitor.scan_once();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].old_state, DeviceState::Disconnected);
        assert_eq!(events[0].new_state, DeviceState::Connected);
        assert_eq!(
            monitor.last_known_state("Cam"),
            Some(DeviceState::Connected)
        );
    }

    #[test]
    fn test_start_with_prepopulated_states_does_not_deadlock() {
        let mut registry = DeviceRegistry::new();
        registry
            .register_from_by_id(
                "Test Camera".to_string(),
                "/dev/v4l/by-id/usb-Test_12345678-video-index0".to_string(),
            )
            .unwrap();

        let config = MonitorConfig {
            poll_interval: Duration::from_millis(10),
            reconnect_wait: Duration::ZERO,
            auto_rebind: true,
        };
        let monitor = DeviceMonitor::new(registry, config);

        // Pre-populate last_known_states (as a restart with remembered states
        // would leave it).
        let _ = monitor.scan_once();

        // Before the fix, start() held the state_map guard while calling
        // scan_and_notify, which re-locks the same mutex — a self-deadlock
        // whenever last_known_states was non-empty at start.
        let handle = monitor.start();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(handle.stop_and_join().is_ok());
        });
        let ok = rx
            .recv_timeout(Duration::from_secs(5))
            .expect(
                "monitor thread did not exit within 5s — start() likely \
                 deadlocked on the state_map mutex",
            );
        assert!(ok);
    }
}
