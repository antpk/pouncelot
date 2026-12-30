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

use std::sync::Arc;

#[cfg(target_os = "linux")]
#[path = "startup/appimage_env.rs"]
mod appimage_env;
#[cfg(windows)]
#[path = "startup/windows_start.rs"]
mod app_start;
#[cfg(target_os = "macos")]
#[path = "startup/mac_start.rs"]
mod app_start;
#[cfg(feature = "audio")]
#[path = "startup/audio_start.rs"]
mod audio_start;
#[path = "startup/cli_commands.rs"]
mod cli_commands;
#[path = "startup/config_start.rs"]
mod config_start;
#[path = "startup/window_start.rs"]
mod window_start;
#[path = "startup/monitor_start.rs"]
mod monitor_start;
#[path = "startup/log_setup.rs"]
mod log_setup;
#[path = "feeds/capture_loop.rs"]
mod capture_loop;
#[path = "startup/capture_start.rs"]
mod capture_start;
#[path = "startup/stdin_commands.rs"]
mod stdin_commands;
#[cfg(unix)]
#[path = "startup/stop_signals.rs"]
mod stop_signals;
#[path = "startup/shutdown.rs"]
mod shutdown;

#[path = "feeds/source_driver.rs"]
mod source_driver;
#[path = "feeds/drivers.rs"]
mod drivers;
#[path = "feeds/gamestream_feed.rs"]
mod gamestream_feed;
#[path = "feeds/vnc_feed.rs"]
mod vnc_feed;
#[path = "feeds/spice_feed.rs"]
mod spice_feed;
#[path = "feeds/rdp_feed.rs"]
mod rdp_feed;
#[path = "feeds/network_feed.rs"]
mod network_feed;
#[path = "feeds/driver_feed.rs"]
mod driver_feed;
#[path = "feeds/incus_feed.rs"]
mod incus_feed;
#[path = "feeds/incus_wait.rs"]
mod incus_wait;
#[path = "feeds/spice_session.rs"]
mod spice_session;
#[cfg(test)]
#[path = "tests/test_support.rs"]
mod test_support;
#[cfg(test)]
#[path = "tests/loop_tests.rs"]
mod loop_tests;
#[cfg(test)]
#[path = "tests/vnc_e2e_tests.rs"]
mod vnc_e2e_tests;
#[cfg(test)]
#[path = "tests/rdp_e2e_tests.rs"]
mod rdp_e2e_tests;
#[cfg(test)]
#[path = "tests/spice_start_tests.rs"]
mod spice_start_tests;
#[cfg(test)]
#[path = "tests/spice_e2e_tests.rs"]
mod spice_e2e_tests;
#[cfg(test)]
#[path = "tests/incus_start_tests.rs"]
mod incus_start_tests;
#[cfg(all(test, unix))]
#[path = "tests/incus_e2e_tests.rs"]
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
    // The first line names the version and the system, in plain ASCII: a long
    // dash once showed up broken in the Windows log.
    let os = match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    };
    info!("Pouncelot {} ({})", env!("CARGO_PKG_VERSION"), os);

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
        // The monitor started above, so its card watch exists already.
        monitor.monitor.card_watch(),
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
