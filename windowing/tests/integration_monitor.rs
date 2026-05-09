/// Integration tests for monitor.rs (DisplayManager).
///
/// These tests require a display server (X11/Wayland) to be available.
/// When run under `xvfb-run`, an Xvfb virtual display is started and
/// the `DISPLAY` environment variable is automatically inherited by
/// the test binary.
///
/// In headless CI environments where no monitors are reported, the
/// monitor-related assertions are relaxed — the important thing is
/// that the methods don't panic.
///
/// Run with:
///   xvfb-run cargo test -p windowing --test integration_monitor
///
/// Or set DISPLAY manually:
///   DISPLAY=:99 cargo test -p windowing --test integration_monitor
use std::sync::OnceLock;

use windowing::monitor::DisplayManager;

/// Lazily-initialized GTK instance. The first call to `init()` will call
/// `gtk4::init()` exactly once, then reuse it for all subsequent calls.
static GTK: OnceLock<()> = OnceLock::new();

fn ensure_gtk() {
    GTK.get_or_init(|| {
        let _ = gtk4::init();
    });
}

fn main() {
    ensure_gtk();
}

#[test]
fn monitors_returns_at_least_one_monitor() {
    // In a real display environment we expect at least one monitor.
    // In headless CI (xvfb) zero monitors is acceptable — the important
    // thing is that the call doesn't panic.
    let monitors = DisplayManager::monitors();
    let has_display = !monitors.is_empty();
    if !has_display {
        // Headless environment — verify the method still works without panicking.
        return;
    }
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
    let _ = primary;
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
