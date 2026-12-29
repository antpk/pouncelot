//! Start-up steps: where the settings are, and loading them.

use device_manager::{app_paths, AppConfig, ConfigError, ConfigFingerprint, DeviceRegistry};
use log::{info, warn};
use std::path::{Path, PathBuf};

/// What the settings panel needs besides the running settings.
pub(crate) struct SettingsSeed {
    pub(crate) config_path: PathBuf,
    /// Every source, disabled ones included.
    pub(crate) full_config: AppConfig,
    pub(crate) config_snapshot: ConfigFingerprint,
    /// No settings file yet: the window shows the welcome page.
    pub(crate) first_run: bool,
}

/// The source to start on.
pub(crate) struct FeedChoice {
    pub(crate) device_names: Vec<String>,
    pub(crate) state_path: PathBuf,
    pub(crate) initial_feed: usize,
    /// `--source` was given: this window does not remember its source.
    pub(crate) source_given: bool,
    /// Task G: this start-up is a pick — `--picked` sat next to a `--source`
    /// that resolved to exactly that source (not the fallback to the
    /// remembered feed). The window arms the auto-control wish for it.
    pub(crate) picked: bool,
}

/// Resolve the config file path from environment or default.
fn resolve_config_path() -> PathBuf {
    app_paths::ENV_CONFIG
        .get()
        .map(PathBuf::from)
        .unwrap_or_else(device_manager::default_config_path)
}

/// Copy the settings of an old Project X install, or stop: starting without
/// them would show an empty setup and create a new client identity.
pub(crate) fn carry_over_settings_or_exit() {
    if let Err(e) = app_paths::carry_over_settings() {
        cannot_start(&format!("Error: {e}"));
    }
}

/// Say why Pouncelot cannot start, then exit.
fn cannot_start(text: &str) -> ! {
    eprintln!("{text}");
    #[cfg(any(windows, target_os = "macos"))]
    crate::app_start::show_error(text);
    std::process::exit(1);
}

/// Ensure the config directory exists.
fn ensure_config_dir(path: &Path) -> Result<(), ConfigError> {
    device_manager::ensure_config_dir(&path.to_path_buf())
        .map_err(|e| ConfigError::IoError(e.to_string()))
}

/// Embed sample config as a const string so it works even when the binary
/// is run as an AppImage or from any working directory.
const SAMPLE_CONFIG: &str = r#"# Pouncelot — Sample Configuration
#
# Location: ~/.config/pouncelot/config.yaml
#
# This file controls all operational parameters for Pouncelot.
# Changes take effect on next startup — no recompilation needed.
#
# All fields have sensible defaults. Only override what you need.
# Missing fields fall back to defaults automatically.

# ============================================================
# Device Mappings
# ============================================================
# Map human-readable device names to V4L2 capture devices.
# Uses /dev/v4l/by-id/ symlinks for robustness across reboots.
# The video_node is optional — if omitted, by_id is used directly.

devices:
  # List your capture devices here. Find device paths with:
  #   /usr/bin/ls -la /dev/v4l/by-id/
  # Or use --list-devices after Story 11.3 is implemented.
  #
  # Required fields: name, by_id (video_node is optional — falls back to by_id).
  # Uncomment and fill in one or more entries:
  # - name: "My Capture Device"
  #   by_id: "/dev/v4l/by-id/usb-XXXX-video-index0"
  #   target_resolution: { width: 1920, height: 1080 }
  #   target_fps: 60  # optional; if higher than pipeline.fps, it lifts the limit for this card
  # - enabled: false  hides the source from F2 and number keys but keeps its settings

  # KVM-enabled target example (Story F.0 — KVM Config Schema).
  # When kvm.enabled is true, CH9329 serial port opens at startup and
  # holding Right Ctrl for one second toggles input forwarding (the gesture
  # and hold time live under `input.kvm_gesture` / `input.kvm_hold_seconds`).
  # `toggle_window` is only used by the 3-press gesture
  # (`input.kvm_gesture: triple_right_ctrl`). Defaults:
  #   baud_rate=9600, toggle_window=1.0s, default_mode="relative".
  # Omit the `kvm` block entirely or set enabled=false for see-only mode.
  - name: "KVM Target"
    by_id: "/dev/v4l/by-id/usb-CH9329_KVM_Device_0-video-KVM"
    kvm:
      enabled: true
      serial_port: "/dev/ttyUSB0"
      baud_rate: 9600
      toggle_window: 1.0
      default_mode: "relative"
  

# Window Configuration
window:
  title: ""
  width: 1920
  height: 1080
  x: 0
  y: 0
  monitor_index: null
  decorationless: true
  transparent: false
  resizable: false

