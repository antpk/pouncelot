/// Monitor enumeration and display management.
///
/// Uses GTK4 `gdk::Display` to enumerate available monitors and
/// collect their properties (name, resolution, position, scale factor).

use std::sync::LazyLock;

use gtk4::gdk::{Display, Monitor};
use gtk4::gio::ListModelExt;
use log::{debug, warn};

use crate::config::MonitorInfo;

/// Monitors GTK4 initialization. Lazily calls gtk4::init() once.
static GTK_INIT: LazyLock<()> = LazyLock::new(|| {
    gtk4::init();
});

/// Manages display/monitor enumeration for the windowing layer.
pub struct DisplayManager;

impl DisplayManager {
    /// Enumerate all available monitors across all displays.
    ///
    /// Returns a list of `MonitorInfo` structs populated from GTK4's
    /// display information. The monitors are returned in index order
    /// per display (not globally unique indices).
    ///
    /// # Panics
    ///
    /// Panics if GTK is not yet initialized. This should not happen
    /// in normal usage since `GTK_INIT` ensures `gtk::init()` is called
    /// the first time this function is invoked.
    pub fn monitors() -> Vec<MonitorInfo> {
        LazyLock::force(&GTK_INIT);

        let display = Display::default().expect("No default display available");

        // GTK4 0.10 uses gdk4::Output::monitors() on the Display to get aListModel
        // We enumerate via the GDK output interface
        let monitors_list = display.monitors();
        let monitor_count = monitors_list.n_items();

        debug!("Enumerating {} monitor(s) on default display", monitor_count);

        let mut result = Vec::new();

        for i in 0..monitor_count {
            if let Some(monitor) = monitors_list.item(i).and_then(|o| o.downcast::<Monitor>().ok()) {
                let info = MonitorInfo {
                    name: monitor.name().unwrap_or_default(),
                    width_px: monitor.geometry().width() as u32,
                    height_px: monitor.geometry().height() as u32,
                    x: monitor.geometry().x(),
                    y: monitor.geometry().y(),
                    scale_factor: monitor.scale_factor(),
                    is_primary: monitor.is_primary(),
                };
                debug!(
                    "  Monitor {}: '{}' {}x{}@{:.1} pos=({},{}) primary={}",
                    i,
                    info.name,
                    info.width_px,
                    info.height_px,
                    info.scale_factor,
                    info.x,
                    info.y,
                    info.is_primary
                );
                result.push(info);
            } else {
                warn!("  Monitor {} info unavailable", i);
            }
        }

        result
    }

    /// Get the primary monitor info, if any.
    ///
    /// Returns `None` if no primary monitor is found.
    pub fn primary_monitor() -> Option<MonitorInfo> {
        let monitors = Self::monitors();
        monitors.into_iter().find(|m| m.is_primary)
    }

    /// Get the monitor at a specific index.
    ///
    /// Returns `None` if the index is out of range.
    pub fn monitor_at_index(index: u32) -> Option<MonitorInfo> {
        let monitors = Self::monitors();
        monitors.get(index as usize).cloned()
    }

    /// Detect whether the current display backend is Wayland.
    pub fn is_wayland() -> bool {
        LazyLock::force(&GTK_INIT);
        let display = Display::default().expect("No default display available");
        // GTK4 0.10: use backend() instead of is_wayland()
        display.backend().map_or(false, |b| matches!(b, gtk4::gdk::Backend::Wayland))
    }

    /// Detect whether the current display backend is X11.
    pub fn is_x11() -> bool {
        !Self::is_wayland()
    }

    /// Get the name of the active display backend.
    pub fn backend_name() -> &'static str {
        if Self::is_wayland() {
            "wayland"
        } else {
            "x11"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gtk_initialization_is_idempotent() {
        // GTK_INIT uses LazyLock — calling force multiple times is safe.
        LazyLock::force(&GTK_INIT);
        LazyLock::force(&GTK_INIT);

        // If we get here without panic, GTK_INIT is idempotent.
    }

    #[test]
    fn monitors_returns_at_least_one_monitor() {
        let monitors = DisplayManager::monitors();
        // In the containerized environment or on a real system,
        // there should always be at least one monitor.
        assert!(
            !monitors.is_empty(),
            "Expected at least one monitor, got {}",
            monitors.len()
        );
    }

    #[test]
    fn monitor_info_has_valid_properties() {
        let monitors = DisplayManager::monitors();
        for info in &monitors {
            assert!(!info.name.is_empty(), "Monitor name should not be empty");
            assert!(info.width_px > 0, "Monitor width should be positive");
            assert!(info.height_px > 0, "Monitor height should be positive");
            assert!(
                info.scale_factor > 0.0,
                "Scale factor should be positive, got {}",
                info.scale_factor
            );
        }
    }

    #[test]
    fn primary_monitor_returns_option() {
        let primary = DisplayManager::primary_monitor();
        // May return None if no primary monitor is set, but should not panic.
    }

    #[test]
    fn monitor_at_index_returns_none_out_of_range() {
        let monitors = DisplayManager::monitors();
        let out_of_range = monitors.len() + 100;
        let result = DisplayManager::monitor_at_index(out_of_range as u32);
        assert!(result.is_none());
    }

    #[test]
    fn backend_name_is_nonempty() {
        let name = DisplayManager::backend_name();
        assert!(!name.is_empty());
        assert!(name == "wayland" || name == "x11");
    }

    #[test]
    fn is_wayland_returns_bool() {
        // Should not panic.
        let _ = DisplayManager::is_wayland();
    }

    #[test]
    fn is_x11_returns_bool() {
        // Should not panic.
        let _ = DisplayManager::is_x11();
    }
}
