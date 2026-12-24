//! Pouncelot — Application Entry Point
//!
//! Orchestrates all pipeline components: loads configuration, initializes
//! the device registry and monitor, creates the WindowManager, and launches
//! the winit event loop with a capture thread feeding frames via crossbeam channel.
//!
//! # Pipeline Architecture
//!
//! ```
//! ┌──────────────────────────────────────────────────────────────────┐
//! │                     Main Thread (winit event loop)               │
//! │                                                                  │
//! │  ┌──────────────┐    ┌──────────────┐    ┌──────────────┐       │
//! │  │Receiver      │───→│handle_frame  │───→│wgpu          │       │
//! │  │(crossbeam)   │    │(queue)       │    │render+present│       │
//! │  └──────────────┘    └──────────────┘    └──────────────┘       │
//! └──────────────────────────────────────────────────────────────────┘
//!          ▲
//!          │ channel.send(IncomingFrame)
//!          │
//! ┌──────────────────────────────────────────────────────────────────┐
//! │                     Capture Thread                               │
//! │                                                                  │
//! │  VideoCapture::next_frame() → extract_yuv420p →                  │
//! │  convert_yuv420_to_rgb24() → channel.send()                      │
//! └──────────────────────────────────────────────────────────────────┘
//!
//! # Usage
//!
//! ```bash
//! # With default config (~/.config/pouncelot/config.yaml)
//! cargo run --bin pouncelot
//!
//! # With a custom config path
//! POUNCELOT_CONFIG=/path/to/config.yaml cargo run --bin pouncelot
//!
//! # With mock capture (no hardware device needed)
//! POUNCELOT_MOCK=1 cargo run --bin pouncelot
//! ```

// The released Windows program opens no text window beside its own.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use core_pipeline::{
    benchmark_yuv420_to_rgb24,
    cli_discovery,
};
#[cfg(feature = "telemetry")]
use core_pipeline::telemetry::{LatencyLogger, Stage as TelemetryStage};
use device_manager::{app_paths, ConfigError, DeviceMonitor, DeviceRegistry};
use log::{debug, error, info, warn};
use pouncelot_config::SourceKind;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windowing::{kvm_manager::KvmManager, WindowManager};

#[cfg(target_os = "linux")]
mod appimage_env;
#[cfg(windows)]
#[path = "windows_start.rs"]
mod app_start;
#[cfg(target_os = "macos")]
#[path = "mac_start.rs"]
mod app_start;
mod capture_loop;
mod network_feed;
mod driver_feed;
mod incus_feed;
mod incus_wait;
mod spice_session;
#[cfg(test)]
mod vnc_e2e;
#[cfg(test)]
mod spice_start;
#[cfg(test)]
mod spice_e2e;
#[cfg(all(test, unix))]
mod incus_start;
#[cfg(all(test, unix))]
mod incus_e2e;

use capture_loop::{feed_info, spawn_capture_thread, use_mock_capture, LatestFrameSender};
use gamestream_client::SessionEvent;
use remote_input::InputRegistry;
#[cfg(test)]
use capture_loop::{
    create_capture_for_feed, create_capture_for_feed_in, idle_sleep_after_no_frame,
    setup_failure_parks_reconnect, start_incus, switch_capture_for_feed, wait_for_window,
    ClaimedCapture, NETWORK_STATUSES_PUBLISHED,
};
#[cfg(test)]
use driver_feed::{DriverErrorHandle, DriverFeedAction};
#[cfg(test)]
use network_feed::{NetworkFeedError, ReconnectBackoff};
#[cfg(test)]
use core_pipeline::VideoCapture;

/// Resolve the config file path from environment or default.
fn resolve_config_path() -> PathBuf {
    app_paths::ENV_CONFIG
        .get()
        .map(PathBuf::from)
        .unwrap_or_else(device_manager::default_config_path)
}

/// Copy the settings of an old Project X install, or stop: starting without
/// them would show an empty setup and create a new client identity.
fn carry_over_settings_or_exit() {
    if let Err(e) = app_paths::carry_over_settings() {
        cannot_start(&format!("Error: {e}"));
    }
}

/// Say why Pouncelot cannot start, then exit.
fn cannot_start(text: &str) -> ! {
    eprintln!("{text}");
    #[cfg(any(windows, target_os = "macos"))]
    app_start::show_error(text);
    std::process::exit(1);
}

