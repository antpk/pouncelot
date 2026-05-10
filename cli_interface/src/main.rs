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
    benchmark_yuv420_to_rgb24, capture_and_convert_rgb,
    VideoCapture, PipelineConfig,
};
use device_manager::{ConfigError, DeviceMonitor, DeviceRegistry};
use log::{debug, error, info, warn};
use std::env;
use std::path::{Path, PathBuf};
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

/// Determine whether to use mock capture (for testing without hardware).
fn use_mock_capture() -> bool {
    env::var("PROJECT_X_MOCK").is_ok()
}

/// Create a VideoCapture from the config or mock.
fn create_capture(config: &PipelineConfig) -> Result<VideoCapture, String> {
    if use_mock_capture() {
        info!("Using mock capture (PROJECT_X_MOCK set)");
        Ok(VideoCapture::new_mock(10000))
    } else if let Some(first_device) = config.devices.first() {
        info!(
            "Creating capture from device: {} ({})",
            first_device.name, first_device.video_node
        );
        VideoCapture::from_config(&first_device.video_node, config)
            .map_err(|e| format!("Failed to open capture device '{}': {}", first_device.video_node, e))
    } else {
        // No devices configured — fall back to mock for testing
        warn!("No devices configured in config — using mock capture");
        Ok(VideoCapture::new_mock(10000))
    }
}

/// Spawn the capture thread that pulls frames, converts YUV→RGB, and sends
/// them through the crossbeam channel to the main thread.
///
/// # Arguments
///
/// * `frame_tx` — The sender end of the crossbeam channel.
/// * `fps` — Target frames per second.
///
/// # Returns
///
/// A `JoinHandle` for the capture thread. The caller owns the handle and
/// should join it during shutdown.
fn spawn_capture_thread(
    frame_tx: crossbeam::channel::Sender<windowing::IncomingFrame>,
    fps: u32,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        info!("Capture thread started (target FPS: {})", fps);

        // Create the capture source
        let config = PipelineConfig {
            fps,
            buffer_count: 4,
            latency_target_ms: 15,
        };

        let mut capture = match create_capture(&config) {
            Ok(c) => c,
            Err(e) => {
                error!("Failed to create capture: {}", e);
                return;
            }
        };

        let frame_interval = Duration::from_secs_f64(1.0 / fps as f64);
        let mut frame_count: u64 = 0;
        let mut errors: u64 = 0;
        let mut last_frame_hash: [u8; 32] = [0u8; 32]; // Simple frame dedup fingerprint

        loop {
            let frame_start = std::time::Instant::now();

            // Capture a frame and convert to RGB24
            match capture_and_convert_rgb(&mut capture) {
                Ok(Some((width, height, rgb_data))) => {
                    // Quick frame dedup: hash first 64 bytes (or all if smaller)
                    let hash_len = std::cmp::min(64, rgb_data.len());
                    let mut current_hash = [0u8; 32];
                    use std::collections::hash_map::DefaultHasher;
                    use std::hash::{Hash, Hasher};
                    let mut hasher = DefaultHasher::new();
                    rgb_data[..hash_len].hash(&mut hasher);
                    current_hash = hasher.finish().to_le_bytes();

                    // Skip duplicate frames (same content as last frame)
                    if current_hash == last_frame_hash && frame_count > 0 {
                        debug!("Skipping duplicate frame {}", frame_count);
                        continue;
                    }
                    last_frame_hash = current_hash;

                    // Send through the bounded channel (non-blocking: drop if full)
                    if frame_tx.try_send(windowing::IncomingFrame {
                        width,
                        height,
                        data: rgb_data,
                    }).is_err() {
                        // Channel full — main thread is slow, drop this frame
                        debug!("Channel full, dropping frame {} (main thread busy)", frame_count);
                    } else {
                        frame_count += 1;
                        if frame_count % 60 == 0 {
                            debug!("Capture: {} frames sent", frame_count);
                        }
                    }
                }
                Ok(None) => {
                    // EOF — capture ended
                    info!("Capture thread: EOF after {} frames", frame_count);
                    break;
                }
                Err(e) => {
                    errors += 1;
                    error!("Capture error ({}): {}", errors, e);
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
            if elapsed < frame_interval {
                std::thread::sleep(frame_interval - elapsed);
            }
        }

        info!(
            "Capture thread exiting: {} frames sent, {} errors",
            frame_count, errors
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

    // Resolve config path
    let config_path = resolve_config_path();
    info!("Config path: {}", config_path.display());

    // Ensure config directory exists
    if let Err(e) = ensure_config_dir(&config_path) {
        eprintln!("Failed to create config directory: {}", e);
        std::process::exit(1);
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

    // Create window manager
    let window_config = to_windowing_config(&config.window);
    let wm = WindowManager::new(window_config);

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

    // Create crossbeam channel for frame transfer (bounded: capacity 2 = double buffering)
    // If the main thread is slow, the capture thread drops frames instead of blocking.
    let (frame_tx, frame_rx) = crossbeam::channel::sync_channel(2);

    // Spawn capture thread — it will send frames through frame_tx
    let capture_fps = config.pipeline.fps;
    let capture_handle = spawn_capture_thread(frame_tx, capture_fps);
    info!(
        "Capture thread spawned (target FPS: {}, channel capacity: 2)",
        capture_fps
    );

    // Start the winit event loop
    // The WindowManager's run() method accepts the frame receiver
    // and device state receiver, processing them in the event loop's `about_to_wait`
    info!("Starting winit event loop with capture pipeline...");
    wm.run(frame_rx, device_state_rx);

    // Shutdown sequence
    info!("Shutting down...");

    // Stop the device monitor
    monitor.stop();
    info!("Device monitor stopped");

    // Join the capture thread (it should exit when the capture source ends)
    // Give it a moment to finish gracefully
    if let Err(e) = capture_handle.join() {
        error!("Capture thread panicked: {:?}", e);
    }
    info!("Capture thread joined");

    info!("Shutdown complete");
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

        let config = PipelineConfig::default();
        let result = create_capture(&config);
        assert!(result.is_ok());

        env::remove_var("PROJECT_X_MOCK");
    }

    #[test]
    fn test_create_capture_no_devices_uses_mock() {
        let config = PipelineConfig {
            fps: 30,
            buffer_count: 4,
            latency_target_ms: 15,
            devices: vec![], // No devices
            ..Default::default()
        };
        let result = create_capture(&config);
        assert!(result.is_ok());
    }

    #[test]
    fn test_crossbeam_channel_capacity() {
        // Verify the crossbeam channel works with capacity 2
        let (tx, rx) = crossbeam::channel::sync_channel(2);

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
}
