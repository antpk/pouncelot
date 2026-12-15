/// Integration tests for monitor.rs (`MonitorInfo`).
///
/// `MonitorInfo` replaced the GTK4-based `DisplayManager` in the winit pivot.
/// Enumeration currently returns an empty list (monitor selection is handled
/// via position config), so these tests check that the API is callable and
/// that the values it does compute are consistent.
///
/// Run with:
///   DISPLAY=:99 cargo test -p windowing --test integration_monitor
use windowing::monitor::MonitorInfo;

fn sample(width: u32, height: u32, scale_factor: f64) -> MonitorInfo {
    MonitorInfo {
        name: Some("TEST-1".to_string()),
        width,
        height,
        physical_width: width,
        physical_height: height,
        scale_factor,
        position: (0, 0),
    }
}

#[test]
fn enumerate_does_not_panic_and_reports_valid_monitors() {
    for info in MonitorInfo::enumerate() {
        assert!(info.width > 0, "Monitor width should be positive");
        assert!(info.height > 0, "Monitor height should be positive");
        assert!(
            info.scale_factor > 0.0,
            "Scale factor should be positive, got {}",
            info.scale_factor
        );
    }
}

#[test]
fn primary_monitor_returns_option() {
    // May return None if no primary monitor is known, but should not panic.
    let _ = MonitorInfo::primary();
}

#[test]
fn logical_size_divides_by_scale_factor() {
    assert_eq!(sample(3840, 2160, 2.0).logical_size(), (1920, 1080));
    assert_eq!(sample(2560, 1440, 1.0).logical_size(), (2560, 1440));
    assert_eq!(sample(2880, 1800, 1.5).logical_size(), (1920, 1200));
}

#[test]
fn backend_name_is_known_value() {
    let name = MonitorInfo::backend_name();
    assert!(
        ["wayland", "x11", "headless", "native"].contains(&name),
        "unexpected backend name: {name}"
    );
}

#[test]
fn is_wayland_and_is_x11_are_exclusive() {
    assert!(!(MonitorInfo::is_wayland() && MonitorInfo::is_x11()));
    assert_eq!(MonitorInfo::is_wayland(), MonitorInfo::backend_name() == "wayland");
    assert_eq!(MonitorInfo::is_x11(), MonitorInfo::backend_name() == "x11");
}