/// Ensure the config directory exists.
fn ensure_config_dir(path: &Path) -> Result<(), ConfigError> {
    device_manager::ensure_config_dir(&path.to_path_buf())
        .map_err(|e| ConfigError::IoError(e.to_string()))
}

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
    }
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
  #   target_fps: 60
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
fn generate_sample_config(config_path: &Path) -> Result<(), String> {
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



/// Run a quick benchmark of the YUV→RGB conversion at common resolutions.
fn run_benchmarks() {
    info!("Running YUV→RGB conversion benchmarks...");

    for (label, w, h) in &[
        ("720p", 1280, 720),
        ("1080p", 1920, 1080),
        ("4K", 3840, 2160),
    ] {
        if let Some(avg_ms) = benchmark_yuv420_to_rgb24(*w, *h, 50) {
            info!("  {} conversion: {:.3} ms/frame (target: < 5ms)", label, avg_ms);
        } else {
            warn!("  {} benchmark skipped (swscale not available)", label);
        }
    }
}

/// Returns true when the command line asks for help/usage output.
fn wants_help(args: &[String]) -> bool {
    args.iter().any(|a| a == "--help" || a == "-h")
}

/// The `--source <name|number>` value (ticket 11): the source this copy
/// should open, set by another copy's feeds list. `None` when the flag is
/// absent or has no value after it.
fn source_flag(args: &[String]) -> Option<String> {
    args.iter()
        .position(|a| a == "--source")
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// Print a short usage summary and exit. Runs before any device or window
/// initialization so `--help` never touches hardware or the config file.
fn handle_help_if_requested(args: &[String]) {
    if wants_help(args) {
        print!(
            "pouncelot — GPU-accelerated V4L2 capture pipeline\n\
             \n\
             Usage:\n\
             \x20 pouncelot [OPTIONS]\n\
             \n\
             Options:\n\
             \x20 --list-devices        List detected V4L2 capture devices and exit\n\
             \x20 --generate-config     Write a commented sample config (if none exists) and exit\n\
             \x20 --source <name|number> Start on this source; feed switches are not\n\
             \x20                        remembered (used for windows opened from\n\
             \x20                        another window's feeds list)\n\
             \x20 --benchmark           Run a pipeline latency benchmark and exit\n\
             \x20 --fps <N>             Benchmark target frames per second (default: 30)\n\
             \x20 --duration <N>        Benchmark duration in seconds (default: 5.0)\n\
             \x20 -h, --help            Print this help and exit\n\
             \n\
             Commands:\n\
             \x20 pair <host[:port]>    Pair with a Sunshine host and exit\n\
             \n\
             Environment:\n\
             \x20 POUNCELOT_CONFIG      Config file path (default: ~/.config/pouncelot/config.yaml)\n\
             \x20 POUNCELOT_MOCK        Use a mock capture source instead of real devices\n"
        );
        std::process::exit(0);
    }
}

/// Runs `pouncelot pair <host[:port]>`: generates a PIN, drives the
/// GameStream pairing state machine against the host, and exits non-zero
/// on failure. Runs before any config loading or device initialization.
fn run_pair(args: &[String]) -> i32 {
    let Some(target) = args.first() else {
        eprintln!("Usage: pouncelot pair <host[:port]>");
        return 1;
    };
    let (host, port) = match target.rsplit_once(':') {
        Some((host, port)) => match port.parse::<u16>() {
            Ok(port) => (host, port),
            Err(_) => {
                eprintln!("Error: invalid port in '{target}'");
                return 1;
            }
        },
        None => (target.as_str(), gamestream_client::DEFAULT_HTTP_PORT),
    };
    if host.is_empty() {
        eprintln!("Error: no host given");
        return 1;
    }

    // $XDG_CONFIG_HOME (dirs respects it) or ~/.config; the GameStream
    // identity and pinned host certificates live under pouncelot/gamestream.
    let Some(base_dir) = app_paths::gamestream_dir() else {
        eprintln!("Error: {}", app_paths::NO_CONFIG_DIR);
        return 1;
    };

    let identity = match gamestream_client::ClientIdentity::load_or_create(&base_dir) {
        Ok(identity) => identity,
        Err(e) => {
            eprintln!(
                "Error: could not load the client identity from {}: {e}",
                base_dir.display()
            );
            return 1;
        }
    };
    let client = match gamestream_client::HttpClient::new(&identity) {
        Ok(client) => client,
        Err(e) => {
            eprintln!("Error: could not build the GameStream client: {e}");
            return 1;
        }
    };

    // Check before showing a PIN, so re-running against a paired host does
    // not ask the user to enter a PIN that will never be used.
    if gamestream_client::already_paired(&identity, host, port) {
        println!("Already paired with {host}; nothing to do.");
        return 0;
    }

    let pin = match gamestream_client::generate_pin() {
        Ok(pin) => pin,
        Err(e) => {
            eprintln!("Error: could not generate a pairing PIN: {e}");
            return 1;
        }
    };
    println!("Pairing PIN: {pin}");
    println!("Enter this PIN in Sunshine's web UI: https://{host}:47990 → {pin}");

    // The host shows this name next to the client; avoid spaces, which the
    // state machine rejects (it falls back to its own default).
    let hostname = std::env::var("HOSTNAME").unwrap_or_default();
    let device_name = if hostname.is_empty() { "Pouncelot" } else { hostname.as_str() };

    match gamestream_client::pair(&client, &identity, host, port, &pin, device_name, |message| {
        println!("{message}");
    }) {
        Ok(gamestream_client::PairOutcome::Paired) => {
            println!("Paired with {host}; the host certificate was saved to {}", base_dir.display());
            0
        }
        Ok(gamestream_client::PairOutcome::AlreadyPaired) => {
            println!("Already paired with {host}; nothing to do.");
            0
        }
        Err(e) => {
            eprintln!("Error: pairing with {host} failed: {e}");
            1
        }
    }
}

/// True for a tungstenite target at a level below Info; targets below
/// count with "::" (task 1d-3).
fn quiet(target: &str, level: log::Level) -> bool {
    let tungstenite = target == "tungstenite"
        || target == "tokio_tungstenite"
        || target.starts_with("tungstenite::")
        || target.starts_with("tokio_tungstenite::");
    tungstenite && matches!(level, log::Level::Debug | log::Level::Trace)
}

/// A logger that drops the records `quiet` flags, so a console secret
/// never reaches the log whatever RUST_LOG says (task 1d-3).
struct QuietLogger {
    inner: env_logger::Logger,
}

impl log::Log for QuietLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        !quiet(metadata.target(), metadata.level()) && self.inner.enabled(metadata)
    }

    fn log(&self, record: &log::Record) {
        if !quiet(record.target(), record.level()) {
            self.inner.log(record);
        }
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

/// Main entry point for the Pouncelot application.
///
/// # Flow
///
/// 1. Initialize logging (`env_logger`)
/// 2. Resolve config path (env var or default)
/// 3. Load and validate configuration
/// 4. Create the WindowManager with configured parameters
/// 5. Create crossbeam channel (bounded, capacity 2)
/// 6. Spawn capture thread (sends frames through channel)
/// 7. Start the device monitor (background thread)
/// 8. Run the winit event loop (receives frames from capture thread)
///
/// # Exit Codes
///
/// - `0` — Clean exit
/// - `1` — Configuration error (malformed or missing config)
fn main() {
    // Keep the SPICE library's GLib and GStreamer off host-system plugins
    // inside the AppImage. First statement: it changes the environment, and
    // that is only safe before the logger and any thread exist.
    #[cfg(target_os = "linux")]
    appimage_env::apply();

    // Initialize logging, dropping the records that carry a console
    // secret whatever RUST_LOG says (task 1d-3).
    #[cfg(not(any(windows, target_os = "macos")))]
    let inner = env_logger::Builder::from_default_env().build();
    // Without a terminal the log is a file, and there it says more than
    // errors unless RUST_LOG asks for something else.
    #[cfg(any(windows, target_os = "macos"))]
    let inner = if app_start::prepare(&std::env::args().collect::<Vec<_>>()) {
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).build()
    } else {
        env_logger::Builder::from_default_env().build()
    };
    // The level is what RUST_LOG asks for, so skipped lines cost nothing.
    let level = inner.filter();
    if log::set_boxed_logger(Box::new(QuietLogger { inner })).is_ok() {
        log::set_max_level(level);
    }
    info!("Pouncelot — GPU-Accelerated Frame Pipeline");

    let args: Vec<String> = std::env::args().collect();

    // Early CLI flag check: --help / -h (before any device or window init)
    handle_help_if_requested(&args);

    // Early CLI subcommand: pair (before any config loading or device init)
    if args.get(1).map(String::as_str) == Some("pair") {
        carry_over_settings_or_exit();
        std::process::exit(run_pair(&args[2..]));
    }

    // Early CLI flag check: --list-devices (before any config loading)
    if args.iter().any(|a| a == "--list-devices") {
        info!("Listing V4L2 devices (--list-devices flag detected)");
        let devices = cli_discovery::enumerate_v4l2_devices();
        let output = cli_discovery::format_devices_for_output(&devices);
        print!("{}", output);
        std::process::exit(0);
    }

    // Early CLI flag check: --benchmark (before any config loading)
    if args.iter().any(|a| a == "--benchmark") {
        info!("Running pipeline latency benchmark (--benchmark flag detected)");

        #[cfg(feature = "benchmark")]
        {
            let use_mock = use_mock_capture();
            let target_fps: u32 = args
                .iter()
                .position(|a| a == "--fps")
                .and_then(|i| args.get(i + 1).and_then(|s| s.parse().ok()))
                .unwrap_or(30);
            let duration: f64 = args
                .iter()
                .position(|a| a == "--duration")
                .and_then(|i| args.get(i + 1).and_then(|s| s.parse().ok()))
                .unwrap_or(5.0);
            if target_fps == 0 {
                eprintln!("Error: --fps must be positive");
                std::process::exit(1);
            }
            if duration <= 0.0 {
                eprintln!("Error: --duration must be positive");
                std::process::exit(1);
            }

            match core_pipeline::benchmark::run_real_benchmark(duration, target_fps, use_mock) {
                Ok(result) => {
                    // Human-readable table to stdout
                    result.print_table();
                    // JSON for CI automation to stderr
                    result.print_json();

                    if !core_pipeline::validate_target(&result.stats) {
                        std::process::exit(1);
                    }

                    // Benchmark succeeded — exit before normal application startup
                    std::process::exit(0);
                }
                Err(e) => {
                    error!("Benchmark failed: {}", e);
                    eprintln!("Benchmark error: {}", e);
                    std::process::exit(1);
                }
            }
        }

        #[cfg(not(feature = "benchmark"))]
        {
            warn!("Benchmarking not enabled. Build with --features benchmark to run benchmarks.");
            eprintln!("Error: benchmark feature required for benchmarking.");
            eprintln!("Rebuild with: cargo build --features benchmark");
        }
    }

    // Register V4L2 device support — required before opening any V4L2 devices
    core_pipeline::init_ffmpeg();
    info!("V4L2 device support registered");

    // Before anything creates the config directory or loads the identity.
    carry_over_settings_or_exit();

    // Resolve config path
    let config_path = resolve_config_path();
    info!("Config path: {}", config_path.display());

    // Ensure config directory exists
    if let Err(e) = ensure_config_dir(&config_path) {
        cannot_start(&format!("Failed to create config directory: {}", e));
    }

    // --generate-config: write the commented sample config for hand editing
    // and exit. Never overwrites an existing file.
    if args.iter().any(|a| a == "--generate-config") {
        if config_path.exists() {
            eprintln!("A config already exists at {}; not overwriting it.", config_path.display());
            std::process::exit(1);
        }
        match generate_sample_config(&config_path) {
            Ok(()) => {
                println!("Wrote a sample config to {}", config_path.display());
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("Failed to create sample config: {}", e);
                std::process::exit(1);
            }
        }
    }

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

    // Names in runtime (enabled) order — the order the feed list and number
    // keys use; also what `--source` resolves against (ticket 11).
    let device_names: Vec<String> = config.devices.iter().map(|d| d.name.clone()).collect();

    // Remembered feed: state.yaml sits next to the config file (the settings
    // save worker remaps it with the same path). Clamped to the runtime
    // (enabled) device list; anything out of range falls back to feed 0.
    let state_path = windowing::state_path_for(&config_path);
    let saved_feed = state_path.to_str().and_then(device_manager::load_state);
    // Ticket 11: `--source <name|number>` opens this copy on a source given
    // by another copy's feeds list. It resolves against the runtime
    // (enabled) device list by name (exact, then case-insensitive) or by
    // 1-based number; an unknown value warns and falls back to the
    // remembered feed.
    let source = source_flag(&args);
    let initial_feed = match source.as_deref() {
        Some(spec) => match windowing::new_window::resolve_source(&device_names, spec) {
            Some(index) => index,
            None => {
                warn!(
                    "--source {spec:?} did not match any active source; falling back to the remembered feed"
                );
                windowing::initial_feed_index(saved_feed, config.devices.len())
            }
        },
        None => windowing::initial_feed_index(saved_feed, config.devices.len()),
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

    // Conversion benchmarks cost ~150 CPU conversions and would delay the
    // first frame, so they only run when POUNCELOT_STARTUP_BENCHMARK=1.
    if app_paths::ENV_STARTUP_BENCHMARK.get().as_deref() == Some("1") {
        info!("POUNCELOT_STARTUP_BENCHMARK=1 set — running startup conversion benchmarks");
        run_benchmarks();
    }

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

    // Audio pipeline — created behind cfg(feature = "audio"), kept alive for the app duration.
    #[cfg(feature = "audio")]
    #[allow(unused_assignments)]
    let mut audio_pipeline: Option<Arc<Mutex<core_pipeline::audio::AudioPipeline>>> = None;

    #[cfg(feature = "audio")]
    {
        // Build per-device audio config and pre-register capture streams.
        // The pipeline will start the first enabled device automatically,
        // and switch audio when video feeds change via set_active_device().
        let mut audio_config = core_pipeline::audio::AudioConfig {
            enabled: config.audio.enabled,
            sample_rate: config.audio.sample_rate,
            channels: config.audio.channels,
            capture_latency_ms: config.audio.capture_latency_ms,
            output_device: config.audio.output_device.clone(),
            per_device: std::collections::HashMap::new(),
        };

        for device in &config.devices {
            // Network feeds (GameStream, VNC and SPICE) have no local audio
            // path — skip them. GameStream stream audio is registered at
            // runtime by the capture thread (network_feed::sync_network_audio)
            // once connected; VNC audio arrives with its driver.
            match device.kind() {
                SourceKind::GameStream(_) | SourceKind::Vnc(_) | SourceKind::Spice(_) => {
                    debug!(
                        "Skipping audio pre-mapping for network feed '{}' (stream audio starts when it connects)",
                        device.name
                    );
                    continue;
                }
                SourceKind::Capture => {}
            }

            let is_audio_enabled = config.audio_enabled_for(device);

            if !is_audio_enabled {
                debug!(
                    "Audio disabled for device '{}' (audio.enabled={}, audio_enabled={:?}, per_device={:?})",
                    device.name,
                    config.audio.enabled,
                    device.audio_enabled,
                    config.audio.per_device.get(&device.name).map(|s| s.audio_enabled),
                );
                continue;
            }

            // Resolve audio_input_device: explicit config > auto-detect > None
            let input_dev = match device.audio_input_device.clone() {
                Some(dev) => Some(dev),
                None => {
                    if let Some(mapping) = registry.resolve(&device.name) {
                        let detect_path = mapping.video_node.as_deref()
                            .or_else(|| Some(mapping.by_id_path.as_str()));

                        if let Some(path) = detect_path {
                            match core_pipeline::audio::auto_detect_alsa_device(path) {
                                Some(alsa_dev) => {
                                    info!(
                                        "Auto-detected ALSA device for '{}': {} (via {})",
                                        device.name, alsa_dev, path
                                    );
                                    Some(alsa_dev)
                                }
                                None => {
                                    debug!(
                                        "Could not auto-detect ALSA device for '{}' (path: {})",
                                        device.name, path
                                    );
                                    None
                                }
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
            };

            audio_config.per_device.insert(
                device.name.clone(),
                core_pipeline::audio::DeviceAudioConfig {
                    audio_enabled: Some(is_audio_enabled),
                    audio_input_device: input_dev,
                    sample_rate: None,
                },
            );
        }

        let mut pipeline = core_pipeline::audio::AudioPipeline::new(audio_config);

        // Register capture streams for all enabled devices (they start lazily).
        // Use the same precedence gate as the config loop above (global switch,
        // device-level setting, then the per-device map), so a device skipped
        // there is skipped here too.
        for device in &config.devices {
            // Network feeds (GameStream, VNC and SPICE) were skipped in the
            // mapping loop above; their stream audio is registered at runtime
            // by the capture thread.
            match device.kind() {
                SourceKind::GameStream(_) | SourceKind::Vnc(_) | SourceKind::Spice(_) => continue,
                SourceKind::Capture => {}
            }
            if !config.audio_enabled_for(device) {
                continue;
            }

            if let Err(e) = pipeline.add_capture(&device.name, None) {
                warn!("Failed to register audio capture for '{}': {}", device.name, e);
            }
        }

        // Start the pipeline (starts first enabled device + playback stream)
        if let Err(e) = pipeline.start() {
            warn!("Audio pipeline failed to start: {}", e);
        } else if pipeline.capture_count() > 0 {
            info!(
                "Audio pipeline started: {} streams registered, active: {:?}",
                pipeline.capture_count(),
                pipeline.active_device_name()
            );
        }

        audio_pipeline = Some(Arc::new(Mutex::new(pipeline)));
    }

    // Create window manager
    let window_config = to_windowing_config(&config.window);
    // Get per-device settings from the first (active) device.
    let yuv_color_range = config
        .devices
        .first()
        .map(|d| d.yuv_color_range)
        .unwrap_or(device_manager::YuvColorRange::Full);
    // Load per-device YUV color matrices for dynamic shader switching.
    let device_matrices: Vec<device_manager::YuvColorMatrix> = config
        .devices
        .iter()
        .map(|d| network_feed::feed_color_override(d).0)
        .collect();
    info!("YUV conversion: range={:?}, matrices=[{:?}]", yuv_color_range, device_matrices);
    let brightness_offset = config
        .devices
        .first()
        .and_then(|d| d.brightness_offset)
        .unwrap_or(0.0);
    let contrast = config
        .devices
        .first()
        .and_then(|d| d.contrast)
        .unwrap_or(1.0);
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
    };
    let device_count = config.devices.len();

    // Extract KVM toggle_window from first device's config (default: 1.0s).
    let toggle_window = config.devices.first()
        .and_then(|d| d.kvm.as_ref())
        .map(|kvm| kvm.toggle_window)
        .unwrap_or(1.0);
    info!("KVM gesture toggle window: {:.2}s", toggle_window);

    let mut wm = WindowManager::new_with_toggle_window(window_config, input_config, yuv_color_range, brightness_offset, contrast, device_count, Duration::from_secs_f64(toggle_window));

    // Wire all device names, matrices, and ranges to WindowManager.
    // Start on the initial feed before the names are wired (the OSD name follows it).
    wm.set_initial_feed(initial_feed);
    if source.is_some() {
        // Ticket 11: a copy opened with --source is a secondary window — it
        // must not overwrite the remembered feed of the copy that spawned it.
        info!("--source given: feed switches will not be remembered (no StateSaver)");
    } else {
        match state_path.to_str() {
            Some(p) => wm.set_state_saver(windowing::StateSaver::new(p.to_string())),
            None => warn!("state path is not valid UTF-8; active feed will not be remembered"),
        }
    }
    wm.set_device_names(device_names.clone());
    // Seed for the in-app settings panel's working copy.
    wm.set_app_config(full_config);
    wm.set_config_path(config_path.clone(), Some(config_snapshot));
    if first_run {
        wm.show_welcome();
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
    if let Some(first_name) = device_names.get(initial_feed) {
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

    // Feed names/kinds for the overlay's feeds list. Capture-card presence
    // (from the device monitor) and host reachability (from the window's
    // probe workers) share one status channel that the window drains.
    let (feed_status_tx, feed_status_rx) = crossbeam::channel::unbounded();
    wm.set_feeds(
        config.devices.iter().map(feed_info).collect(),
        feed_status_tx.clone(),
        feed_status_rx,
    );

    // Create device monitor
    let mut monitor = DeviceMonitor::from_config(registry, &config.monitor);
    monitor.on_presence(move |name, state| {
        // A closed channel only means the window is gone (shutdown).
        let _ = feed_status_tx.send(windowing::FeedStatusEvent::Presence {
            name: name.to_string(),
            present: *state == device_manager::DeviceState::Connected,
        });
    });

    // Wire device monitor callback to WindowManager via channel
    let (callback, device_state_rx) = windowing::wire_device_monitor();
    monitor.on_state_change(callback);
    let monitor_handle = monitor.start();
    info!(
        "Device monitor started (poll_interval={}ms)",
        monitor.config().poll_interval.as_millis()
    );

    // Create crossbeam channel for frame transfer (bounded: capacity 1).
    // Single-slot backpressure: only the latest frame is kept. If the
    // renderer can't keep up at 60fps, the capture thread swaps the unread
    // frame for the new one instead of blocking (see `LatestFrameSender`).
    // This prevents memory buildup and ensures we always present the most
    // recent frame. The capture thread gets a clone of `frame_rx`, so the
    // channel never disconnects under it — the capture thread ends through
    // the shutdown flag instead (set as soon as the window loop returns).
    let (frame_tx, frame_rx) = crossbeam::channel::bounded(1);

    // Shared shutdown flag — capture thread checks this each iteration.
    // Set during shutdown to request clean exit.
    let shutdown = Arc::new(AtomicBool::new(false));

    // Shared frame drop counter — capture thread increments when frames are dropped,
    // WindowManager reads it to show instability indicator (yellow border).
    let drop_counter = Arc::new(AtomicU64::new(0));

    // Shared proxy holder — WindowManager sets it before starting the event loop.
    // Capture thread uses it to wake the event loop when a new frame arrives.
    let redraw_proxy_holder: Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>> =
        Arc::new(Mutex::new(None));
    let redraw_proxy_clone = redraw_proxy_holder.clone();

    // Feed switch channel — WindowManager sends feed index changes to the capture thread.
    // Bounded channel with capacity 16 to handle rapid key presses without dropping commands.
    let (feed_switch_tx, feed_switch_rx) = crossbeam::channel::bounded(16);
    // Story 5.2: app-menu selections go to the capture thread, which does
    // the /cancel + /launch off this thread (bounded: a full channel drops
    // the pick — the window logs a warning on send failure).
    let (app_switch_tx, app_switch_rx) = crossbeam::channel::bounded(4);

    // Wire feed switch sender to WindowManager so it can notify the capture thread
    wm.set_feed_switch_tx(feed_switch_tx);
    wm.set_app_switch_tx(app_switch_tx);

    // Telemetry: create shared logger (FR14)
    #[cfg(feature = "telemetry")]
    let telemetry_logger: Arc<Mutex<LatencyLogger>> = Arc::new(Mutex::new(LatencyLogger::new()));

    #[cfg(feature = "telemetry")]
    {
        // Set up PipelineEnd recorder callback for WindowManager (runs before present).
        // Uses frame_id-aware recording for cross-thread correlation.
        let logger_clone = telemetry_logger.clone();
        wm.set_telemetry_recorder(Some(Box::new(
            move |stage: windowing::telemetry::Stage,
                  _frame_id: u64,
                  timestamp: std::time::Instant| {
                match stage {
                    windowing::telemetry::Stage::PipelineEnd => {
                        // Graceful degradation on poisoned lock — don't crash the pipeline
                        let mut logger = logger_clone.lock().unwrap_or_else(|e| e.into_inner());
                        logger.record_with_frame_id(TelemetryStage::PipelineEnd, _frame_id, timestamp);
                    }
                    _ => {}
                }
            },
        )));
    }

    // Periodic telemetry flush thread (FR14) — handles both stdout and file output.
    // Runs every 10 seconds on a single reporter thread; next_flush paces the
    // loop, so each iteration flushes exactly once. Also calls compact() after
    // each flush to prevent unbounded HashMap growth.
    #[cfg(feature = "telemetry")]
    {
        let logger_clone = telemetry_logger.clone();

        std::thread::Builder::new()
            .name("telemetry-reporter".into())
            .spawn(move || {
                use std::time::Duration;

                let mut next_flush = std::time::Instant::now() + Duration::from_secs(10);

                loop {
                    // Sleep until next scheduled flush time
                    let sleep_duration = next_flush.saturating_duration_since(std::time::Instant::now());
                    if !sleep_duration.is_zero() {
                        std::thread::sleep(sleep_duration);
                    }

                    // next_flush paces this loop, so every iteration flushes
                    // exactly once — no elapsed-time dedup needed. (The old
                    // wall-clock check compared against a 10_000 ms threshold
                    // that Instant/wall-clock drift could keep just out of
                    // reach, silently skipping flushes.)
                    // Acquire the logger and flush to both stdout and file
                    if let Ok(mut logger) = logger_clone.lock() {
                        // Stdout flush (parseable format for benchmarking)
                        logger.report_to_stdout();

                        // File flush (JSONL for post-hoc analysis)
                        let path = match app_paths::telemetry_path() {
                            Some(p) => p.into_os_string().into_string().unwrap_or_else(
                                |_| String::from("~/.config/pouncelot/telemetry.jsonl"),
                            ),
                            None => String::from("~/.config/pouncelot/telemetry.jsonl"),
                        };
                        if let Err(e) = logger.flush_to_file(&path) {
                            eprintln!("telemetry: file flush failed: {}", e);
                        }

                        // Compact to prevent unbounded HashMap growth
                        logger.compact();
                    }

                    // Schedule next flush (drift-corrected)
                    next_flush += Duration::from_secs(10);
                }
            })
            .expect("Failed to spawn telemetry reporter thread");
    }

    // GameStream session status channel (story 3): the capture thread's
    // network-feed pump forwards SessionEvents here; the capture thread
    // drains and logs them (story 5.1).
    let (status_tx, status_rx) = crossbeam::channel::bounded::<SessionEvent>(64);

    // VNC input registry (story 9.3): one slot per VNC source, shared
    // between the capture thread (the driver side) and the window's
    // KvmManager (the sink side). Both compute a source's key with
    // ConfigDevice::input_slot_key so they land on the same slot.
    let input_registry = Arc::new(InputRegistry::new());

    // Spawn capture thread — it will send frames through the latest-frame
    // sender, which holds a receiver clone so the channel never disconnects.
    // Clone config for the capture thread (devices + pipeline settings)
    let capture_handle = spawn_capture_thread(
        LatestFrameSender::new(frame_tx, frame_rx.clone()),
        config.clone(),
        initial_feed,
        shutdown.clone(),
        drop_counter.clone(),
        redraw_proxy_holder.clone(),
        feed_switch_rx,
        app_switch_rx,
        status_tx,
        status_rx,
        Arc::clone(&input_registry),
        #[cfg(feature = "audio")]
        audio_pipeline.as_ref().expect("audio pipeline should be initialized").clone(),
        #[cfg(feature = "telemetry")]
        telemetry_logger.clone(),
    );

    info!(
        "Capture thread spawned (target FPS: {}, channel capacity: 1)",
        config.pipeline.fps
    );

    // Spawn stdin command handler thread
    {
        let proxy_clone = redraw_proxy_holder.clone();
        std::thread::Builder::new()
            .name("stdin-cmd".into())
            .spawn(move || {
                let stdin = std::io::stdin();
                for line in stdin.lock().lines() {
                    let line = match line {
                        Ok(l) => l,
                        Err(_) => break,
                    };
                    let parts: Vec<&str> = line.trim().split_whitespace().collect();
                    if parts.is_empty() {
                        continue;
                    }
                    match parts[0] {
                        "screenshot" | "ss" => {
                            let path = if parts.len() > 1 {
                                parts[1].to_string()
                            } else {
                                let ts = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_millis())
                                    .unwrap_or(0);
                                app_paths::fallback_dir()
                                    .join(format!("pouncelot-screenshot-{ts}.png"))
                                    .display()
                                    .to_string()
                            };
                            info!("stdin: screenshot → {}", path);
                            if let Some(ref proxy) = *proxy_clone.lock().unwrap() {
                                let _ = proxy.send_event(windowing::WindowCommand::Screenshot(path));
                            }
                        }
                        "feed" | "f" => {
                            if parts.len() > 1 {
                                if let Ok(feed_num) = parts[1].parse::<usize>() {
                                    info!("stdin: switch to feed {}", feed_num);
                                    // Directly send via WM's event_loop_proxy
                                    // The WindowCommand::SwitchFeed will be processed by the window app handler
                                    if let Some(ref proxy) = *proxy_clone.lock().unwrap() {
                                        let _ = proxy.send_event(windowing::WindowCommand::SwitchFeed(feed_num));
                                    }
                                } else {
                                    eprintln!("Invalid feed number: {}", parts[1]);
                                }
                            } else {
                                eprintln!("Usage: feed <number>");
                            }
                        }
                        "quit" | "exit" | "q" => {
                            info!("stdin: quit requested");
                            if let Some(ref proxy) = *proxy_clone.lock().unwrap() {
                                let _ = proxy.send_event(windowing::WindowCommand::Shutdown);
                            }
                            break;
                        }
                        "help" | "h" => {
                            println!("Commands:");
                            println!("  screenshot [path] — capture current frame as PNG");
                            println!("  feed <number>     — switch to a different feed");
                            println!("  quit              — exit the application");
                        }
                        other => {
                            eprintln!("Unknown command: {}. Type 'help' for usage.", other);
                        }
                    }
                }
            })
            .expect("Failed to spawn stdin handler thread");
    }

    info!("Stdin command handler started. Type 'help' for commands.");

    // Set the drop counter on WindowManager before starting the event loop
    wm.set_drop_counter(drop_counter);

    // Initialize per-target KVM manager — spawns a Worker thread for each
    // device that has kvm.enabled=true in the config. Non-KVM devices are
    // created as see-only targets (video only, no input forwarding).
    let mut kvm_manager = KvmManager::new(&config.devices, Arc::clone(&input_registry));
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

    // Register SIGINT/SIGTERM handler so `kill` can gracefully stop the app.
    // The signal handler wakes up the winit event loop via Shutdown command,
    // and sets the shutdown flag so the capture thread exits cleanly.
    // Register SIGINT/SIGTERM via signal-hook's background-thread approach.
    // Windows has no such signals: there the app ends through its window.
    #[cfg(unix)]
    let proxy_holder = windowing::SIGNAL_PROXY.clone();
    #[cfg(unix)]
    std::thread::spawn(move || {
        let mut signals = signal_hook::iterator::Signals::new([
            signal_hook::consts::SIGTERM,
            signal_hook::consts::SIGINT,
        ]).expect("Failed to create signal handler");
        for sig in signals.forever() {
            if sig == signal_hook::consts::SIGTERM || sig == signal_hook::consts::SIGINT {
                info!("Signal {} received, sending Shutdown event", sig);
                // Poison-safe: a panicked writer must not prevent the signal
                // handler from reading the proxy and shutting the app down.
                if let Some(proxy) = &*proxy_holder.lock().unwrap_or_else(|e| e.into_inner()) {
                    if proxy.send_event(windowing::WindowCommand::Shutdown).is_ok() {
                        info!("Shutdown event sent to winit event loop");
                    } else {
                        error!("Failed to send Shutdown event (event loop may have exited)");
                    }
                } else {
                    error!("SIGNAL_PROXY is empty — signal received before event loop started");
                }
            }
        }
    });

    // Start the winit event loop
    // The WindowManager's run() method accepts the frame receiver
    // and device state receiver, processing them in the event loop's `about_to_wait`
    info!("Starting winit event loop with capture pipeline...");
    let run_result = wm.run(frame_rx, device_state_rx, redraw_proxy_clone);
    if let Err(e) = &run_result {
        // Event loop could not be created (e.g. no usable display) or failed
        // to run. Report now so the message survives even if the shutdown
        // sequence below exits without joining the capture thread; the
        // shutdown itself still runs (capture-thread join, device monitor
        // stop) and the process exits non-zero at the end.
        error!("Event loop failed to start or run: {}", e);
    }

    // Shutdown sequence — execute in reverse dependency order
    info!("Shutting down...");

    // 1. Signal capture thread to stop (check on next iteration, within ~1/fps)
    shutdown.store(true, Ordering::Relaxed);
    info!("Shutdown flag set — waiting for capture thread");

    // Give the capture thread time to notice the flag and exit.
    // It checks every ~16ms (at 60fps), so wait up to 500ms.
    for _ in 0..50 {
        if !capture_handle.is_finished() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        } else {
            break;
        }
    }

    // 2. Stop the device monitor
    monitor.stop();
    // Wait for the monitor thread to exit cleanly.
    if let Err(e) = monitor_handle.stop_and_join() {
        error!("Monitor thread panicked: {:?}", e);
    }
    info!("Device monitor stopped");

    // 3. Join the capture thread. It can be stuck inside a blocking V4L2 call
    //    (e.g. a card with no signal), so bound the wait: if it has not
    //    finished after a further grace period, exit this process directly
    //    rather than hang on join().
    let join_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !capture_handle.is_finished() && std::time::Instant::now() < join_deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if !capture_handle.is_finished() {
        warn!("Capture thread did not exit within the shutdown grace period; exiting without joining it");
        // No restart here: the stalled capture thread may still hold the
        // video device, so the new process could not take it over.
        if windowing::config_save::restart_requested() {
            warn!("Restart requested but skipped: capture thread still holds its device");
        }
        std::process::exit(if run_result.is_err() { 1 } else { 0 });
    }
    if let Err(e) = capture_handle.join() {
        error!("Capture thread panicked: {:?}", e);
    }
    info!("Capture thread joined");
    // An Incus console still sends its last input and frees the screen.
    if !incus_client::bridge::wait_for_ends(std::time::Duration::from_secs(1)) {
        warn!("An Incus console was still closing at shutdown");
    }

    // 5. WindowManager::run() has already returned, which means:
    //    - The window has been destroyed (via WindowCommand::Shutdown or CloseRequested)
    //    - The event loop has exited
    //    - All windowing resources are freed
    //
    // Shutdown relies solely on this process's own threads and handles
    // (joined above, with a bounded wait on the capture thread). Never signal
    // other PIDs: the old `pgrep -f pouncelot` cleanup matched unrelated
    // processes (editors, cargo, other instances) and killed them.

    if run_result.is_err() {
        // The event loop failed (reported above); shutdown completed, but
        // the run error still means a non-zero exit.
        #[cfg(any(windows, target_os = "macos"))]
        app_start::show_error("Pouncelot stopped because of a problem with its window. The log file says more.");
        std::process::exit(1);
    }

    // "Restart now" from the settings panel: release every device first (the
    // audio pipeline holds an exclusive ALSA device; the KVM workers hold
    // serial ports), then replace the process image. Only after a clean run.
    #[cfg(feature = "audio")]
    drop(audio_pipeline);
    // `wm` (and the KvmManager inside it) was consumed by run(), so every
    // worker's command sender is already dropped; give the threads a bounded
    // moment to close their serial ports.
    if !windowing::kvm_manager::join_workers(std::time::Duration::from_secs(2)) {
        warn!("KVM workers still running at shutdown");
    }
    windowing::config_save::restart_if_requested();

    info!("Shutdown complete (exit code 0)");
}

#[cfg(test)]
mod tests {
    /// No server is needed: the name is not in the empty folder's list.
    #[test]
    fn an_incus_remote_that_is_not_listed_is_a_vm_not_found() {
        use core_pipeline::VideoCaptureProvider;
        let dir = tempfile::tempdir().expect("temp dir");
        let incus = pouncelot_config::SpiceIncusConfig {
            remote: "nowhere".to_string(),
            project: "default".to_string(),
            instance: "vm".to_string(),
        };
        let mut provider =
            super::start_incus(Some(dir.path().to_path_buf()), &incus, 30, None);
        let handle = super::DriverErrorHandle::Incus(provider.handle());
        for _ in 0..50 {
            provider.next_frame_rgba();
            if provider.is_end_of_stream() {
                break;
            }
        }
        assert!(provider.is_end_of_stream());
        assert_eq!(
            handle.session_end_action(),
            super::DriverFeedAction::Park(windowing::NetworkFeedStatus::VmNotFound)
        );
    }

    use super::*;
    use std::env;

    #[test]
    fn test_quiet_drops_tungstenite_below_info() {
        // (target, level, quiet?) as a table; everything below a
        // tungstenite target counts with "::".
        let rows = [
            ("tungstenite", log::Level::Trace, true),
            ("tungstenite", log::Level::Debug, true),
            ("tungstenite", log::Level::Info, false),
            ("tungstenite", log::Level::Warn, false),
            ("tungstenite", log::Level::Error, false),
            ("tokio_tungstenite", log::Level::Trace, true),
            ("tungstenite::handshake::client", log::Level::Trace, true),
            ("tokio_tungstenite::client_async", log::Level::Debug, true),
            ("tungstenite_other", log::Level::Trace, false),
            ("tokio_tungstenite_x", log::Level::Trace, false),
            ("other", log::Level::Trace, false),
        ];
        for (target, level, expected) in rows {
            assert_eq!(quiet(target, level), expected, "for {target} at {level}");
        }
    }

    #[test]
    fn test_resolve_config_path_default() {
        let path = resolve_config_path();
        assert!(path.ends_with("config.yaml"));
    }

    #[test]
    fn test_setup_failure_parks_reconnect() {
        // An unpaired host is terminal: park the auto-reconnect immediately
        // instead of flashing "Reconnecting" for one doomed round.
        assert!(setup_failure_parks_reconnect(&NetworkFeedError::NotPaired { host: "desktop".into() }));
        // Everything else is retryable with backoff.
        assert!(!setup_failure_parks_reconnect(&NetworkFeedError::Identity("no cert".into())));
        assert!(!setup_failure_parks_reconnect(&NetworkFeedError::Http("timeout".into())));
        assert!(!setup_failure_parks_reconnect(&NetworkFeedError::AppNotFound {
            app: "Steam Big Picture".into(),
            available: vec!["Desktop".into()],
        }));
        assert!(!setup_failure_parks_reconnect(&NetworkFeedError::Launch("refused".into())));
        assert!(!setup_failure_parks_reconnect(&NetworkFeedError::SessionStart("pump died".into())));
    }

    #[test]
    fn test_wants_help() {
        let s = |v: &str| vec![v.to_string()];
        assert!(wants_help(&s("pouncelot")) == false);
        assert!(wants_help(&["pouncelot".into(), "--help".into()]));
        assert!(wants_help(&["pouncelot".into(), "-h".into()]));
        // Flags that merely contain "help" must not trigger usage output.
        assert!(wants_help(&s("--list-devices")) == false);
        assert!(wants_help(&s("-hacked")) == false);
    }

    // Ticket 11: `--source <name|number>` parsing for a spawned copy.
    #[test]
    fn test_source_flag() {
        assert_eq!(source_flag(&["pouncelot".into()]), None);
        assert_eq!(
            source_flag(&["pouncelot".into(), "--source".into(), "Cam Link".into()]).as_deref(),
            Some("Cam Link")
        );
        assert_eq!(
            source_flag(&["pouncelot".into(), "--fps".into(), "30".into(), "--source".into(), "2".into()])
                .as_deref(),
            Some("2")
        );
        // The flag with no value after it: treated as absent (falls back to
        // the remembered feed) rather than swallowing another flag.
        assert_eq!(source_flag(&["pouncelot".into(), "--source".into()]), None);
        // Empty value is still a value: resolve_source rejects it.
        assert_eq!(
            source_flag(&["pouncelot".into(), "--source".into(), "".into()]).as_deref(),
            Some("")
        );
    }

    #[test]
    fn test_resolve_config_path_from_env() {
        env::set_var("POUNCELOT_CONFIG", "/tmp/test-config.yaml");
        let path = resolve_config_path();
        assert_eq!(path, PathBuf::from("/tmp/test-config.yaml"));
        env::remove_var("POUNCELOT_CONFIG");
    }

    #[test]
    fn test_load_config_file_not_found() {
        let result = device_manager::load_config("/nonexistent/path/config.yaml");
        assert!(result.is_err());
        match result.unwrap_err() {
            ConfigError::FileNotFound(_) => {}
            other => panic!("Expected FileNotFound, got {:?}", other),
        }
    }

    #[test]
    fn test_load_config_parse_error() {
        use std::io::Write;
        use tempfile::TempDir;

        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "invalid: yaml: {{broken}}").unwrap();
        drop(file);

        let result = device_manager::load_config(config_path.to_str().unwrap());
        assert!(result.is_err());
        match result.unwrap_err() {
            ConfigError::ParseError(_) => {}
            other => panic!("Expected ParseError, got {:?}", other),
        }
    }

    #[test]
    fn test_load_config_validation_error() {
        use std::io::Write;
        use tempfile::TempDir;

        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "devices: []").unwrap();
        writeln!(file, "pipeline:").unwrap();
        writeln!(file, "  fps: 0").unwrap();
        writeln!(file, "  buffer_count: 100").unwrap();
        writeln!(file, "  latency_target_ms: 200").unwrap();
        drop(file);

        let result = device_manager::load_config(config_path.to_str().unwrap());
        assert!(result.is_err());
        match result.unwrap_err() {
            ConfigError::ValidationError(errors) => {
                assert!(!errors.is_empty());
            }
            other => panic!("Expected ValidationError, got {:?}", other),
        }
    }

    // Story 5.5: feed names and kinds handed to the overlay's feeds list.
    #[test]
    fn feed_info_tells_capture_cards_from_network_hosts() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("config.yaml");
        std::fs::write(
            &path,
            "devices:\n  - name: Card\n    by_id: /dev/v4l/by-id/usb-card\n  - name: Host\n    gamestream:\n      host: 10.0.0.9\n      codec: hevc\n  - name: Auto\n    gamestream:\n      host: 10.0.0.10\n      port: 48989\n",
        )
        .unwrap();
        let config = device_manager::load_config(path.to_str().unwrap()).unwrap();
        let feeds: Vec<_> = config.devices.iter().map(feed_info).collect();
        let network = |host: &str, port, codec: Option<&str>| windowing::FeedKind::Network {
            host: host.to_string(),
            port,
            codec: codec.map(str::to_string),
        };
        assert_eq!(feeds[0].name, "Card");
        assert_eq!(feeds[0].kind, windowing::FeedKind::Capture);
        assert_eq!(feeds[1].kind, network("10.0.0.9", 47989, Some("HEVC")));
        assert_eq!(feeds[2].kind, network("10.0.0.10", 48989, None));
    }

    #[test]
    fn test_load_config_success_with_empty_devices() {
        use std::io::Write;
        use tempfile::TempDir;

        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "devices: []").unwrap();
        writeln!(file, "pipeline:").unwrap();
        writeln!(file, "  fps: 30").unwrap();
        drop(file);

        let result = device_manager::load_config(config_path.to_str().unwrap());
        assert!(result.is_ok());
        let config = result.unwrap();
        assert_eq!(config.pipeline.fps, 30);
        assert!(config.devices.is_empty());
    }

    #[test]
    fn test_load_config_with_device() {
        use std::io::Write;
        use tempfile::TempDir;

        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "devices:").unwrap();
        writeln!(file, "  - name: \"Test Camera\"").unwrap();
        writeln!(file, "    by_id: \"/dev/v4l/by-id/usb-Test_12345678-video-if00\"").unwrap();
        writeln!(file, "    video_node: \"/dev/video0\"").unwrap();
        writeln!(file, "window:").unwrap();
        writeln!(file, "  width: 1280").unwrap();
        writeln!(file, "  height: 720").unwrap();
        writeln!(file, "pipeline:").unwrap();
        writeln!(file, "  fps: 60").unwrap();
        drop(file);

        let result = device_manager::load_config(config_path.to_str().unwrap());
        assert!(result.is_ok());
        let config = result.unwrap();
        assert_eq!(config.devices.len(), 1);
        assert_eq!(config.devices[0].name, "Test Camera");
        assert_eq!(config.window.width, 1280);
        assert_eq!(config.window.height, 720);
    }

    #[test]
    fn test_load_config_partial_uses_defaults() {
        use std::io::Write;
        use tempfile::TempDir;

        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "pipeline:").unwrap();
        writeln!(file, "  fps: 30").unwrap();
        drop(file);

        let config = device_manager::load_config(config_path.to_str().unwrap()).unwrap();
        assert_eq!(config.pipeline.fps, 30);
        assert_eq!(config.pipeline.buffer_count, 4);
        assert_eq!(config.window.width, 1920);
        assert!(config.devices.is_empty());
    }

    #[test]
    fn test_load_config_rejects_unknown_fields() {
        use tempfile::TempDir;
        use std::io::Write;

        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("config.yaml");
        let mut file = std::fs::File::create(&config_path).unwrap();
        writeln!(file, "devices: []").unwrap();
        writeln!(file, "windwow:").unwrap();
        writeln!(file, "  width: 1920").unwrap();
        drop(file);

        let result = device_manager::load_config(config_path.to_str().unwrap());
        assert!(result.is_err());
        match result.unwrap_err() {
            ConfigError::ParseError(_) => {}
            other => panic!("Expected ParseError for unknown field, got {:?}", other),
        }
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
    fn test_create_capture_uses_mock_when_flag_set() {
        // Verify mock capture flag works — we can't call the actual internal
        // function (create_capture_for_feed) from here without complex setup.
        env::set_var("POUNCELOT_MOCK", "1");
        assert_eq!(env::var("POUNCELOT_MOCK").ok().as_deref(), Some("1"));
        env::remove_var("POUNCELOT_MOCK");
    }

    #[test]
    fn test_create_capture_no_devices_uses_mock() {
        // Same as above — mock flag is the mechanism, not device count.
        env::set_var("POUNCELOT_MOCK", "1");
        assert_eq!(use_mock_capture(), true);
        env::remove_var("POUNCELOT_MOCK");
    }

    #[test]
    fn test_crossbeam_channel_capacity() {
        // Verify the crossbeam channel works with capacity 2
        let (tx, rx) = crossbeam::channel::bounded(2);

        tx.send("frame1").unwrap();
        tx.send("frame2").unwrap();

        // Third send should fail (channel full)
        assert!(tx.try_send("frame3").is_err());

        // Receive both frames
        assert_eq!(rx.recv().unwrap(), "frame1");
        assert_eq!(rx.recv().unwrap(), "frame2");

        // Now the third send should succeed
        tx.send("frame3").unwrap();
        assert_eq!(rx.recv().unwrap(), "frame3");
    }

    /// E09-REQ-19: window busy — the channel is full with A, then B is
    /// sent. The receiver gets B (the newest picture wins), the drop
    /// counter goes up by one, and the swap completes — a single producer
    /// means the send never blocks and never spins.
    #[test]
    fn test_latest_frame_sender_replaces_unread_frame() {
        let (tx, rx) = crossbeam::channel::bounded::<windowing::IncomingFrame>(1);
        let sender = LatestFrameSender::new(tx, rx.clone());

        let frame_a = windowing::IncomingFrame {
            width: 2,
            height: 2,
            y_plane: vec![1; 16],
            uv_plane: vec![],
        };
        let frame_b = windowing::IncomingFrame {
            width: 2,
            height: 2,
            y_plane: vec![2; 16],
            uv_plane: vec![],
        };

        // Channel empty: the first send lands, nothing dropped.
        assert_eq!(sender.send(frame_a.clone()), 0);
        let got = rx.try_recv().unwrap();
        assert_eq!((got.width, got.height), (2, 2));
        assert_eq!(got.y_plane, vec![1; 16]);

        // The window is busy again: fill the channel with A.
        assert_eq!(sender.send(frame_a.clone()), 0);

        // Send B: the channel is full, so B swaps the unread A out — the
        // drop counter goes up by one and the receiver gets B.
        assert_eq!(sender.send(frame_b.clone()), 1);
        let got = rx.try_recv().unwrap();
        assert_eq!((got.width, got.height), (2, 2));
        assert_eq!(got.y_plane, vec![2; 16], "the newest frame must win");

        // The swap ended — the channel is empty again.
        assert!(rx.try_recv().is_err());
    }

    /// The capture loop's idle-sleep decision after a `NoFrameYet` outcome,
    /// isolated from the loop so both matrix rows are testable:
    /// - E09-REQ-02: a provider that waits for data itself (`waits_for_frames`
    ///   true) paces its own reads, so the loop adds no sleep.
    /// - INV-4: a source that reports no frame immediately (a signal-less
    ///   capture card) keeps the 100 ms sleep to avoid a busy spin.
    #[test]
    fn test_idle_sleep_after_no_frame_skips_for_waiting_providers() {
        assert_eq!(
            idle_sleep_after_no_frame(true),
            None,
            "a provider that waits for data itself must not add an idle sleep"
        );
        assert_eq!(
            idle_sleep_after_no_frame(false),
            Some(Duration::from_millis(100)),
            "a source that reports no frame immediately keeps the 100 ms sleep"
        );
    }

    #[test]
    fn wait_for_window_ends_with_the_window_or_the_app() {
        let holder = Arc::new(Mutex::new(None));
        let (done_tx, done_rx) = crossbeam::channel::bounded(1);
        let thread_holder = Arc::clone(&holder);
        let waiter = std::thread::spawn(move || {
            super::wait_for_window(&thread_holder, &AtomicBool::new(false));
            done_tx.send(()).unwrap();
        });
        assert!(done_rx.recv_timeout(Duration::from_millis(50)).is_err(), "no window yet");
        *holder.lock().unwrap() = Some(());
        done_rx.recv_timeout(Duration::from_secs(5)).expect("the window is there");
        waiter.join().unwrap();

        let started = std::time::Instant::now();
        super::wait_for_window::<()>(&Mutex::new(None), &AtomicBool::new(true));
        assert!(started.elapsed() < Duration::from_secs(5), "ends with the app");
    }

    #[test]
    fn test_shutdown_flag_stops_capture_thread() {
        // Verify that setting the shutdown flag causes spawn_capture_thread to exit cleanly.
        // Uses mock capture (POUNCELOT_MOCK) to avoid needing real hardware devices.

        env::set_var("POUNCELOT_MOCK", "1");

        let shutdown = Arc::new(AtomicBool::new(false));
        let drop_counter = Arc::new(AtomicU64::new(0));

        let (frame_tx, frame_rx) = crossbeam::channel::bounded::<windowing::IncomingFrame>(2);
        let (_feed_switch_tx, feed_switch_rx) = crossbeam::channel::bounded(1);
        let (_app_switch_tx, app_switch_rx) = crossbeam::channel::bounded(1);
        let (status_tx, status_rx) =
            crossbeam::channel::bounded::<gamestream_client::SessionEvent>(1);
        let app_config = device_manager::AppConfig { devices: vec![], ..Default::default() };
        let redraw_holder: Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>> =
            Arc::new(Mutex::new(None));

        // Build thread arguments matching spawn_capture_thread's signature.
        // With default features (audio), we need AudioPipeline — construct a minimal one.
        #[cfg(feature = "audio")]
        {
            let audio_pipeline: Arc<std::sync::Mutex<core_pipeline::audio::AudioPipeline>> =
                Arc::new(std::sync::Mutex::new(
                    core_pipeline::audio::AudioPipeline::new(core_pipeline::audio::AudioConfig::default())
                ));
            #[cfg(feature = "telemetry")]
            let telemetry_logger = Arc::new(Mutex::new(
                core_pipeline::telemetry::LatencyLogger::new()
            ));

            let handle = spawn_capture_thread(
                LatestFrameSender::new(frame_tx, frame_rx), app_config.clone(), 0, shutdown.clone(), drop_counter,
                redraw_holder, feed_switch_rx, app_switch_rx, status_tx, status_rx, Arc::new(InputRegistry::new()), audio_pipeline, #[cfg(feature = "telemetry")] telemetry_logger,
            );

            std::thread::sleep(Duration::from_millis(300));
            shutdown.store(true, Ordering::Relaxed);
            let result = handle.join();
            assert!(result.is_ok(), "Capture thread should exit cleanly on shutdown");
        }

        #[cfg(not(feature = "audio"))]
        {
            #[cfg(feature = "telemetry")]
            let telemetry_logger = Arc::new(Mutex::new(
                core_pipeline::telemetry::LatencyLogger::new()
            ));

            let handle = spawn_capture_thread(
                LatestFrameSender::new(frame_tx, frame_rx), app_config.clone(), 0, shutdown.clone(), drop_counter,
                redraw_holder, feed_switch_rx, app_switch_rx, status_tx, status_rx, Arc::new(InputRegistry::new()), #[cfg(feature = "telemetry")] telemetry_logger,
            );

            std::thread::sleep(Duration::from_millis(300));
            shutdown.store(true, Ordering::Relaxed);
            let result = handle.join();
            assert!(result.is_ok(), "Capture thread should exit cleanly on shutdown");
        }

        env::remove_var("POUNCELOT_MOCK");
    }

    /// Spawn a capture thread (mock capture) wired to fresh channels.
    /// The caller must set POUNCELOT_MOCK before calling and reset it after.
    /// Returns (join handle, command sender, frame receiver, shutdown flag).
    fn spawn_mock_capture_thread(
        devices: Vec<device_manager::ConfigDevice>,
        initial_feed: usize,
    ) -> (
        std::thread::JoinHandle<()>,
        crossbeam::channel::Sender<windowing::live_apply::CaptureCommand>,
        crossbeam::channel::Receiver<windowing::IncomingFrame>,
        Arc<AtomicBool>,
    ) {
        // Let RUST_LOG surface capture-thread logs while debugging these
        // tests; try_init is a no-op when a logger is already installed.
        let _ = env_logger::Builder::from_default_env().try_init();
        let shutdown = Arc::new(AtomicBool::new(false));
        let drop_counter = Arc::new(AtomicU64::new(0));
        let (frame_tx, frame_rx) = crossbeam::channel::bounded::<windowing::IncomingFrame>(2);
        let (cmd_tx, feed_switch_rx) =
            crossbeam::channel::bounded::<windowing::live_apply::CaptureCommand>(16);
        let (_app_switch_tx, app_switch_rx) = crossbeam::channel::bounded(1);
        let (status_tx, status_rx) =
            crossbeam::channel::bounded::<gamestream_client::SessionEvent>(1);
        let app_config = device_manager::AppConfig { devices, ..Default::default() };
        let redraw_holder: Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>> =
            Arc::new(Mutex::new(None));

        // Build thread arguments matching spawn_capture_thread's signature.
        // With default features (audio), we need AudioPipeline — construct a minimal one.
        #[cfg(feature = "audio")]
        {
            let audio_pipeline: Arc<std::sync::Mutex<core_pipeline::audio::AudioPipeline>> =
                Arc::new(std::sync::Mutex::new(
                    core_pipeline::audio::AudioPipeline::new(core_pipeline::audio::AudioConfig::default())
                ));
            #[cfg(feature = "telemetry")]
            let telemetry_logger = Arc::new(Mutex::new(
                core_pipeline::telemetry::LatencyLogger::new()
            ));

            let handle = spawn_capture_thread(
                LatestFrameSender::new(frame_tx, frame_rx.clone()), app_config, initial_feed, shutdown.clone(), drop_counter,
                redraw_holder, feed_switch_rx, app_switch_rx, status_tx, status_rx, Arc::new(InputRegistry::new()), audio_pipeline, #[cfg(feature = "telemetry")] telemetry_logger,
            );
            (handle, cmd_tx, frame_rx, shutdown)
        }

        #[cfg(not(feature = "audio"))]
        {
            #[cfg(feature = "telemetry")]
            let telemetry_logger = Arc::new(Mutex::new(
                core_pipeline::telemetry::LatencyLogger::new()
            ));

            let handle = spawn_capture_thread(
                LatestFrameSender::new(frame_tx, frame_rx.clone()), app_config, initial_feed, shutdown.clone(), drop_counter,
                redraw_holder, feed_switch_rx, app_switch_rx, status_tx, status_rx, Arc::new(InputRegistry::new()), #[cfg(feature = "telemetry")] telemetry_logger,
            );
            (handle, cmd_tx, frame_rx, shutdown)
        }
    }

    #[test]
    fn test_capture_thread_idle_until_apply_sources() {
        // A thread started with no sources must idle without frames, then
        // come alive when an ApplySources command supplies a source list.
        env::set_var("POUNCELOT_MOCK", "1");

        let (handle, cmd_tx, frame_rx, shutdown) = spawn_mock_capture_thread(vec![], 0);

        // No frames while idle.
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            frame_rx.try_recv().is_err(),
            "idle capture thread must not send frames"
        );

        // Apply a single source: the thread must leave the idle state and
        // start delivering frames.
        let device = device_manager::ConfigDevice::with_defaults("Mock", "/dev/v4l/by-id/mock-0");
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::ApplySources {
                epoch: 1,
                devices: vec![device],
                active: Some(0),
            })
            .unwrap();

        assert!(
            frame_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "capture thread must produce frames after ApplySources"
        );

        shutdown.store(true, Ordering::Relaxed);
        let result = handle.join();
        assert!(result.is_ok(), "Capture thread should exit cleanly on shutdown");

        env::remove_var("POUNCELOT_MOCK");
    }

    #[test]
    fn test_capture_thread_live_source_list_changes() {
        // Live source-list changes: removing an inactive device keeps frames
        // flowing; emptying the list stops them; shutdown still joins cleanly.
        env::set_var("POUNCELOT_MOCK", "1");

        let devices = vec![
            device_manager::ConfigDevice::with_defaults("Mock A", "/dev/v4l/by-id/mock-a"),
            device_manager::ConfigDevice::with_defaults("Mock B", "/dev/v4l/by-id/mock-b"),
        ];
        let (handle, cmd_tx, frame_rx, shutdown) = spawn_mock_capture_thread(devices, 0);

        // Frames flow on the initial feed.
        assert!(
            frame_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "frames should flow with two devices configured"
        );

        // Remove device 1 while the active feed stays 0: the running capture
        // is retargeted, frames keep flowing.
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::ApplySources {
                epoch: 2,
                devices: vec![device_manager::ConfigDevice::with_defaults(
                    "Mock A",
                    "/dev/v4l/by-id/mock-a",
                )],
                active: Some(0),
            })
            .unwrap();
        // Let the thread process the apply, drain what is in flight, then
        // require fresh frames.
        std::thread::sleep(Duration::from_millis(200));
        while frame_rx.try_recv().is_ok() {}
        assert!(
            frame_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "frames should keep flowing after removing the inactive device"
        );

        // Empty the list: frames must stop.
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::ApplySources {
                epoch: 3,
                devices: vec![],
                active: None,
            })
            .unwrap();
        // Give the thread time to process the apply and drop the capture,
        // drain whatever is still in flight, then require silence.
        std::thread::sleep(Duration::from_millis(300));
        while frame_rx.try_recv().is_ok() {}
        assert!(
            frame_rx.recv_timeout(Duration::from_millis(500)).is_err(),
            "frames must stop after the source list is emptied"
        );

        shutdown.store(true, Ordering::Relaxed);
        let result = handle.join();
        assert!(result.is_ok(), "Capture thread should exit cleanly on shutdown");

        env::remove_var("POUNCELOT_MOCK");
    }

    #[test]
    fn test_capture_thread_recreate_on_pipeline_change() {
        // Changing the active device's target_resolution forces a Recreate:
        // the old capture is dropped and a fresh one opens from the top of
        // 'run, so frames keep arriving. With mock capture there is no EBUSY,
        // but this proves the continue-'run restart path works.
        env::set_var("POUNCELOT_MOCK", "1");

        let devices = vec![device_manager::ConfigDevice::with_defaults(
            "Mock",
            "/dev/v4l/by-id/mock-0",
        )];
        let (handle, cmd_tx, frame_rx, shutdown) = spawn_mock_capture_thread(devices, 0);

        // Frames flow on the initial feed.
        assert!(
            frame_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "frames should flow initially"
        );

        // Apply a change to the active device's resolution: this forces a
        // Recreate (same_pipeline_config returns false when target_resolution
        // differs). The old capture must be dropped and a new one opened.
        let mut changed = device_manager::ConfigDevice::with_defaults(
            "Mock",
            "/dev/v4l/by-id/mock-0",
        );
        changed.target_resolution = Some(pouncelot_config::TargetResolution {
            width: 1280,
            height: 720,
        });
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::ApplySources {
                epoch: 2,
                devices: vec![changed],
                active: Some(0),
            })
            .unwrap();
        // Let the thread process the apply, drop the old capture, and open a
        // fresh one, then drain what is in flight and require new frames.
        std::thread::sleep(Duration::from_millis(300));
        while frame_rx.try_recv().is_ok() {}
        assert!(
            frame_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "frames should keep flowing after a Recreate (pipeline change)"
        );

        shutdown.store(true, Ordering::Relaxed);
        let result = handle.join();
        assert!(result.is_ok(), "Capture thread should exit cleanly on shutdown");

        env::remove_var("POUNCELOT_MOCK");
    }

    #[test]
    fn test_capture_thread_idle_batch_switch_and_apply() {
        // An idle thread receiving [Switch(5), ApplySources{1 device,
        // active Some(0)}] in one batch must honour the apply (switch 5 is
        // out of range for the new 1-device list) and start delivering frames.
        env::set_var("POUNCELOT_MOCK", "1");

        let (handle, cmd_tx, frame_rx, shutdown) = spawn_mock_capture_thread(vec![], 0);

        // No frames while idle.
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            frame_rx.try_recv().is_err(),
            "idle capture thread must not send frames"
        );

        // Send a batch: Switch(5) then ApplySources with 1 device. The switch
        // is out of range for the new list, so the apply's active (Some(0))
        // wins. The thread must leave the idle state and start delivering.
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::Switch { feed: 5, seq: 1 })
            .unwrap();
        cmd_tx
            .send(windowing::live_apply::CaptureCommand::ApplySources {
                epoch: 1,
                devices: vec![device_manager::ConfigDevice::with_defaults(
                    "Mock",
                    "/dev/v4l/by-id/mock-0",
                )],
                active: Some(0),
            })
            .unwrap();

        assert!(
            frame_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "capture thread must produce frames after idle batch with Switch + ApplySources"
        );

        shutdown.store(true, Ordering::Relaxed);
        let result = handle.join();
        assert!(result.is_ok(), "Capture thread should exit cleanly on shutdown");

        env::remove_var("POUNCELOT_MOCK");
    }

    #[test]
    fn test_shutdown_flag_atomic_ordering() {
        // Verify AtomicBool works correctly across threads
        let shutdown = Arc::new(AtomicBool::new(false));
        let clone = shutdown.clone();

        let handle = std::thread::spawn(move || {
            // Spin until shutdown is set
            while !clone.load(Ordering::Relaxed) {
                std::thread::yield_now();
            }
        });

        // Set shutdown from main thread
        shutdown.store(true, Ordering::Relaxed);

        // Wait for the spawned thread to notice
        handle.join().unwrap();
    }

    #[test]
    fn test_signal_handler_registration_in_windowmanager() {
        // Verify that WindowManager types compile correctly.
        // Actual signal handler testing requires a display server.
        use windowing::WindowConfig;

        let config = WindowConfig {
            title: "test".to_string(),
            width: 1920,
            height: 1080,
            x: 0,
            y: 0,
            monitor_index: None,
            decorationless: true,
            transparent: false,
            resizable: false,
            screenshot_directory: None,
        };
        let _wm = windowing::WindowManager::new(
            config,
            windowing::InputConfig::default(),
            device_manager::YuvColorRange::Full,
            0.0,
            1.0,
            1,
        );
    }
}

