/// # Windowing Crate — GTK4 Windowing Layer for Project X
///
/// Provides a decorationless, positionable window system backed by GTK4
/// with support for both Wayland and X11 display backends.
///
/// ## Architecture
///
/// The windowing crate is the **presentation layer** for Project X — it
/// creates and manages the decorationless window that displays video frames
/// captured from V4L2/FFmpeg in `core_pipeline`.
///
/// ## Quick Start
///
/// ```no_run
/// use windowing::{WindowManager, WindowConfig, DisplayManager};
///
/// // Enumerate monitors
/// let monitors = DisplayManager::monitors();
///
/// // Create window configuration
/// let config = WindowConfig::default();
///
/// // Create and show the window
/// let wm = WindowManager::new(config);
/// wm.show();
///
/// // The window is decorationless, 1920x1080, at position (0, 0)
/// ```
///
/// ## Module Organization
///
/// - `config` — `WindowConfig` and `MonitorInfo` types
/// - `monitor` — `DisplayManager` for monitor enumeration and backend detection
/// - `window` — `WindowManager` for window creation and lifecycle
/// - `input` — `InputManager` for direct-access navigation (Story 4.2)
/// - `visual_feedback` — Pulse indicators and telemetry strip (Story 4.2 Task 5)
/// - `feed_id_flash` — Transient egui-based Feed ID overlay (Story 4.3)

pub mod config;
pub mod monitor;
pub mod window;
pub mod input;
pub mod visual_feedback;
pub mod trigger_latency;
pub mod feed_id_flash;
pub mod state_saver;

pub use config::{MonitorInfo, WindowConfig, InputConfig, Edge};
pub use monitor::DisplayManager;
pub use window::WindowManager;
pub use input::{InputManager, InputEvent, FeedRouter, CycleDirection};
pub use visual_feedback::{VisualFeedback, FeedbackColor, FeedbackEvent};
pub use trigger_latency::{
    LatencyThresholds, LatencyStatus, TriggerLatencyTracker, TriggerLatencyReport,
    TriggerLatencySample, measure_trigger_latency,
};
pub use feed_id_flash::{ErrorState, FeedIdFlash, FeedIdFlashConfig};
pub use window::DeviceStatus;
pub use state_saver::StateSaver;

// ================================================================
// Device Event Telemetry (Story 4.4)
// ================================================================

/// A device state change event for telemetry logging.
///
/// Captures device state transitions for logging and future
/// telemetry integration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceEvent {
    /// The device name that changed.
    pub device_name: String,
    /// The old device status.
    pub old_status: DeviceStatus,
    /// The new device status.
    pub new_status: DeviceStatus,
    /// Whether this was an error transition (Lost).
    pub is_error: bool,
    /// Whether this was a recovery transition (Active after Lost).
    pub is_recovery: bool,
}

impl DeviceEvent {
    /// Create a new device event.
    pub fn new(device_name: &str, old_status: DeviceStatus, new_status: DeviceStatus) -> Self {
        let is_error = new_status == DeviceStatus::Lost;
        let is_recovery = new_status == DeviceStatus::Active && old_status == DeviceStatus::Lost;

        Self {
            device_name: device_name.to_string(),
            old_status,
            new_status,
            is_error,
            is_recovery,
        }
    }

    /// Convert to a log-friendly string.
    pub fn to_log_message(&self) -> String {
        if self.is_recovery {
            format!(
                "DEVICE_RECOVERY: {} recovered from Lost to Active",
                self.device_name
            )
        } else if self.is_error {
            format!(
                "DEVICE_ERROR: {} lost — transitioning to Lost",
                self.device_name
            )
        } else {
            format!(
                "DEVICE_STATE: {} {:?} → {:?}",
                self.device_name, self.old_status, self.new_status
            )
        }
    }
}

// ================================================================
// Device Monitor Wiring Helper (Story 4.4)
// ================================================================

/// A device state change request sent via channel from the monitor thread
/// to the GTK thread.
#[derive(Debug, Clone)]
pub struct DeviceStateRequest {
    /// Device name that changed.
    pub device_name: String,
    /// The new device status to apply.
    pub new_status: DeviceStatus,
}

/// Create a device monitor callback and request channel for a `WindowManager`.
///
/// This helper function translates `DeviceStateChangeEvent` from
/// `device_manager::DeviceMonitor` into `DeviceStateRequest` messages
/// sent over an `mpsc` channel. The application layer reads from the
/// channel on the GTK thread and calls `WindowManager::set_device_status()`.
///
/// This approach is necessary because:
/// - `DeviceMonitor` callbacks run on a background thread
/// - `WindowManager` must be manipulated on the GTK thread
/// - `WindowManager` is not `Sync` (contains GTK widgets)
///
/// # Returns
///
/// A tuple of:
/// - A closure that takes `&DeviceStateChangeEvent` and sends a `DeviceStateRequest` to the channel
/// - An `mpsc::Receiver<DeviceStateRequest>` for the application to read from on the GTK thread
///
/// # Example
///
/// ```ignore
/// use device_manager::DeviceMonitor;
/// use windowing::{WindowManager, wire_device_monitor};
/// use glib::idle_add;
///
/// let mut wm = WindowManager::new(config);
/// let mut monitor = DeviceMonitor::with_default_config(registry);
///
/// // Create the callback and channel
/// let (callback, receiver) = wire_device_monitor();
/// monitor.on_state_change(callback);
///
/// // In the GTK event loop, process requests:
/// glib::idle_add(|| {
///     while let Ok(request) = receiver.try_recv() {
///         log::info!("Device state request: {} -> {:?}", request.device_name, request.new_status);
///         wm.set_device_status(request.new_status);
///     }
///     glib::ControlFlow::Continue
/// });
///
/// // Start the monitor
/// monitor.start();
/// ```
pub fn wire_device_monitor() -> (
    impl Fn(&device_manager::DeviceStateChangeEvent) + Send + Sync,
    std::sync::mpsc::Receiver<DeviceStateRequest>,
) {
    // Use bounded channel with capacity 16 to prevent blocking
    // the device monitor thread when GTK thread is busy.
    let (tx, rx) = std::sync::mpsc::sync_channel(16);

    let callback = move |event: &device_manager::DeviceStateChangeEvent| {
        use device_manager::DeviceState;

        let new_status = match event.new_state {
            DeviceState::Connected => {
                log::debug!("Device connected: {} — transitioning to Active", event.device_name);
                DeviceStatus::Active
            }
            DeviceState::Disconnected => {
                log::debug!("Device disconnected: {} — transitioning to Lost", event.device_name);
                DeviceStatus::Lost
            }
            DeviceState::Unknown => {
                log::debug!("Device state unknown: {} — transitioning to Recovering", event.device_name);
                DeviceStatus::Recovering
            }
        };

        // Send request via channel — non-blocking, drops if channel is full
        let _ = tx.send(DeviceStateRequest {
            device_name: event.device_name.clone(),
            new_status,
        });
    };

    (callback, rx)
}
