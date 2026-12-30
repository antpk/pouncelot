/// # Windowing Crate — winit + wgpu Windowing Layer for Pouncelot
///
/// Provides a decorationless window system backed by winit with wgpu GPU rendering.

// The picture tests name this crate the same way inside and outside of it.
#[cfg(test)]
extern crate self as windowing;
#[cfg(test)]
#[path = "../tests/support/draw.rs"]
mod draw_support;
#[path = "settings/config.rs"]
pub mod config;
#[path = "window/window.rs"]
pub mod window;
#[path = "window/clipboard.rs"]
pub mod clipboard;
#[path = "input/input.rs"]
pub mod input;
#[path = "input/input_sink.rs"]
pub mod input_sink;
#[path = "input/gamestream_sink.rs"]
pub mod gamestream_sink;
#[path = "input/remote_sink.rs"]
pub mod remote_sink;
#[path = "input/kvm_gesture.rs"]
pub mod kvm_gesture;
#[path = "input/kvm_manager.rs"]
pub mod kvm_manager;
#[path = "render/trigger_latency.rs"]
pub mod trigger_latency;
#[path = "window/state_saver.rs"]
pub mod state_saver;
#[path = "render/renderer.rs"]
pub mod renderer;
#[path = "render/in_flight.rs"]
pub mod in_flight;
#[path = "window/window_surface.rs"]
pub mod window_surface;
#[cfg(target_os = "macos")]
#[path = "platform/mac_gl.rs"]
mod mac_gl;
#[cfg(target_os = "macos")]
#[path = "platform/mac_quit.rs"]
mod mac_quit;
#[path = "menus/cats.rs"]
mod cats;
#[path = "menus/overlay.rs"]
pub mod overlay;
#[path = "menus/network_status.rs"]
pub mod network_status;
#[path = "render/egui_look.rs"]
pub mod egui_look;
#[path = "render/cursor_dot.rs"]
pub mod cursor_dot;
#[path = "platform/shortcut_inhibit.rs"]
mod shortcut_inhibit;
#[path = "platform/hook_logic.rs"]
mod hook_logic;
#[cfg(windows)]
#[path = "platform/win_key_hook.rs"]
mod win_key_hook;
#[path = "render/frame_rate.rs"]
mod frame_rate;
#[path = "render/video_rect.rs"]
mod video_rect;
#[path = "menus/app_menu.rs"]
pub mod app_menu;
#[path = "menus/feed_menu.rs"]
pub mod feed_menu;
#[path = "settings/settings_panel.rs"]
pub mod settings_panel;
#[path = "settings/source_editor.rs"]
pub mod source_editor;
#[path = "settings/card_modes.rs"]
pub mod card_modes;
#[path = "settings/remote_editor.rs"]
pub mod remote_editor;
#[path = "settings/sources_list.rs"]
pub mod sources_list;
#[path = "settings/vnc_editor.rs"]
pub mod vnc_editor;
#[path = "settings/password_editor.rs"]
pub mod password_editor;
#[path = "settings/ca_check.rs"]
pub mod ca_check;
#[path = "settings/spice_editor.rs"]
pub mod spice_editor;
#[path = "settings/rdp_editor.rs"]
pub mod rdp_editor;
#[path = "settings/certificate_check.rs"]
pub mod certificate_check;
#[path = "settings/incus_list.rs"]
pub mod incus_list;
#[path = "settings/incus_picker.rs"]
pub mod incus_picker;
#[path = "input/vnc_keysym.rs"]
pub mod vnc_keysym;
#[path = "input/pc_scancode.rs"]
pub mod pc_scancode;
#[path = "settings/config_save.rs"]
pub mod config_save;
#[path = "settings/config_watch.rs"]
pub mod config_watch;
#[path = "window/new_window.rs"]
pub mod new_window;
#[path = "settings/settings_sections.rs"]
pub mod settings_sections;
#[path = "window/welcome.rs"]
pub mod welcome;
#[path = "settings/live_apply.rs"]
pub mod live_apply;

pub use kvm_manager::{KvmManager, RemovedTarget, TargetKvmState};

/// Global event loop proxy for signal handlers.
/// Set by WindowManager::run() when the winit event loop starts.
/// Used by CLI to gracefully shut down when `kill` sends SIGTERM/SIGINT.
pub static SIGNAL_PROXY: std::sync::LazyLock<std::sync::Arc<std::sync::Mutex<Option<winit::event_loop::EventLoopProxy<WindowCommand>>>>> =
    std::sync::LazyLock::new(|| std::sync::Arc::new(std::sync::Mutex::new(None)));

// Re-export all config types from the canonical crate.
pub use pouncelot_config::InputConfig;
pub use config::{Edge, MonitorInfo, WindowConfig};
pub use window::{WindowManager, IncomingFrame, WindowCommand};
pub use input::{InputManager, InputEvent, CycleDirection};
pub use trigger_latency::{
    LatencyThresholds, LatencyStatus, TriggerLatencyTracker, TriggerLatencyReport,
    TriggerLatencySample, measure_trigger_latency,
};
pub use window::DeviceStatus;
pub use state_saver::{initial_feed_index, state_path_for, StateSaver};
pub use overlay::{BarHits, Overlay, ErrorState, FeedbackColor, FeedbackEvent, OsdInfo};
pub use network_status::{ActionProblem, NetworkFeedStatus, StatusTone, VmAction};
pub use app_menu::{AppMenuItem, AppMenuState};
pub use feed_menu::{FeedInfo, FeedKind, FeedStatusEvent};
pub use kvm_gesture::{KvmState, CtrlGestureDetector, HoldGesture};

// Device event telemetry
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceEvent {
    pub device_name: String,
    pub old_status: DeviceStatus,
    pub new_status: DeviceStatus,
    pub is_error: bool,
    pub is_recovery: bool,
}

impl DeviceEvent {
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
    pub fn to_log_message(&self) -> String {
        if self.is_recovery {
            format!("DEVICE_RECOVERY: {} recovered from Lost to Active", self.device_name)
        } else if self.is_error {
            format!("DEVICE_ERROR: {} lost — transitioning to Lost", self.device_name)
        } else {
            format!("DEVICE_STATE: {} {:?} → {:?}", self.device_name, self.old_status, self.new_status)
        }
    }
}

#[derive(Debug, Clone)]
pub struct DeviceStateRequest {
    pub device_name: String,
    pub new_status: DeviceStatus,
}

pub fn wire_device_monitor() -> (
    impl Fn(&device_manager::DeviceStateChangeEvent) + Send + Sync,
    std::sync::mpsc::Receiver<DeviceStateRequest>,
) {
    let (tx, rx) = std::sync::mpsc::sync_channel(16);
    let callback = move |event: &device_manager::DeviceStateChangeEvent| {
        use device_manager::DeviceState;
        let new_status = match event.new_state {
            DeviceState::Connected => DeviceStatus::Active,
            DeviceState::Disconnected => DeviceStatus::Lost,
            DeviceState::Unknown => DeviceStatus::Recovering,
        };
        let _ = tx.send(DeviceStateRequest {
            device_name: event.device_name.clone(),
            new_status,
        });
    };
    (callback, rx)
}