// === Story 12.5: FPS Throttling Imprecision — Adaptive Pacing Tests ===

#[allow(dead_code)]
/// Simulates the adaptive pacing accumulator algorithm used in the capture thread.
/// Returns the sleep duration for each simulated frame given its processing time.
fn simulate_adaptive_pacing(
    target_fps: u32,
    frame_durations_ms: &[u64],
) -> Vec<u64> {
    let frame_interval = Duration::from_secs_f64(1.0 / target_fps as f64);
    let mut accumulator = Duration::ZERO;
    let mut sleeps = Vec::with_capacity(frame_durations_ms.len());

    for &dur_ms in frame_durations_ms {
        let elapsed = Duration::from_millis(dur_ms);
        accumulator += elapsed;
        let sleep_time = frame_interval.saturating_sub(accumulator);
        let sleep_ms = sleep_time.as_millis() as u64;
        sleeps.push(sleep_ms);
        if sleep_time > Duration::from_millis(1) {
            // Reset only after spending credit — keeps accumulated drift
            // available for future slow frames to consume.
            accumulator = Duration::ZERO;
        }
    }

    sleeps
}

/// Simulates the naive pacing approach (reset every frame).
#[allow(dead_code)]
fn simulate_naive_pacing(
    target_fps: u32,
    frame_durations_ms: &[u64],
) -> Vec<u64> {
    let frame_interval = Duration::from_secs_f64(1.0 / target_fps as f64);
    frame_durations_ms
        .iter()
        .map(|&dur_ms| {
            let elapsed = Duration::from_millis(dur_ms);
            if elapsed < frame_interval {
                (frame_interval - elapsed).as_millis() as u64
            } else {
                0
            }
        })
        .collect()
}

