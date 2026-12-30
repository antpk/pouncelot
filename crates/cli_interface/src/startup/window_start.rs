//! Start-up steps: the window manager, and keyboard and mouse for its sources.

use crate::config_start::{FeedChoice, SettingsSeed};
use crate::network_feed;
use device_manager::AppConfig;
use log::{info, warn};
use remote_input::InputRegistry;
use std::sync::Arc;
use std::time::Duration;
use windowing::{kvm_manager::KvmManager, WindowManager};

/// Convert device_manager::WindowConfig to windowing::WindowConfig.
fn to_windowing_config(config: &device_manager::WindowConfig) -> windowing::WindowConfig {
    windowing::WindowConfig {
        title: config.title.clone(),
        width: config.width,
        height: config.height,
        x: config.x,
        y: config.y,
        monitor_index: config.monitor_index,
        decorationless: config.decorationless,
        transparent: config.transparent,
        resizable: config.resizable,
        screenshot_directory: config.screenshot_directory.clone(),
        show_frame_rate: config.show_frame_rate,
    }
}

/// What the window takes from one source only: the first one switched on.
#[derive(Debug, PartialEq)]
struct FirstSource {
    yuv_color_range: device_manager::YuvColorRange,
    brightness_offset: f32,
    contrast: f32,
    /// The triple Right Ctrl time, in seconds.
    toggle_window: f64,
}

/// The defaults when no source is switched on.
fn first_source(config: &AppConfig) -> FirstSource {
    let first = config.first_enabled_device();
    FirstSource {
        yuv_color_range: first
            .map(|d| d.yuv_color_range)
            .unwrap_or(device_manager::YuvColorRange::Full),
        brightness_offset: first.and_then(|d| d.brightness_offset).unwrap_or(0.0),
        contrast: first.and_then(|d| d.contrast).unwrap_or(1.0),
        toggle_window: first.and_then(|d| d.kvm.as_ref()).map_or(1.0, |k| k.toggle_window),
    }
}

/// Create the window manager and give it the settings it works with. The
/// window itself opens only in `WindowManager::run`.
pub(crate) fn create(config: &AppConfig, seed: SettingsSeed, choice: &FeedChoice) -> WindowManager {
    // Create window manager
    let window_config = to_windowing_config(&config.window);
    let FirstSource { yuv_color_range, brightness_offset, contrast, toggle_window } =
        first_source(config);
    // Load per-device YUV color matrices for dynamic shader switching.
    let device_matrices: Vec<device_manager::YuvColorMatrix> = config
        .devices
        .iter()
        .map(|d| network_feed::feed_color_override(d).0)
        .collect();
    info!("YUV conversion: range={:?}, matrices=[{:?}]", yuv_color_range, device_matrices);
    // Convert device_manager::InputConfig to windowing::config::InputConfig
    // (they have identical structure but are distinct types)
    let input_config = windowing::config::InputConfig {
        numeric_keys: windowing::config::NumericKeyConfig {
            enabled: config.input.numeric_keys.enabled,
            mapping: config.input.numeric_keys.mapping.clone(),
        },
        cycling: windowing::config::CyclingConfig {
            enabled: config.input.cycling.enabled,
            next_key: config.input.cycling.next_key.clone(),
            prev_key: config.input.cycling.prev_key.clone(),
        },
        feed_menu_key: config.input.feed_menu_key.clone(),
        app_menu_key: config.input.app_menu_key.clone(),
        settings_key: config.input.settings_key.clone(),
        fullscreen_key: config.input.fullscreen_key.clone(),
        edge_detection: windowing::config::EdgeDetectionConfig {
            enabled: config.input.edge_detection.enabled,
            sensitivity: config.input.edge_detection.sensitivity,
            edges: config.input.edge_detection.edges.iter().map(|e| match e {
                device_manager::Edge::Top => windowing::config::Edge::Top,
                device_manager::Edge::Bottom => windowing::config::Edge::Bottom,
                device_manager::Edge::Left => windowing::config::Edge::Left,
                device_manager::Edge::Right => windowing::config::Edge::Right,
            }).collect(),
            trigger_action: config.input.edge_detection.trigger_action.clone(),
        },
        pulse_confirmation: windowing::config::PulseConfig {
            enabled: config.input.pulse_confirmation.enabled,
            duration_ms: config.input.pulse_confirmation.duration_ms,
            color: config.input.pulse_confirmation.color.clone(),
        },
        cursor_dot: config.input.cursor_dot,
        cursor_dot_in_kvm: config.input.cursor_dot_in_kvm,
        kvm_gesture: config.input.kvm_gesture,
        kvm_hold_seconds: config.input.kvm_hold_seconds,
        kvm_lost_timeout_seconds: config.input.kvm_lost_timeout_seconds,
    };
    let device_count = config.devices.len();

    info!("KVM gesture toggle window: {:.2}s", toggle_window);

    let mut wm = WindowManager::new_with_toggle_window(window_config, input_config, yuv_color_range, brightness_offset, contrast, device_count, Duration::from_secs_f64(toggle_window));

    // Wire all device names, matrices, and ranges to WindowManager.
    // Start on the initial feed before the names are wired (the OSD name follows it).
    wm.set_initial_feed(choice.initial_feed);
    if choice.source_given {
        // Ticket 11: a copy opened with --source is a secondary window — it
        // must not overwrite the remembered feed of the copy that spawned it.
        info!("--source given: feed switches will not be remembered (no StateSaver)");
    } else {
        match choice.state_path.to_str() {
            Some(p) => wm.set_state_saver(windowing::StateSaver::new(p.to_string())),
            None => warn!("state path is not valid UTF-8; active feed will not be remembered"),
        }
    }
    wm.set_device_names(choice.device_names.clone());
    // Seed for the in-app settings panel's working copy.
    wm.set_app_config(seed.full_config);
    wm.set_config_path(seed.config_path, Some(seed.config_snapshot));
    // The Advanced settings page names the version this copy runs.
    wm.set_version(env!("CARGO_PKG_VERSION").to_string());
    if seed.first_run {
        wm.show_welcome();
    }
    if choice.picked {
        // Task G: this copy was opened as a pick ("open in new window" on a
        // marked source): arm the auto-control wish for the start-up feed.
        // It waits for focus and the first picture, under all the usual
        // rules. Placed after `set_app_config` (the wish reads the running
        // config) and after the welcome page: a modal open at start-up
        // leaves no wish.
        wm.arm_picked_start(std::time::Instant::now());
    }
    // The capture card editor lists the modes each card reports. Runs on the
    // panel's worker thread; the panel never queries a card that is streaming.
    wm.set_mode_query(Some(std::sync::Arc::new(|path: &str| {
        let formats = core_pipeline::query_device_modes(path)?;
        Ok(core_pipeline::capture_types::flatten_modes(&formats)
            .into_iter()
            .map(|(format, width, height, fps)| device_manager::CardMode { format, width, height, fps })
            .collect())
    })));
    wm.set_device_matrices(device_matrices);
    let device_ranges: Vec<device_manager::YuvColorRange> = config
        .devices
        .iter()
        .map(|d| network_feed::feed_color_override(d).1)
        .collect();
    wm.set_device_ranges(device_ranges);
    if let Some(first_name) = choice.device_names.get(choice.initial_feed) {
        info!("Initial device: '{}'", first_name);
    }

    info!(
        "WindowManager created — {}x{}@({}, {}) decor={} on {}",
        wm.config().width,
        wm.config().height,
        wm.config().x,
        wm.config().y,
        wm.config().decorationless,
        windowing::MonitorInfo::backend_name()
    );
    wm
}

