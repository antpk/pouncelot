//! Start-up step: the monitor that notices capture cards coming and going.

use crate::capture_loop::feed_info;
use device_manager::{AppConfig, DeviceMonitor, DeviceRegistry, MonitorHandle};
use log::info;
use windowing::WindowManager;

/// The running monitor. `main()` keeps it until shutdown.
pub(crate) struct RunningMonitor {
    pub(crate) monitor: DeviceMonitor,
    pub(crate) handle: MonitorHandle,
}

/// Give the window its feeds list, then start the monitor's thread. The
/// receiver goes to `WindowManager::run`.
pub(crate) fn start(
    wm: &mut WindowManager,
    registry: DeviceRegistry,
    config: &AppConfig,
) -> (RunningMonitor, std::sync::mpsc::Receiver<windowing::DeviceStateRequest>) {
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
    (RunningMonitor { monitor, handle: monitor_handle }, device_state_rx)
}