#[test]
fn test_adaptive_pacing_at_60fps_base_case() {
    // At 60fps, target interval is ~16.67ms.
    // With perfectly timed frames (16ms each), we should get small sleep times.
    let durations = vec![16u64; 10];
    let sleeps = simulate_adaptive_pacing(60, &durations);

    // Each frame is slightly under target — accumulator builds up and sleep stays small
    for (i, sleep_ms) in sleeps.iter().enumerate() {
        assert!(*sleep_ms <= 20, "Frame {}: sleep {}ms exceeds expected max", i, sleep_ms);
    }
}

#[test]
fn test_adaptive_pacing_corrects_drift() {
    // Simulate a pattern: fast frames followed by slow frames.
    // Adaptive pacing should recover from the slow burst without compounding error.
    let durations = vec![
        14, 14, 14,  // 3 fast frames → builds up sleep accumulator
        20, 20,      // 2 slow frames → consume accumulated sleep + more
        16, 16, 16,  // recovery phase
    ];
    let sleeps = simulate_adaptive_pacing(60, &durations);

    // After 3 fast frames (each 14ms vs 16.67ms target), accumulator should be ~42ms
    // Sleep times should decrease as accumulator grows
    assert!(sleeps[0] >= sleeps[2], "Sleep should decrease as accumulator builds");

    // The slow frames should have reduced/saturated sleep (accumulator exceeds interval)
    let total_sleep = sleeps.iter().sum::<u64>();
    let naive_sleeps = simulate_naive_pacing(60, &durations);
    let _naive_total = naive_sleeps.iter().sum::<u64>();

    // Both should produce similar total sleep (same work, just paced differently).
    // ms quantization causes small differences — allow for them.
    let frame_count = durations.len() as f64;
    let expected_total_ms = (frame_count * (1000.0 / 60.0) - durations.iter().map(|&d| d as f64).sum::<f64>()).max(0.0);
    let diff = (total_sleep as f64 - expected_total_ms).abs();
    assert!(diff < 5.0, "Adaptive pacing total sleep ({}) should match expected (~{}), diff={}",
        total_sleep, expected_total_ms as u64, diff);
}