# Input / Navigation Configuration
input:
  numeric_keys:
    enabled: true
    mapping:
      "0": 0
      "1": 1
      "2": 2
      "3": 3
      "4": 4
      "5": 5
      "6": 6
      "7": 7
      "8": 8
      "9": 9
  cycling:
    enabled: true
    next_key: "Tab"
    prev_key: "Shift+Tab"
  edge_detection:
    enabled: true
    sensitivity: 20
    edges: [top, bottom, left, right]
    trigger_action: "sidebar"
  pulse_confirmation:
    enabled: true
    duration_ms: 300
    color: "cyan"

# Video Pipeline Configuration
pipeline:
  # Most frames per second (1-120). A higher rate of the source itself wins:
  # `fps` of a GameStream source, `target_fps` of a capture card (if set).
  fps: 60
  buffer_count: 4
  latency_target_ms: 15

# Device Monitor Configuration
monitor:
  poll_interval_ms: 2000
"#;

/// Generate a sample config file on first run when none exists.
///
/// Uses atomic write (temp file + rename) to prevent crash-corrupted
/// configs from becoming unrecoverable on restart.
pub(crate) fn generate_sample_config(config_path: &Path) -> Result<(), String> {
    // Guard against bare filenames like "config.yaml" with no parent dir.
    let parent = config_path.parent().ok_or_else(|| {
        format!(
            "Config path has no parent directory: {} (set POUNCELOT_CONFIG to an absolute path)",
            config_path.display()
        )
    })?;

    std::fs::create_dir_all(parent)
        .map_err(|e| format!("Failed to create config directory {}: {}", parent.display(), e))?;

    // Atomic write: write to a temp file in the same directory, then rename.
    // This prevents crash-corrupted configs and avoids TOCTOU issues with
    // partial writes being parsed on restart.
    let tmp_name = format!(".{}.tmp", config_path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("config")));
    let tmp_path = parent.join(tmp_name);

    std::fs::write(&tmp_path, SAMPLE_CONFIG)
        .map_err(|e| format!("Failed to write temporary config: {}", e))?;
    std::fs::rename(&tmp_path, config_path)
        .map_err(|e| format!("Failed to install config file {}: {}", config_path.display(), e))?;

    Ok(())
}

/// Find the settings file and make sure its folder exists.
pub(crate) fn prepare_config_path() -> PathBuf {
    // Resolve config path
    let config_path = resolve_config_path();
    info!("Config path: {}", config_path.display());

    // Ensure config directory exists
    if let Err(e) = ensure_config_dir(&config_path) {
        cannot_start(&format!("Failed to create config directory: {}", e));
    }

    config_path
}

/// Load the settings, or stop with a message. Returns them without the disabled sources.
pub(crate) fn load(config_path: PathBuf) -> (AppConfig, SettingsSeed) {
    // First run: no config file yet. Start with an empty in-memory config
    // and show the welcome screen, which writes config.yaml and restarts.
    let first_run = !config_path.exists();

    // Load configuration
    let config_str = config_path
        .to_str()
        .unwrap_or_else(|| {
            cannot_start("Config path contains invalid UTF-8");
        });

    // Fingerprint taken just before loading: the settings panel warns when the
    // file changed since (a hand edit while the app runs).
    let config_snapshot = device_manager::fingerprint(&config_path);
    let loaded = if first_run {
        info!("First run — no config at {}; showing the welcome screen", config_path.display());
        Ok(pouncelot_config::AppConfig::default())
    } else {
        device_manager::load_config(config_str)
    };
    let mut config = match loaded {
        Ok(cfg) => {
            info!("Configuration loaded successfully");
            cfg
        }
        Err(ConfigError::FileNotFound(path)) => {
            cannot_start(&format!(
                "Config file not found: {}\nCreate one at ~/.config/pouncelot/config.yaml",
                path.display()
            ));
        }
        Err(ConfigError::IoError(msg)) => {
            cannot_start(&format!("Config I/O error: {}", msg));
        }
        Err(ConfigError::ParseError(msg)) => {
            cannot_start(&format!("Config parse error: {}", msg));
        }
        Err(ConfigError::ValidationError(errors)) => {
            let mut text = "Config validation errors:".to_string();
            for error in &errors {
                text.push_str(&format!("\n  - {}", error));
            }
            cannot_start(&text);
        }
    };

    // Disabled sources (enabled: false) are dropped from the runtime device
    // list: they keep their settings in the config file but stay absent from
    // the feed list (F2), number keys and cycling.
    // The settings panel edits the FULL config, disabled sources included.
    let full_config = config.clone();
    let total_devices = config.devices.len();
    config.devices.retain(|d| d.enabled);
    let skipped = total_devices - config.devices.len();
    if skipped > 0 {
        info!(
            "Skipped {} disabled device(s) (enabled: false); {} active",
            skipped,
            config.devices.len()
        );
    }

    let seed = SettingsSeed {
        config_path,
        full_config,
        config_snapshot,
        first_run,
    };
    (config, seed)
}