/// Install keyboard and mouse forwarding. This opens the serial ports of
/// sources that use one, so it keeps its place in the start-up order.
pub(crate) fn install_kvm(
    wm: &mut WindowManager,
    config: &AppConfig,
    input_registry: &Arc<InputRegistry>,
    initial_feed: usize,
) {
    // Initialize per-target KVM manager — spawns a Worker thread for each
    // device that has kvm.enabled=true in the config. Non-KVM devices are
    // created as see-only targets (video only, no input forwarding).
    let mut kvm_manager = KvmManager::new(&config.devices, Arc::clone(input_registry));
    info!("KVM manager installed — multi-target support enabled");
    // Initialize the KvmManager's active feed to match WindowManager's initial
    // feed. Without this, switch_target() is never called and active_feed
    // stays None, so all KVM commands are silently dropped. With no sources
    // there is no target to select.
    if !config.devices.is_empty() {
        if let Err(e) = kvm_manager.switch_target(initial_feed) {
            warn!("KVM: failed to initialize active feed: {}", e);
        }
    }
    wm.set_kvm_manager(kvm_manager);
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULTS: FirstSource = FirstSource {
        yuv_color_range: device_manager::YuvColorRange::Full,
        brightness_offset: 0.0,
        contrast: 1.0,
        toggle_window: 1.0,
    };

    /// Two sources with their own values; the first is switched off.
    fn config() -> AppConfig {
        let mut config = AppConfig::default();
        config.devices.clear();
        for (name, value) in [("Off", 0.25_f32), ("On", 0.5)] {
            let mut device = device_manager::ConfigDevice::with_defaults(name, "/dev/v4l/by-id/x");
            device.brightness_offset = Some(value);
            device.contrast = Some(1.0 + value);
            device.yuv_color_range = if name == "Off" {
                device_manager::YuvColorRange::Full
            } else {
                device_manager::YuvColorRange::Limited
            };
            device.kvm = Some(pouncelot_config::KvmConfig {
                toggle_window: f64::from(value) * 4.0,
                ..Default::default()
            });
            config.devices.push(device);
        }
        config.devices[0].enabled = false;
        config
    }

    #[test]
    fn values_come_from_the_first_source_that_is_on() {
        assert_eq!(
            first_source(&config()),
            FirstSource {
                yuv_color_range: device_manager::YuvColorRange::Limited,
                brightness_offset: 0.5,
                contrast: 1.5,
                toggle_window: 2.0,
            }
        );
    }

    #[test]
    fn without_a_source_that_is_on_the_defaults_hold() {
        let mut config = config();
        config.devices[1].enabled = false;
        assert_eq!(first_source(&config), DEFAULTS);
        config.devices.clear();
        assert_eq!(first_source(&config), DEFAULTS);
    }
}
