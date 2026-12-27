/// Integration tests for window.rs (`WindowManager`).
///
/// Since the GTK4 → winit pivot, `WindowManager::new()` only builds state:
/// the winit window, renderer and overlay are created later inside `run()`.
/// These tests exercise that state without opening a window, so they need
/// no display server.
///
/// Run with:
///   cargo test -p windowing --test integration_window -- --test-threads=1
use windowing::config::{InputConfig, WindowConfig};
use windowing::window::{DeviceStatus, WindowManager};
use windowing::KvmState;

fn config() -> WindowConfig {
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
        screenshot_directory: None,
        show_frame_rate: false,
    }
}

fn manager(device_count: usize) -> WindowManager {
    WindowManager::new(
        config(),
        InputConfig::default(),
        device_manager::YuvColorRange::default(),
        0.0,
        1.0,
        device_count,
    )
}

#[test]
fn window_manager_keeps_its_config() {
    let wm = manager(1);
    assert_eq!(wm.config().title, "Test");
    assert!(wm.config().decorationless);
    assert!(!wm.is_visible());
}

#[test]
fn show_and_hide_without_a_window_are_no_ops() {
    let mut wm = manager(1);
    wm.show();
    assert!(!wm.is_visible(), "no winit window exists before run()");
    wm.hide();
    assert!(!wm.is_visible());
}

#[test]
fn size_falls_back_to_config_before_window_exists() {
    let wm = manager(1);
    assert_eq!(wm.size(), (800, 600));
}

// ================================================================
// Device Status Tracking Tests (Story 4.4)
// ================================================================

#[test]
fn device_status_default_is_active() {
    let wm = manager(1);
    assert_eq!(wm.device_status(), DeviceStatus::Active);
}

#[test]
fn device_status_transitions_are_recorded() {
    let mut wm = manager(1);
    wm.set_device_status(DeviceStatus::Lost);
    assert_eq!(wm.device_status(), DeviceStatus::Lost);
    wm.set_device_status(DeviceStatus::Recovering);
    assert_eq!(wm.device_status(), DeviceStatus::Recovering);
    wm.set_device_status(DeviceStatus::Active);
    assert_eq!(wm.device_status(), DeviceStatus::Active);
}

// ================================================================
// Feed switching (Story 4.2)
// ================================================================

#[test]
fn switch_feed_uses_one_based_feed_numbers() {
    let mut wm = manager(3);
    assert_eq!(wm.active_feed(), 0);
    wm.switch_feed(3);
    assert_eq!(wm.active_feed(), 2);
    wm.switch_feed(1);
    assert_eq!(wm.active_feed(), 0);
}

#[test]
fn switch_feed_ignores_out_of_range_feeds() {
    let mut wm = manager(2);
    wm.switch_feed(0);
    assert_eq!(wm.active_feed(), 0);
    wm.switch_feed(3);
    assert_eq!(wm.active_feed(), 0);
}

#[test]
fn switch_feed_notifies_capture_thread() {
    let mut wm = manager(2);
    let (tx, rx) = crossbeam::channel::bounded(1);
    wm.set_feed_switch_tx(tx);
    wm.switch_feed(2);
    assert_eq!(
        rx.try_recv(),
        Ok(windowing::live_apply::CaptureCommand::Switch { feed: 1, seq: 1 }),
        "capture thread receives the 0-based device index and a fresh seq"
    );
    wm.switch_feed(2);
    assert_eq!(
        rx.try_recv(),
        Ok(windowing::live_apply::CaptureCommand::Switch { feed: 1, seq: 2 }),
        "re-selecting the active feed is forwarded (the capture thread reconnects a dead GameStream feed, ignores it otherwise)"
    );
    assert_eq!(wm.active_feed(), 1, "re-selecting does not change the active feed");
}

// ================================================================
// KVM state (Epic D)
// ================================================================

#[test]
fn kvm_starts_passive() {
    let wm = manager(1);
    assert_eq!(wm.kvm_state(), KvmState::Passive);
    assert!(!wm.kvm_active());
}