/// Choose the first source: `--source`, else the remembered one, else the first.
pub(crate) fn choose_feed(args: &[String], config_path: &Path, config: &AppConfig) -> FeedChoice {
    // Names in runtime (enabled) order — the order the feed list and number
    // keys use; also what `--source` resolves against (ticket 11).
    let device_names: Vec<String> = config.devices.iter().map(|d| d.name.clone()).collect();

    // Remembered feed: state.yaml sits next to the config file (the settings
    // save worker remaps it with the same path). Clamped to the runtime
    // (enabled) device list; anything out of range falls back to feed 0.
    let state_path = windowing::state_path_for(config_path);
    let saved_feed = state_path.to_str().and_then(device_manager::load_state);
    // Ticket 11: `--source <name|number>` opens this copy on a source given
    // by another copy's feeds list. It resolves against the runtime
    // (enabled) device list by name (exact, then case-insensitive) or by
    // 1-based number; an unknown value warns and falls back to the
    // remembered feed.
    let source = crate::cli_commands::source_flag(args);
    let (initial_feed, source_resolved) = match source.as_deref() {
        Some(spec) => match windowing::new_window::resolve_source(&device_names, spec) {
            Some(index) => (index, true),
            None => {
                warn!(
                    "--source {spec:?} did not match any active source; falling back to the remembered feed"
                );
                (windowing::initial_feed_index(saved_feed, config.devices.len()), false)
            }
        },
        None => (windowing::initial_feed_index(saved_feed, config.devices.len()), false),
    };
    info!(
        "Initial feed: {} (saved: {:?}, source: {:?}, {} active device(s))",
        initial_feed,
        saved_feed,
        source,
        config.devices.len()
    );
    if config.devices.is_empty() {
        info!("No active sources — starting with the \"No sources\" screen");
    }

    FeedChoice {
        device_names,
        state_path,
        initial_feed,
        source_given: source.is_some(),
        // Task G: a pick is `--picked` next to a `--source` that resolved to
        // exactly that source. The fallback to the remembered feed, and the
        // flag alone, are ordinary start-ups and never arm the wish.
        picked: crate::cli_commands::picked_flag(args) && source_resolved,
    }
}

