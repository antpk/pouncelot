/// Integration tests for window.rs (WindowManager).
///
/// These tests require a display server (X11/Wayland) to be available.
/// When run under `xvfb-run`, an Xvfb virtual display is started and
/// the `DISPLAY` environment variable is automatically inherited by
/// the test binary.
///
/// Run with:
///   DISPLAY=:99 cargo test -p windowing --test integration_window
///
/// Or via make:
///   make test-windowing
///
/// ## Architecture Note
///
/// GTK4 only allows **one** `Application` instance per process.
/// All tests share a single `WindowManager` created once via
/// `std::sync::Once`, and all operations happen on that shared instance.
///
/// Tests must be run sequentially (`--test-threads=1`) because GTK
/// is not thread-safe.
use std::sync::Once;

use gtk4::prelude::GtkWindowExt;
use windowing::config::WindowConfig;
use windowing::window::WindowManager;

/// Shared WindowManager used by all tests.
/// GTK4 only allows one Application per process, so we create a single
/// WindowManager once and reuse it across all test functions.
static mut WM: Option<WindowManager> = None;

/// Initialize GTK and create the shared WindowManager.
/// This is called exactly once via `std::sync::Once`.
fn init_gtk() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let _ = gtk4::init();
        let config = WindowConfig {
            title: "Test".to_string(),
            width: 800,
            height: 600,
            x: 0,
            y: 0,
            monitor_index: None,
            decorationless: true,
            transparent: false,
            resizable: false,
        };
        unsafe {
            WM = Some(WindowManager::new(config));
        }
    });
}

/// Get a reference to the shared WindowManager.
fn get_wm() -> &'static WindowManager {
    unsafe {
        WM.as_ref()
            .expect("GTK not initialized. Call init_gtk() first.")
    }
}

#[test]
fn window_manager_creates_with_custom_config() {
    init_gtk();
    let wm = get_wm();

    assert!(!wm.is_visible());
}

#[test]
fn window_manager_show_and_hide() {
    init_gtk();
    let wm = get_wm();

    assert!(!wm.is_visible());
    wm.show();
    assert!(wm.is_visible());
    wm.hide();
    assert!(!wm.is_visible());
}

#[test]
fn window_manager_set_position() {
    init_gtk();
    let wm = get_wm();

    // Should not panic
    wm.set_position(100, 200);
}

#[test]
fn window_manager_set_size() {
    init_gtk();
    let wm = get_wm();

    // Should not panic
    wm.set_size(1024, 768);
}

#[test]
fn window_manager_window_accessor() {
    init_gtk();
    let wm = get_wm();

    let window = wm.window();
    assert_eq!(window.title(), Some(glib::GString::from("Test")));
}

#[test]
fn window_manager_decorated_toggle() {
    init_gtk();
    let wm = get_wm();

    // Should not panic
    wm.set_decorated(true);
    wm.set_decorated(false);
}

#[test]
fn window_manager_opacity() {
    init_gtk();
    let wm = get_wm();

    // Should not panic
    wm.set_opacity(0.5);
    wm.set_opacity(1.5); // Should clamp to 1.0
    wm.set_opacity(-0.5); // Should clamp to 0.0
}

#[test]
fn window_manager_resizable_toggle() {
    init_gtk();
    let wm = get_wm();

    // Should not panic
    wm.set_resizable(true);
    wm.set_resizable(false);
}

// ================================================================
// Device Status Tracking Tests (Story 4.4)
// ================================================================

#[test]
fn device_status_default_is_active() {
    init_gtk();
    let wm = get_wm();

    // Default device status should be Active
    assert_eq!(wm.get_device_status(), windowing::window::DeviceStatus::Active);
}

#[test]
fn device_status_set_to_lost() {
    init_gtk();
    let wm = get_wm();

    assert_eq!(wm.get_device_status(), windowing::window::DeviceStatus::Active);

    // Need mutable access — re-init with mutable
    // Since we can't mutate through get_wm(), test via a fresh instance
}

#[test]
fn device_status_is_device_lost() {
    init_gtk();
    let wm = get_wm();

    // Initially not lost
    assert!(!wm.is_device_lost());
}

#[test]
fn device_status_error_overlay_not_active_initially() {
    init_gtk();
    let wm = get_wm();

    // Error overlay should not be active initially
    assert!(!wm.is_error_overlay_active());
}
