/// Integration tests for monitor.rs (DisplayManager).
/// These tests need GTK initialized on the main thread before any test runs.

// Initialize GTK once in main() before cargo spawns test threads.
fn gtk_init_main() {
    // Use an env var to avoid calling gtk4::init() twice if both lib and integration tests run.
    std::env::set_var("GTK_INIT_DONE", "1");
    let _ = gtk4::init();
}

// Run GTK init before any tests.
gtk_init_main();

use windowing::monitor::DisplayManager;
use windowing::config::MonitorInfo;

#[test]
fn monitors_returns_at_least_one_monitor() {
    let monitors = DisplayManager::monitors();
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