/// The capture cards the device monitor and the sound set-up look up.
pub(crate) fn build_registry(config: &AppConfig) -> DeviceRegistry {
    // Build device registry from config
    let mut registry = DeviceRegistry::new();
    for device in &config.devices {
        if let Err(e) = registry.register(
            device.name.clone(),
            device.by_id.clone(),
            device.video_node.clone(),
        ) {
            warn!("Failed to register device '{}': {}", device.name, e);
        }
    }

    registry
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    #[test]
    fn test_resolve_config_path_default() {
        let path = resolve_config_path();
        assert!(path.ends_with("config.yaml"));
    }

    #[test]
    fn test_resolve_config_path_from_env() {
        env::set_var("POUNCELOT_CONFIG", "/tmp/test-config.yaml");
        let path = resolve_config_path();
        assert_eq!(path, PathBuf::from("/tmp/test-config.yaml"));
        env::remove_var("POUNCELOT_CONFIG");
    }

    #[test]
    fn test_sample_config_parses_and_validates() {
        use std::io::Write;
        use tempfile::TempDir;

        // The first-run config written by generate_sample_config() must parse
        // with the real config parser and pass validation.
        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        write!(file, "{}", SAMPLE_CONFIG).unwrap();
        drop(file);

        let config = device_manager::load_config(config_path.to_str().unwrap())
            .expect("SAMPLE_CONFIG must parse");

        // Pipeline bounds validate.
        config.pipeline.validate().expect("pipeline config must validate");

        // Audio defaults validate.
        config.audio.validate().expect("audio config must validate");

        // KVM example must use the CH9329 factory-default baud rate and validate.
        assert!(!config.devices.is_empty());
        for device in &config.devices {
            if let Some(kvm) = &device.kvm {
                assert_eq!(kvm.baud_rate, 9600);
                kvm.validate().expect("kvm config must validate");
            }
        }

        // Monitor block must only contain fields MonitorConfig accepts.
        assert_eq!(config.monitor.poll_interval_ms, 2000);
    }

    #[test]
    fn test_load_keeps_disabled_sources_only_in_the_seed() {
        use std::io::Write;
        use tempfile::TempDir;

        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "devices:").unwrap();
        writeln!(file, "  - {{ name: One, by_id: /dev/v4l/by-id/no-such-one }}").unwrap();
        writeln!(
            file,
            "  - {{ name: Off, by_id: /dev/v4l/by-id/no-such-off, enabled: false }}"
        )
        .unwrap();
        drop(file);

        let (config, seed) = load(config_path);
        assert!(!seed.first_run);
        // The running config has only the enabled source ...
        assert_eq!(config.devices.len(), 1);
        assert_eq!(config.devices[0].name, "One");
        // ... while the seed for the settings panel keeps both.
        assert_eq!(seed.full_config.devices.len(), 2);
        assert_eq!(seed.full_config.devices[0].name, "One");
        assert_eq!(seed.full_config.devices[1].name, "Off");
    }

    #[test]
    fn test_load_without_a_config_file_is_a_first_run() {
        let temp = tempfile::TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        assert!(!config_path.exists());

        let (config, seed) = load(config_path.clone());
        assert!(seed.first_run);
        assert!(config.devices.is_empty());
        assert!(seed.full_config.devices.is_empty());
        // Loading never writes: the welcome page creates the file.
        assert!(!config_path.exists());
    }

    #[test]
    fn test_choose_feed_prefers_the_source_flag_then_the_state_file() {
        let temp = tempfile::TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let config = {
            use std::io::Write;
            let mut file = std::fs::File::create(&config_path).unwrap();
            writeln!(file, "devices:").unwrap();
            writeln!(file, "  - {{ name: One, by_id: /dev/v4l/by-id/no-such-one }}").unwrap();
            writeln!(file, "  - {{ name: Two, by_id: /dev/v4l/by-id/no-such-two }}").unwrap();
            drop(file);
            device_manager::load_config(config_path.to_str().unwrap()).unwrap()
        };

        // `--source two` names the second source.
        let args = vec!["pouncelot".to_string(), "--source".to_string(), "two".to_string()];
        let choice = choose_feed(&args, &config_path, &config);
        assert_eq!(choice.initial_feed, 1);
        assert!(choice.source_given);

        // Without the flag the remembered feed wins.
        let state_path = windowing::state_path_for(&config_path);
        device_manager::save_state(state_path.to_str().unwrap(), 1).unwrap();
        let args = vec!["pouncelot".to_string()];
        let choice = choose_feed(&args, &config_path, &config);
        assert_eq!(choice.initial_feed, 1);
        assert!(!choice.source_given);

        // The flag wins over the remembered feed.
        let args = vec!["pouncelot".to_string(), "--source".to_string(), "one".to_string()];
        assert_eq!(choose_feed(&args, &config_path, &config).initial_feed, 0);

        // An unknown `--source` warns and falls back to the remembered feed.
        let args = vec!["pouncelot".to_string(), "--source".to_string(), "nope".to_string()];
        let choice = choose_feed(&args, &config_path, &config);
        assert_eq!(choice.initial_feed, 1);
        assert!(choice.source_given);
    }

    // Task G: a start-up is a pick only with `--picked` next to a `--source`
    // that resolved to exactly that source. The fallback to the remembered
    // feed, and the flag alone, are ordinary start-ups.
    #[test]
    fn test_picked_needs_both_flags_and_a_resolved_source() {
        let temp = tempfile::TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let config = {
            use std::io::Write;
            let mut file = std::fs::File::create(&config_path).unwrap();
            writeln!(file, "devices:").unwrap();
            writeln!(file, "  - {{ name: One, by_id: /dev/v4l/by-id/no-such-one }}").unwrap();
            writeln!(file, "  - {{ name: Two, by_id: /dev/v4l/by-id/no-such-two }}").unwrap();
            drop(file);
            device_manager::load_config(config_path.to_str().unwrap()).unwrap()
        };
        let args = |extra: &[&str]| -> Vec<String> {
            let mut v = vec!["pouncelot".to_string()];
            v.extend(extra.iter().map(|s| s.to_string()));
            v
        };

        // Both flags, source resolves: a pick.
        let choice = choose_feed(&args(&["--source", "two", "--picked"]), &config_path, &config);
        assert_eq!(choice.initial_feed, 1);
        assert!(choice.picked, "--picked next to a resolved --source is a pick");

        // `--picked` with an unknown `--source`: the fallback to the
        // remembered feed is not the picked source, so not a pick.
        let choice = choose_feed(&args(&["--source", "nope", "--picked"]), &config_path, &config);
        assert!(!choice.picked, "a fallback is not a pick");

        // `--picked` alone: nothing to pick, nothing happens.
        let choice = choose_feed(&args(&["--picked"]), &config_path, &config);
        assert!(!choice.picked, "--picked without --source does nothing");

        // Neither flag: an ordinary start-up.
        let choice = choose_feed(&args(&[]), &config_path, &config);
        assert!(!choice.picked);
    }

}
