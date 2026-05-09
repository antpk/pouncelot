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

pub mod config;
pub mod monitor;
pub mod window;
pub mod input;
pub mod visual_feedback;
pub mod trigger_latency;

pub use config::{MonitorInfo, WindowConfig, InputConfig, Edge};
pub use monitor::DisplayManager;
pub use window::WindowManager;
pub use input::{InputManager, InputEvent, FeedRouter, CycleDirection};
pub use visual_feedback::{VisualFeedback, FeedbackColor, FeedbackEvent};
pub use trigger_latency::{
    LatencyThresholds, LatencyStatus, TriggerLatencyTracker, TriggerLatencyReport,
    TriggerLatencySample, measure_trigger_latency,
};
