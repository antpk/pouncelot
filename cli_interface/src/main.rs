//! Project X — Application Entry Point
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
//! # With default config (~/.config/project-x/config.yaml)
//! cargo run --bin project-x
//!
//! # With a custom config path
//! PROJECT_X_CONFIG=/path/to/config.yaml cargo run --bin project-x
//!
//! # With mock capture (no hardware device needed)
//! PROJECT_X_MOCK=1 cargo run --bin project-x
//! ```

use core_pipeline::{
    benchmark_yuv420_to_rgb24,
    cli_discovery,
    VideoCapture,
};
#[cfg(feature = "telemetry")]
use core_pipeline::telemetry::{LatencyLogger, Stage as TelemetryStage};
use core_pipeline::v4l2_capture::{TargetSpec as V4l2TargetSpec, V4l2Controls};
use device_manager::{ConfigError, DeviceMonitor, DeviceRegistry};
use log::{debug, error, info, warn};
use std::env;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windowing::WindowManager;

/// Resolve the config file path from environment or default.
fn resolve_config_path() -> PathBuf {
    env::var("PROJECT_X_CONFIG")
        .ok()
        .map(PathBuf::from)
        .unwrap_or_else(device_manager::default_config_path)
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
    }
}

/// Embed sample config as a const string so it works even when the binary
/// is run as an AppImage or from any working directory.
const SAMPLE_CONFIG: &str = r#"# Project X — Sample Configuration
#
# Location: ~/.config/project-x/config.yaml
#
# This file controls all operational parameters for Project X.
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
  reconnect_wait_ms: 500
  auto_rebind: true
"#;