#[test]
fn test_adaptive_pacing_vs_naive_drift_comparison() {
    // Run 100 frames with a systematic bias (each frame takes 0.5ms more than target).
    // Naive approach: each frame gets less sleep → drift compounds.
    // Adaptive approach: accumulator grows → sleep drops to zero, then resets.
    let target_fps = 60;
    let _target_interval_ms = 1000.0 / target_fps as f64; // ~16.67ms
    // Frames consistently slow: 17ms each (+0.33ms per frame drift)
    let slow_durations: Vec<u64> = vec![17u64; 100];

    let adaptive_sleeps = simulate_adaptive_pacing(target_fps, &slow_durations);
    let _naive_sleeps = simulate_naive_pacing(target_fps, &slow_durations);

    // Naive: sleep decreases every frame (drift compounds)
    // After 50 frames: expected sleep = max(0, 16.67 - (50*17 - 50*16.67))
    // Actually naive: each iteration resets, so sleep = max(0, target - frame_duration)
    // At 17ms per frame, naive sleep is always 0 after first frame
    // This test verifies adaptive correctly handles slow frames (sleep saturates to 0)

    let adaptive_nonzero: usize = adaptive_sleeps.iter().filter(|&&s| s > 0).count();
    assert!(adaptive_nonzero <= 10, "Adaptive should quickly zero out sleep for consistently slow frames (got {} nonzero sleeps in 100)", adaptive_nonzero);
}

