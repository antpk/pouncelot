/// Integration tests for window.rs (WindowManager).
/// These tests need GTK initialized on the main thread before any test runs.

// Initialize GTK once in main() before cargo spawns test threads.
fn gtk_init_main() {
    std::env::set_var("GTK_INIT_DONE", "1");
    let _ = gtk4::init();
}

// Run GTK init before any tests.
gtk_init_main();

use windowing::config::WindowConfig;
use windowing::window::WindowManager;

fn make_config() -> WindowConfig {
    WindowConfig {
        title: "Test".to_string(),
        width: 800,
        height: 600,
        x: 0,
        y: 0,
        monitor_index: None,
        decorationless: true,
        transparent: false,
        resizable: false,
    }
}

#[test]
fn window_manager_creates_with_custom_config() {
    let config = make_config();
    let wm = WindowManager::new(config);

    assert!(!wm.is_visible());
}

#[test]
fn window_manager_show_and_hide() {
    let config = make_config();
    let wm = WindowManager::new(config);

    assert!(!wm.is_visible());
    wm.show();
    assert!(wm.is_visible());
    wm.hide();
    assert!(!wm.is_visible());
}

#[test]
fn window_manager_set_position() {
    let config = make_config();
    let wm = WindowManager::new(config);

    // Should not panic
    wm.set_position(100, 200);
}

#[test]
fn window_manager_set_size() {
    let config = make_config();
    let wm = WindowManager::new(config);

    // Should not panic
    wm.set_size(1024, 768);
}

#[test]
fn window_manager_window_accessor() {
    let config = make_config();
    let wm = WindowManager::new(config);

    let window = wm.window();
    assert_eq!(window.title(), Some(glib::GString::from("Test")));
}

#[test]
fn window_manager_decorated_toggle() {
    let config = make_config();
    let wm = WindowManager::new(config);

    // Should not panic
    wm.set_decorated(true);
    wm.set_decorated(false);
}

#[test]
fn window_manager_opacity() {
    let config = make_config();
    let wm = WindowManager::new(config);

    // Should not panic
    wm.set_opacity(0.5);
    wm.set_opacity(1.5); // Should clamp to 1.0
    wm.set_opacity(-0.5); // Should clamp to 0.0
}

#[test]
fn window_manager_resizable_toggle() {
    let config = make_config();
    let wm = WindowManager::new(config);

    // Should not panic
    wm.set_resizable(true);
    wm.set_resizable(false);
}
