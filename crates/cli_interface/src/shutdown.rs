//! The last step: stop the threads and free the devices, in a fixed order.
use log::{error, info, warn};
use std::sync::atomic::Ordering;
#[cfg(feature = "audio")]
use std::sync::{Arc, Mutex};

use crate::capture_start::RunningCapture;
use crate::monitor_start::RunningMonitor;

/// Stop everything that is still running, then return, restart or exit with
/// an error. The window and its KVM workers' senders are gone already.
///
/// The parameters are dropped from last to first, after the last line.
pub(crate) fn finish(
    monitor: RunningMonitor,
    capture: RunningCapture,
    #[cfg(feature = "audio")] audio_pipeline: Arc<Mutex<core_pipeline::audio::AudioPipeline>>,
    run_result: Result<(), winit::error::EventLoopError>,
) {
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
    capture.shutdown.store(true, Ordering::Relaxed);
    info!("Shutdown flag set — waiting for capture thread");

    // Give the capture thread time to notice the flag and exit.
    // It checks every ~16ms (at 60fps), so wait up to 500ms.
    for _ in 0..50 {
        if !capture.handle.is_finished() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        } else {
            break;
        }
    }

    // 2. Stop the device monitor
    monitor.monitor.stop();
    // Wait for the monitor thread to exit cleanly.
    if let Err(e) = monitor.handle.stop_and_join() {
        error!("Monitor thread panicked: {:?}", e);
    }
    info!("Device monitor stopped");

    // 3. Join the capture thread. It can be stuck inside a blocking V4L2 call
    //    (e.g. a card with no signal), so bound the wait: if it has not
    //    finished after a further grace period, exit this process directly
    //    rather than hang on join().
    let join_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !capture.handle.is_finished() && std::time::Instant::now() < join_deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if !capture.handle.is_finished() {
        warn!("Capture thread did not exit within the shutdown grace period; exiting without joining it");
        // No restart here: the stalled capture thread may still hold the
        // video device, so the new process could not take it over.
        if windowing::config_save::restart_requested() {
            warn!("Restart requested but skipped: capture thread still holds its device");
        }
        std::process::exit(if run_result.is_err() { 1 } else { 0 });
    }
    if let Err(e) = capture.handle.join() {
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
        crate::app_start::show_error("Pouncelot stopped because of a problem with its window. The log file says more.");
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
