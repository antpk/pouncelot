/// Monitor enumeration and display management.
///
/// Uses GTK4 `gdk::Display` to enumerate available monitors and
/// collect their properties (name, resolution, position, scale factor).

use std::sync::Once;

use gtk4::gio::prelude::ListModelExt;
use gtk4::gio::ListModel;
use gdk4::prelude::MonitorExt;
use gtk4::gdk::Display;
use gtk4::prelude::{DisplayExt, DisplayExtManual};
use glib::object::Cast;
use glib::prelude::ObjectExt;
use log::{debug, warn};

use crate::config::MonitorInfo;

/// GTK4 initialization guard using Once for thread-safe single execution.
/// Ensures gtk4::init() is called exactly once, even when tests run in parallel.
/// Using LazyLock is unsafe here because GTK's type registration isn't thread-safe.
static GTK_INIT: Once = Once::new();

/// Ensure GTK4 is initialized. Safe to call from multiple threads.
pub fn ensure_gtk_initialized() {
    GTK_INIT.call_once(|| {
        let _ = gtk4::init();
    });
}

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
/// in normal usage since `ensure_gtk_initialized()` ensures gtk4::init() is called
/// the first time this function is invoked.
pub fn monitors() -> Vec<MonitorInfo> {
        ensure_gtk_initialized();
        let display = Display::default().expect("No default display available");

        // Enumerate all available monitors across all displays.
        let monitors_list: ListModel = display.monitors();
        let monitor_count = monitors_list.n_items();

        debug!("Enumerating {} monitor(s) on default display", monitor_count);

        let mut result = Vec::new();

        for i in 0..monitor_count {
            if let Some(obj) = monitors_list.item(i).map(|o| o.upcast::<glib::Object>()) {
                // GTK4 0.11: Monitor no longer inherits from Display, so we can't
                // downcast through the old IsA<Display> pattern. Instead, check type name
                // and use direct downcast_ref on glib::Object.
                if obj.type_().name() == "GdkMonitor" {
                    let monitor = obj.downcast_ref::<gdk4::Monitor>()
                        .expect("type check passed but downcast failed");
                    let info = MonitorInfo {
                        name: monitor.description().unwrap_or_default().to_string(),
                        width_px: monitor.geometry().width() as u32,
                        height_px: monitor.geometry().height() as u32,
                        x: monitor.geometry().x(),
                        y: monitor.geometry().y(),
                        scale_factor: monitor.scale_factor() as f64,
                        is_primary: false, // GDK4 0.11 Monitor doesn't have is_primary()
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
                    warn!("  Monitor {} not a GdkMonitor (type={})", i, obj.type_().name());
                }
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
        ensure_gtk_initialized();
        let display = Display::default().expect("No default display available");
        // GTK4 0.10: backend() returns Backend directly (not Option)
        matches!(display.backend(), gtk4::gdk::Backend::Wayland)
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