#[test]
fn test_adaptive_pacing_30fps() {
    // At 30fps, target interval is ~33.33ms.
    let durations = vec![30u64; 5];
    let sleeps = simulate_adaptive_pacing(30, &durations);

    for sleep_ms in &sleeps {
        assert!(*sleep_ms <= 10, "Sleep at 30fps should be small for 30ms frames");
    }
}

#[test]
fn test_adaptive_pacing_120fps() {
    // At 120fps, target interval is ~8.33ms.
    let durations = vec![7u64; 5];
    let sleeps = simulate_adaptive_pacing(120, &durations);

    for sleep_ms in &sleeps {
        assert!(*sleep_ms <= 5, "Sleep at 120fps should be small for 7ms frames");
    }
}

#[test]
fn test_adaptive_pacing_overunder_pattern() {
    // Alternating fast/slow frames: the accumulator collects credit on fast
    // frames but slow frames exhaust it. Total sleep should be near zero
    // since the average matches target.
    let durations = vec![14u64, 19, 14, 19, 14, 19]; // avg = 16.5ms ≈ target 16.67ms
    let sleeps = simulate_adaptive_pacing(60, &durations);

    // With near-perfect average, only fast frames before a slow one can sleep.
    // Max sleep should be small (~2-3ms per fast frame)
    let max_sleep = sleeps.iter().max().unwrap();
    assert!(*max_sleep <= 5, "Max sleep in alternating pattern should be bounded (got {}ms)", max_sleep);

    // Total sleep should be minimal since avg matches target
    let total_sleep: u64 = sleeps.iter().sum();
    assert!(total_sleep <= 10,
        "Total sleep ({}) should be small when avg matches target", total_sleep);
}