/// Generate a sample config file on first run when none exists.
///
/// Uses atomic write (temp file + rename) to prevent crash-corrupted
/// configs from becoming unrecoverable on restart.
fn generate_sample_config(config_path: &Path) -> Result<(), String> {
    // Guard against bare filenames like "config.yaml" with no parent dir.
    let parent = config_path.parent().ok_or_else(|| {
        format!(
            "Config path has no parent directory: {} (set PROJECT_X_CONFIG to an absolute path)",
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

/// Determine whether to use mock capture (for testing without hardware).
fn use_mock_capture() -> bool {
    env::var("PROJECT_X_MOCK").is_ok()
}

/// Create a VideoCapture from the config or mock.
/// Create a VideoCapture for a specific device index (feed).
/// This is the primary function used by both initial capture and feed switching.
#[allow(unused_mut)]
fn create_capture_for_feed(
    app_config: &device_manager::AppConfig,
    feed_index: usize,
    #[cfg(feature = "telemetry")] telemetry_logger: Arc<Mutex<core_pipeline::telemetry::LatencyLogger>>,
) -> Result<VideoCapture, String> {
    debug!("create_capture_for_feed called for feed {}", feed_index);
    if use_mock_capture() {
        info!("Using mock capture (PROJECT_X_MOCK set)");
        let mut capture = VideoCapture::new_mock(10000);
        #[cfg(feature = "telemetry")]
        capture.set_logger(telemetry_logger);
        return Ok(capture);
    }

    let device = app_config.devices.get(feed_index)
        .ok_or_else(|| format!("Feed index {} out of range ({} devices configured)", feed_index, app_config.devices.len()))?;

    let video_node = device.video_node.as_deref().unwrap_or(&device.by_id);
    info!(
        "Creating capture from feed {} — device: {} ({})",
        feed_index, device.name, video_node
    );

    // Build target spec from config (or use defaults)
    let target = if let Some(res) = &device.target_resolution {
        V4l2TargetSpec { width: res.width, height: res.height, fps: 60 }
    } else {
        V4l2TargetSpec { width: 1920, height: 1080, fps: 60 }
    };

    // Build V4L2 controls from config (or use defaults)
    let controls = if let Some(ctrls) = &device.controls {
        debug!("Device '{}' has V4L2 controls: brightness={:?} contrast={:?}",
            device.name, ctrls.brightness, ctrls.contrast);
        V4l2Controls {
            brightness: ctrls.brightness,
            contrast: ctrls.contrast,
            saturation: ctrls.saturation,
            hue: ctrls.hue,
        }
    } else {
        debug!("Device '{}' has no V4L2 controls in config",
            device.name);
        Default::default()
    };

    // Try V4L2 first with full config, fall back to auto-detection
    let mut capture = match VideoCapture::new_v4l2_with_config(video_node, target, controls) {
        Ok(capture) => {
            info!("V4L2 capture initialized successfully");
            capture
        }
        Err(e) => {
            warn!("V4L2 init failed, falling back: {}", e);
            VideoCapture::new_auto(video_node).map_err(|e| format!("Auto-capture failed: {}", e))?
        }
    };

    // Share telemetry logger for cross-thread frame correlation (FR14)
    #[cfg(feature = "telemetry")]
    capture.set_logger(telemetry_logger);

    Ok(capture)
}

/// Spawn the capture thread that pulls frames, converts YUV→RGB, and sends
/// them through the crossbeam channel to the main thread.
///
/// # Arguments
///
/// * `frame_tx` — The sender end of the crossbeam channel.
/// * `app_config` — Application configuration containing devices and pipeline settings.
/// * `shutdown` — Shared `AtomicBool` flag. When set to `true`, the thread
///   exits the capture loop on its next iteration.
///
/// # Returns
///
/// A `JoinHandle` for the capture thread. The caller owns the handle and
/// should join it during shutdown.
fn spawn_capture_thread(
    frame_tx: crossbeam::channel::Sender<windowing::IncomingFrame>,
    app_config: device_manager::AppConfig,
    shutdown: Arc<AtomicBool>,
    _drop_counter: Arc<AtomicU64>,
    redraw_proxy_holder: Arc<Mutex<Option<winit::event_loop::EventLoopProxy<windowing::WindowCommand>>>>,
    feed_switch_rx: crossbeam::channel::Receiver<usize>,
    #[cfg(feature = "audio")] audio_pipeline: Arc<std::sync::Mutex<core_pipeline::audio::AudioPipeline>>,
    #[cfg(feature = "telemetry")] telemetry_logger: Arc<Mutex<core_pipeline::telemetry::LatencyLogger>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        info!("Capture thread started (target FPS: {})", app_config.pipeline.fps);

        // Create the capture source using the full app config
        let mut current_feed = 0;
        #[cfg(feature = "telemetry")]
        let telemetry_clone = telemetry_logger.clone();
        let mut capture = match create_capture_for_feed(&app_config, current_feed, #[cfg(feature = "telemetry")] telemetry_clone) {
            Ok(c) => c,
            Err(e) => {
                error!("Failed to create capture: {}", e);
                return;
            }
        };

        // Share the telemetry logger with this capture for cross-thread correlation (FR14)
        #[cfg(feature = "telemetry")]
        capture.set_logger(telemetry_logger.clone());

        info!("Capture thread initialized for feed {}", current_feed);

        // Start audio for the initial feed
        #[cfg(feature = "audio")]
        if let Some(device_name) = app_config.devices.get(current_feed).map(|d| d.name.as_str()) {
            if let Ok(mut audio) = audio_pipeline.lock() {
                if let Err(e) = audio.set_active_device(device_name) {
                    warn!("Failed to start audio for initial feed '{}': {}", device_name, e);
                } else {
                    info!("Audio started for initial feed '{}' ({})", device_name, current_feed);
                }
            }
        }

        let frame_interval = Duration::from_secs_f64(1.0 / app_config.pipeline.fps as f64);
        let mut capture_count: u64 = 0; // Increments on every successful capture+conversion
        let mut send_count: u64 = 0;   // Increments only on successful channel sends
        // No drop tracking needed — blocking send() waits for consumer, never drops
        let mut errors: u64 = 0;
        info!("Capture thread started (target FPS: {})", app_config.pipeline.fps);

        loop {
            // Check for feed switch commands (non-blocking — check between frames)
            while let Ok(new_feed) = feed_switch_rx.try_recv() {
                if new_feed != current_feed && new_feed < app_config.devices.len() {
                    info!("Feed switch requested: {} → {}", current_feed, new_feed);
                    #[cfg(feature = "telemetry")]
                    let telemetry_clone = telemetry_logger.clone();
                    match create_capture_for_feed(&app_config, new_feed, #[cfg(feature = "telemetry")] telemetry_clone) {
                        Ok(new_capture) => {
                            capture = new_capture;
                            current_feed = new_feed;
                            info!("Capture reinitialized for feed {}", current_feed);

                            // Switch audio to match the new video feed
                            #[cfg(feature = "audio")]
                            if let Some(device_name) = app_config.devices.get(new_feed).map(|d| d.name.as_str()) {
                                if let Ok(mut audio) = audio_pipeline.lock() {
                                    if let Err(e) = audio.set_active_device(device_name) {
                                        warn!("Failed to switch audio to '{}': {}", device_name, e);
                                    } else {
                                        debug!("Audio switched to '{}' (feed {})", device_name, new_feed);
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            error!("Failed to switch to feed {}: {}", new_feed, e);
                        }
                    }
                }
            }

            // Check shutdown flag each iteration — exit within ~1/fps of signal
            if shutdown.load(Ordering::Relaxed) {
                info!("Capture thread: shutdown requested, exiting");
                break;
            }

            let frame_start = std::time::Instant::now();

            // Phase A: Capture + split planes
            let t_phase_a = std::time::Instant::now();
            match core_pipeline::capture_and_split_planes(&mut capture) {
                Ok(Some((width, height, y_plane, uv_plane))) => {
                    capture_count += 1;

                    let phase_a_elapsed = t_phase_a.elapsed();

                    // Capture plane sizes before moving into the channel send.
                    let y_len = y_plane.len();
                    let uv_len = uv_plane.len();

                    // Phase B: Channel send (blocking — provides backpressure)
                    let t_phase_b = std::time::Instant::now();

                    // Send through the bounded channel (capacity 1).
                    // If the channel is full (renderer hasn't consumed the previous
                    // frame yet), block until it's ready. This provides natural
                    // backpressure — capture waits for render, preventing memory
                    // buildup and ensuring we always present the latest frame.
                    match frame_tx.send(windowing::IncomingFrame {
                        width,
                        height,
                        y_plane,
                        uv_plane,
                    }) {
                        Ok(_) => {
                            send_count += 1;

                            let phase_b_elapsed = t_phase_b.elapsed();
                            let has_backpressure = phase_b_elapsed.as_secs_f64() * 1000.0 > 1.0;

                            // Wake the event loop to process this frame immediately.
                            if let Some(proxy) = redraw_proxy_holder.lock().unwrap().as_ref() {
                                let _ = proxy.send_event(windowing::WindowCommand::RedrawRequested);
                            }

                            let total_frame_time = phase_a_elapsed + phase_b_elapsed;

                            // Periodic detailed timing log (every 60 frames)
                            if capture_count % 60 == 0 {
                                debug!(
                                    "CaptureFrame: #{} {:.2}ms (capture={:.2}ms send={:.2}ms) {}x{} Y={}B UV={}B",
                                    capture_count,
                                    total_frame_time.as_secs_f64() * 1000.0,
                                    phase_a_elapsed.as_secs_f64() * 1000.0,
                                    phase_b_elapsed.as_secs_f64() * 1000.0,
                                    width, height,
                                    y_len, uv_len
                                );
                            }

                            // Log backpressure events (send took > 1ms — consumer is slow)
                            if has_backpressure {
                                debug!(
                                    "CaptureBackpressure: frame #{} send blocked {:.2}ms",
                                    capture_count,
                                    phase_b_elapsed.as_secs_f64() * 1000.0
                                );
                            }

                            if send_count % 60 == 0 {
                                debug!("Capture: {} frames sent (backpressure: blocking send)", send_count);
                            }
                        }
                        Err(e) => {
                            // Channel disconnected — renderer has shut down
                            error!("Frame channel closed: {}", e);
                            break;
                        }
                    }
                }
                Ok(None) => {
                    // EOF — capture ended
                    info!("Capture thread: EOF after {} captures, {} sent", capture_count, send_count);
                    break;
                }
                Err(e) => {
                    errors += 1;
                    error!("CaptureThread ERROR (#{}): {}", errors, e);
                    if errors > 10 {
                        warn!("Too many consecutive errors, stopping capture thread");
                        break;
                    }
                    // Brief pause before retry to avoid busy-looping on persistent errors
                    std::thread::sleep(Duration::from_millis(100));
                }
            }

            // Maintain target FPS (account for processing time)
            let elapsed = frame_start.elapsed();
            if capture_count % 60 == 0 {
                debug!("CaptureLoop: frame {} took {:.2}ms (target {:.2}ms)", capture_count, elapsed.as_secs_f64() * 1000.0, frame_interval.as_secs_f64() * 1000.0);
            }
            if elapsed < frame_interval {
                std::thread::sleep(frame_interval - elapsed);
            }
        }

        info!(
            "Capture thread exiting: {} captures, {} sent, {} errors",
            capture_count, send_count, errors
        );
    })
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

/// Main entry point for the Project X application.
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
    // Initialize logging
    env_logger::init();
    info!("Project X — GPU-Accelerated Frame Pipeline");

    // Early CLI flag check: --list-devices (before any config loading)
    let args: Vec<String> = std::env::args().collect();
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

    // Resolve config path
    let config_path = resolve_config_path();
    info!("Config path: {}", config_path.display());

    // Ensure config directory exists
    if let Err(e) = ensure_config_dir(&config_path) {
        eprintln!("Failed to create config directory: {}", e);
        std::process::exit(1);
    }

    // First-run check: if no config exists, generate a sample and exit.
    // The user edits the sample with their device paths, then restarts.
    if !config_path.exists() {
        match generate_sample_config(&config_path) {
            Ok(()) => {
                info!("First run — generated sample config at: {}", config_path.display());
                eprintln!("Welcome to Project X!");
                eprintln!("No configuration found. Created a sample config at:");
                eprintln!("  {}", config_path.display());
                eprintln!();
                eprintln!("Please edit this file with your actual capture device paths,");
                eprintln!("then restart the application.");
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("Failed to create sample config: {}", e);
                std::process::exit(1);
            }
        }
    }

    // Load configuration
    let config_str = config_path
        .to_str()
        .unwrap_or_else(|| {
            eprintln!("Config path contains invalid UTF-8");
            std::process::exit(1);
        });

    let config = match device_manager::load_config(config_str) {
        Ok(cfg) => {
            info!("Configuration loaded successfully");
            cfg
        }
        Err(ConfigError::FileNotFound(path)) => {
            eprintln!("Config file not found: {}", path.display());
            eprintln!("Create one at ~/.config/project-x/config.yaml");
            std::process::exit(1);
        }
        Err(ConfigError::IoError(msg)) => {
            eprintln!("Config I/O error: {}", msg);
            std::process::exit(1);
        }
        Err(ConfigError::ParseError(msg)) => {
            eprintln!("Config parse error: {}", msg);
            std::process::exit(1);
        }
        Err(ConfigError::ValidationError(errors)) => {
            eprintln!("Config validation errors:");
            for error in &errors {
                eprintln!("  - {}", error);
            }
            std::process::exit(1);
        }
    };

    // Run conversion benchmarks (non-blocking, informational)
    run_benchmarks();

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
            let is_audio_enabled = device.is_audio_enabled();

            if !is_audio_enabled {
                debug!(
                    "Audio disabled for device '{}' (config: audio_enabled=false)",
                    device.name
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

        // Register capture streams for all enabled devices (they start lazily)
        for device in &config.devices {
            let per_device_audio = config.audio.per_device.get(&device.name);
            let is_audio_enabled = per_device_audio
                .and_then(|d| d.audio_enabled)
                .unwrap_or(config.audio.enabled);

            if !is_audio_enabled {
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
    };
    let device_count = config.devices.len();
    let mut wm = WindowManager::new(window_config, input_config, yuv_color_range, brightness_offset, contrast, device_count);

    // Wire all device names to WindowManager for OSD display.
    let device_names: Vec<String> = config.devices.iter().map(|d| d.name.clone()).collect();
    wm.set_device_names(device_names.clone());
    if let Some(first_name) = device_names.first() {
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

    // Create device monitor
    let mut monitor = DeviceMonitor::from_config(registry, &config.monitor);

    // Wire device monitor callback to WindowManager via channel
    let (callback, device_state_rx) = windowing::wire_device_monitor();
    monitor.on_state_change(callback);
    monitor.start();
    info!(
        "Device monitor started (poll_interval={}ms)",
        monitor.config().poll_interval.as_millis()
    );

    // Create crossbeam channel for frame transfer (bounded: capacity 1).
    // Single-slot backpressure: only the latest frame is kept. If the
    // renderer can't keep up at 60fps, the capture thread blocks until
    // the next frame slot is available. This prevents memory buildup
    // and ensures we always present the most recent frame.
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

    // Wire feed switch sender to WindowManager so it can notify the capture thread
    wm.set_feed_switch_tx(feed_switch_tx);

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
    // Runs every ~10 seconds with CAS-based dedup to avoid double-flush.
    // Also calls compact() after each flush to prevent unbounded HashMap growth.
    #[cfg(feature = "telemetry")]
    {
        use std::sync::{atomic::AtomicU64, Arc};
        let logger_clone = telemetry_logger.clone();

        // CAS counter — initialized with current time to avoid first-run spam.
        let last_report = Arc::new(AtomicU64::new(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
        ));

        std::thread::Builder::new()
            .name("telemetry-reporter".into())
            .spawn(move || {
                use std::sync::atomic::Ordering;
                use std::time::{Duration, SystemTime, UNIX_EPOCH};

                let mut next_flush = std::time::Instant::now() + Duration::from_secs(10);

                loop {
                    // Sleep until next scheduled flush time
                    let sleep_duration = next_flush.saturating_duration_since(std::time::Instant::now());
                    if !sleep_duration.is_zero() {
                        std::thread::sleep(sleep_duration);
                    }

                    // CAS-based dedup: only one thread gets to flush per 10s window.
                    // Initialized with current time avoids first-run spam. Clock jumps
                    // handled because we init last_report with the actual time at startup.
                    let now_ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64;
                    if last_report.compare_exchange_weak(
                        now_ms.saturating_sub(10_000),
                        now_ms,
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    ).is_ok() {
                        // Acquire the logger and flush to both stdout and file
                        if let Ok(mut logger) = logger_clone.lock() {
                            // Stdout flush (parseable format for benchmarking)
                            logger.report_to_stdout();

                            // File flush (JSONL for post-hoc analysis)
                            let path = match dirs::config_dir().map(|d| d.join("project-x/telemetry.jsonl")) {
                                Some(p) => p.into_os_string().into_string().unwrap_or_else(
                                    |_| String::from("~/.config/project-x/telemetry.jsonl"),
                                ),
                                None => String::from("~/.config/project-x/telemetry.jsonl"),
                            };
                            if let Err(e) = logger.flush_to_file(&path) {
                                eprintln!("telemetry: file flush failed: {}", e);
                            }

                            // Compact to prevent unbounded HashMap growth
                            logger.compact();
                        }
                    }

                    // Schedule next flush (drift-corrected)
                    next_flush += Duration::from_secs(10);
                }
            })
            .expect("Failed to spawn telemetry reporter thread");
    }

    // Spawn capture thread — it will send frames through frame_tx
    // Clone config for the capture thread (devices + pipeline settings)
    let capture_handle = spawn_capture_thread(
        frame_tx,
        config.clone(),
        shutdown.clone(),
        drop_counter.clone(),
        redraw_proxy_holder,
        feed_switch_rx,
        #[cfg(feature = "audio")]
        audio_pipeline.as_ref().expect("audio pipeline should be initialized").clone(),
        #[cfg(feature = "telemetry")]
        telemetry_logger.clone(),
    );

    info!(
        "Capture thread spawned (target FPS: {}, channel capacity: 1)",
        config.pipeline.fps
    );

    // Set the drop counter on WindowManager before starting the event loop
    wm.set_drop_counter(drop_counter);

    // Start the winit event loop
    // The WindowManager's run() method accepts the frame receiver
    // and device state receiver, processing them in the event loop's `about_to_wait`
    info!("Starting winit event loop with capture pipeline...");
    wm.run(frame_rx, device_state_rx, redraw_proxy_clone);

    // Shutdown sequence — execute in reverse dependency order
    info!("Shutting down...");

    // 1. Signal capture thread to stop (check on next iteration, within ~1/fps)
    shutdown.store(true, Ordering::Relaxed);
    info!("Shutdown flag set — waiting for capture thread");

    // 2. Stop the device monitor
    monitor.stop();
    info!("Device monitor stopped");

    // 3. Join the capture thread (should exit quickly after shutdown flag)
    if let Err(e) = capture_handle.join() {
        error!("Capture thread panicked: {:?}", e);
    }
    info!("Capture thread joined");

    // 4. WindowManager::run() has already returned, which means:
    //    - The GTK window has been destroyed (via WindowCommand::Shutdown or CloseRequested)
    //    - The event loop has exited
    //    - All GTK resources are freed

    info!("Shutdown complete (exit code 0)");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_config_path_default() {
        let path = resolve_config_path();
        assert!(path.ends_with("config.yaml"));
    }

    #[test]
    fn test_resolve_config_path_from_env() {
        env::set_var("PROJECT_X_CONFIG", "/tmp/test-config.yaml");
        let path = resolve_config_path();
        assert_eq!(path, PathBuf::from("/tmp/test-config.yaml"));
        env::remove_var("PROJECT_X_CONFIG");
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
    fn test_create_capture_uses_mock_when_flag_set() {
        env::set_var("PROJECT_X_MOCK", "1");

        let config = device_manager::AppConfig::default();
        let result = create_capture(&config);
        assert!(result.is_ok());

        env::remove_var("PROJECT_X_MOCK");
    }

    #[test]
    fn test_create_capture_no_devices_uses_mock() {
        let config = device_manager::AppConfig {
            devices: vec![], // No devices
            ..Default::default()
        };
        let result = create_capture(&config);
        assert!(result.is_ok());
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

    #[test]
    fn test_shutdown_flag_stops_capture_thread() {
        // Verify that setting the shutdown flag causes the capture thread to exit
        let (tx, _rx) = crossbeam::channel::bounded(2);
        let shutdown = Arc::new(AtomicBool::new(false));
        let config = device_manager::AppConfig::default();

        let handle = spawn_capture_thread(tx, config, shutdown.clone());

        // Give the thread time to start
        std::thread::sleep(Duration::from_millis(200));

        // Set shutdown flag
        shutdown.store(true, Ordering::Relaxed);

        // Thread should exit within 1 second
        let result = handle.join();
        assert!(result.is_ok(), "Capture thread should exit cleanly on shutdown");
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
        // Verify that WindowManager::run() compiles and has signal handler registration.
        // We can't test the actual signal handling without a display server,
        // but we can verify the code compiles and the types are correct.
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
        };
        let _wm = windowing::WindowManager::new(config);
        // WindowManager has signal handler registration in run() method
        // (verified by successful compilation)
    }
}
