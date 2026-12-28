//! Start-up step: end cleanly on SIGINT and SIGTERM (Linux and macOS).
use log::{error, info};

/// Start the thread that turns these signals into a normal shutdown.
pub(crate) fn start() {
    // Register SIGINT/SIGTERM handler so `kill` can gracefully stop the app.
    // The signal handler wakes up the winit event loop via Shutdown command,
    // and sets the shutdown flag so the capture thread exits cleanly.
    // Register SIGINT/SIGTERM via signal-hook's background-thread approach.
    // Windows has no such signals: there the app ends through its window.
    let proxy_holder = windowing::SIGNAL_PROXY.clone();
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
}