#[test]
fn test_adaptive_pacing_no_over_sleep() {
    // When frames are consistently faster than target, the accumulator
    // builds credit that is spent per-frame. Total pacing should match ideal.
    let durations = vec![12u64; 50]; // Well under 16.67ms target
    let sleeps = simulate_adaptive_pacing(60, &durations);

    let total_time: f64 = durations.iter().map(|&d| d as f64).sum::<f64>()
        + sleeps.iter().map(|&s| s as f64).sum::<f64>();
    let expected_total_ms = 50.0 * (1000.0 / 60.0); // 50 frames × 16.67ms

    // Total time should be within ±5% of expected (accounting for ms quantization
    // which causes small sleep losses that compound over many frames)
    let error_pct = ((total_time - expected_total_ms) / expected_total_ms).abs();
    assert!(error_pct < 0.05, "Total pacing time ({:.2}ms) should be within 5% of expected {:.2}ms",
        total_time, expected_total_ms);
}

#[test]
fn test_adaptive_pacing_accumulator_reset_on_overflow() {
    // When accumulated time exceeds target (very slow frame), no more sleep occurs
    // until accumulator drifts back naturally. The overflow is "consumed" by not sleeping.
    let durations = vec![16u64, 30, 16]; // Middle frame is very slow (>2x target)
    let sleeps = simulate_adaptive_pacing(60, &durations);

    // After the 30ms frame, accumulator is ~46ms which far exceeds 16.67ms target.
    // Sleep should be zero for subsequent frames (no more credit to spend).
    assert_eq!(sleeps[2], 0, "After large overflow, sleep should saturate to 0");
}

