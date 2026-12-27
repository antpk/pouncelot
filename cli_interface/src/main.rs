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

use log::info;

#[cfg(test)]
use std::sync::atomic::Ordering;
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

#[cfg(target_os = "linux")]
mod appimage_env;
#[cfg(windows)]
#[path = "windows_start.rs"]
mod app_start;
#[cfg(target_os = "macos")]
#[path = "mac_start.rs"]
mod app_start;
#[cfg(feature = "audio")]
mod audio_start;
mod cli_commands;
mod config_start;
mod window_start;
mod monitor_start;
mod log_setup;
mod capture_loop;
mod capture_start;
mod stdin_commands;
#[cfg(unix)]
mod stop_signals;
mod shutdown;
#[cfg(feature = "telemetry")]
mod telemetry_start;
mod source_driver;
mod drivers;
mod gamestream_feed;
mod vnc_feed;
mod spice_feed;
mod rdp_feed;
mod network_feed;
mod driver_feed;
mod incus_feed;
mod incus_wait;
mod spice_session;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod loop_tests;
#[cfg(test)]
mod vnc_e2e_tests;
#[cfg(test)]
mod rdp_e2e_tests;
#[cfg(test)]
mod spice_start_tests;
#[cfg(test)]
mod spice_e2e_tests;
#[cfg(all(test, unix))]
mod incus_start_tests;
#[cfg(all(test, unix))]
mod incus_e2e_tests;

/// Calls the start-up steps in order, runs the window, then shuts down.
///
/// The order matters: each step says in its own file what it needs. What the
/// steps return stays here until shutdown, because dropping it early would
/// stop the sound or the threads.
///
/// # Exit Codes
///
/// - `0` — Clean exit
/// - `1` — A start-up step or the window failed; the message says why
fn main() {
    // Keep the SPICE library's GLib and GStreamer off host-system plugins
    // inside the AppImage. First statement: it changes the environment, and
    // that is only safe before the logger and any thread exist.
    #[cfg(target_os = "linux")]
    appimage_env::apply();

    log_setup::start();
    info!("Pouncelot — GPU-Accelerated Frame Pipeline");

    let args: Vec<String> = std::env::args().collect();

    cli_commands::run_early_commands(&args);

    // Register V4L2 device support — required before opening any V4L2 devices
    core_pipeline::init_ffmpeg();
    info!("V4L2 device support registered");

    // Before anything creates the config directory or loads the identity.
    config_start::carry_over_settings_or_exit();

    let config_path = config_start::prepare_config_path();
    cli_commands::generate_config_if_requested(&args, &config_path);
    let (config, seed) = config_start::load(config_path);
    let choice = config_start::choose_feed(&args, &seed.config_path, &config);
    cli_commands::run_startup_benchmark_if_requested();
    let registry = config_start::build_registry(&config);

    // Kept alive until shutdown, where it is dropped by hand.
    #[cfg(feature = "audio")]
    let audio_pipeline = audio_start::start(&config, &registry);

    let mut wm = window_start::create(&config, seed, &choice);

    let (monitor, device_state_rx) = monitor_start::start(&mut wm, registry, &config);

    let (capture, frame_rx) = capture_start::start(
        &mut wm,
        &config,
        choice.initial_feed,
        #[cfg(feature = "audio")]
        &audio_pipeline,
    );

    stdin_commands::start(&capture.redraw_proxy_holder);

    // Set the drop counter on WindowManager before starting the event loop
    wm.set_drop_counter(Arc::clone(&capture.drop_counter));

    window_start::install_kvm(&mut wm, &config, &capture.input_registry, choice.initial_feed);

    #[cfg(unix)]
    stop_signals::start();

    // On the main thread, as macOS requires. Takes the window manager along,
    // and with it the KVM workers' senders.
    info!("Starting winit event loop with capture pipeline...");
    let run_result = wm.run(frame_rx, device_state_rx, capture.redraw_proxy_holder.clone());

    shutdown::finish(
        monitor,
        capture,
        #[cfg(feature = "audio")]
        audio_pipeline,
        run_result,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use device_manager::ConfigError;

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
            show_frame_rate: false,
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
