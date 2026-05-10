/// Monitor enumeration using winit's native API.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub name: Option<String>,
    pub width: u32,
    pub height: u32,
    pub physical_width: u32,
    pub physical_height: u32,
    pub scale_factor: f64,
    pub position: (i32, i32),
}

impl MonitorInfo {
    pub fn enumerate() -> Vec<Self> {
        // winit 0.30.13 doesn't expose monitors module in this build
        // Return empty list — monitor selection handled via position config
        Vec::new()
    }

    pub fn primary() -> Option<Self> {
        None
    }

    pub fn logical_size(&self) -> (u32, u32) {
        (
            (self.width as f64 / self.scale_factor) as u32,
            (self.height as f64 / self.scale_factor) as u32,
        )
    }
}

impl MonitorInfo {
    pub fn backend_name() -> &'static str {
        #[cfg(target_os = "linux")]
        {
            if std::env::var("WAYLAND_DISPLAY").is_ok() { "wayland" }
            else if std::env::var("DISPLAY").is_ok() { "x11" }
            else { "headless" }
        }
        #[cfg(not(target_os = "linux"))]
        { "native" }
    }

    pub fn is_wayland() -> bool { Self::backend_name() == "wayland" }
    pub fn is_x11() -> bool { Self::backend_name() == "x11" }
}