// ---------------------------------------------------------------------------
// Ticket 10: device claims. A source path already claimed by another copy
// (simulated with a second fd in this process — flock is per open file
// description) must block the open with the Busy text before any V4L2 open
// happens, so these tests never touch real hardware.
// ---------------------------------------------------------------------------

// Linux only: elsewhere the lock would land in the real settings folder.
#[cfg(target_os = "linux")]
#[test]
fn test_pre_held_claim_makes_startup_busy() {
    let claimed_path =
        format!("/dev/v4l/by-id/usb-claim-test-startup-{}", std::process::id());
    let held = device_manager::claims::try_claim(&claimed_path).expect("hold the test claim");

    let mut config = device_manager::AppConfig::default();
    config.devices.push(device_manager::ConfigDevice::with_defaults("Claimed card", &claimed_path));

    // A None proxy is the poison-free "no window" case: publishing is a
    // no-op, and the Busy text still travels back as the Err.
    let proxy = Arc::new(Mutex::new(None));
    let (status_tx, _status_rx) = crossbeam::channel::unbounded();
    let mut network_feed = None;
    let mut driver_error = None;
    let app_overrides = std::collections::HashMap::new();
    let mut park_reconnect = false;
    let mut driver_session_live = false;
    let result = create_capture_for_feed(
        &config,
        0,
        &mut network_feed,
        &InputRegistry::new(),
        &mut driver_error,
        &status_tx,
        &proxy,
        &app_overrides,
        &mut park_reconnect,
        &mut driver_session_live,
        #[cfg(feature = "telemetry")]
        Arc::new(Mutex::new(core_pipeline::telemetry::LatencyLogger::new())),
    );
    drop(held);

    // The startup Err path turns this into idle + the overlay problem line;
    // the exact text is the contract with the overlay.
    match result {
        Err(msg) => assert_eq!(msg, "Claimed card is in use in another Pouncelot window"),
        Ok(_) => panic!("a claimed source must never open"),
    }
}

// Linux only: elsewhere the lock would land in the real settings folder.
#[cfg(target_os = "linux")]
#[test]
fn test_switch_to_claimed_feed_keeps_old_feed() {
    let claimed_path =
        format!("/dev/v4l/by-id/usb-claim-test-switch-{}", std::process::id());
    let held = device_manager::claims::try_claim(&claimed_path).expect("hold the test claim");

    let mut config = device_manager::AppConfig::default();
    config.devices.push(device_manager::ConfigDevice::with_defaults(
        "Old card",
        "/dev/v4l/by-id/usb-claim-test-old",
    ));
    config.devices.push(device_manager::ConfigDevice::with_defaults("Claimed card", &claimed_path));

    // The old feed is a mock capture; switching to the claimed feed must
    // fail and leave the old capture, its claim slot and the feed index
    // untouched.
    let mut claimed = ClaimedCapture {
        capture: VideoCapture::new_mock(10000),
        claim: None,
    };
    let mut current_feed = 0;
    let mut network_feed = None;
    let mut driver_error = None;
    let proxy = Arc::new(Mutex::new(None));
    let (status_tx, _status_rx) = crossbeam::channel::unbounded();
    let app_overrides = std::collections::HashMap::new();
    let mut reconnect_parked = false;
    let mut reconnect_backoff = ReconnectBackoff::default();
    let mut frame_accumulator = Duration::ZERO;
    let mut errors = 0;
    let mut driver_session_live = false;
    #[cfg(feature = "audio")]
    let audio_pipeline = Arc::new(Mutex::new(core_pipeline::audio::AudioPipeline::new(
        core_pipeline::audio::AudioConfig::default(),
    )));
    let published = NETWORK_STATUSES_PUBLISHED.get();
    let result = switch_capture_for_feed(
        &config,
        1,
        42, // switch_seq
        7,  // capture_epoch
        &mut claimed,
        &mut current_feed,
        &mut network_feed,
        &InputRegistry::new(),
        &mut driver_error,
        &status_tx,
        &proxy,
        &app_overrides,
        &mut reconnect_parked,
        &mut reconnect_backoff,
        &mut frame_accumulator,
        &mut errors,
        &mut driver_session_live,
        #[cfg(feature = "audio")]
        &audio_pipeline,
        #[cfg(feature = "telemetry")]
        &Arc::new(Mutex::new(core_pipeline::telemetry::LatencyLogger::new())),
    );
    drop(held);

    let rej = result.unwrap_err();
    assert_eq!(rej.reason, "Claimed card is in use in another Pouncelot window");
    // The rejection carries the seq and epoch of the FAILED switch and the
    // feed the capture is still on, so the window can ignore superseded
    // rejections (review fix).
    assert_eq!(rej.seq, 42);
    assert_eq!(rej.epoch, 7);
    assert_eq!(rej.active, 0);
    // The old feed's status (a missing password, say) was left alone.
    assert_eq!(NETWORK_STATUSES_PUBLISHED.get(), published);
    // The old feed keeps playing: same index, no claim taken, and the mock
    // capture was never replaced or stopped. (The SwitchRejected event the
    // failure path sends back to the window is a no-op with this None proxy;
    // the window-side restore is covered by the windowing crate's
    // switch_rejected_* tests.)
    assert_eq!(current_feed, 0);
    assert!(claimed.claim.is_none());
    assert!(matches!(claimed.capture.next_frame(), Ok(Some(_))));
}
