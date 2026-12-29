//! Start-up step: the capture thread and what it shares with the window.
use crate::capture_loop::{
    open_card,
    spawn_capture_thread,
    CardReturn,
    LatestFrameSender,
    WindowProxy,
    CARD_RETURN_DELAY,
};
#[cfg(feature = "audio")]
use crate::capture_loop::SoundRetry;
use device_manager::AppConfig;
use log::info;
use remote_input::InputRegistry;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};
use windowing::WindowManager;

/// What the capture thread shares with the rest of the program. `main()`
/// keeps it until shutdown. The fields are dropped from top to bottom.
pub(crate) struct RunningCapture {
    pub(crate) handle: std::thread::JoinHandle<()>,
    pub(crate) input_registry: Arc<InputRegistry>,
    pub(crate) redraw_proxy_holder: WindowProxy,
    pub(crate) drop_counter: Arc<AtomicU64>,
    pub(crate) shutdown: Arc<AtomicBool>,
}

/// Start the capture thread. The receiver of its frames goes to
/// `WindowManager::run`.
pub(crate) fn start(
    wm: &mut WindowManager,
    config: &AppConfig,
    initial_feed: usize,
    // The monitor's watch on the capture card's path (plan T8c); the monitor
    // starts before the capture thread, so it can hand it over here.
    card_watch: device_manager::CardWatch,
    #[cfg(feature = "audio")] audio_pipeline: &Arc<Mutex<core_pipeline::audio::AudioPipeline>>,
) -> (RunningCapture, crossbeam::channel::Receiver<windowing::IncomingFrame>) {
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
        Arc::clone(&input_registry),
        crate::drivers::driver_for,
        open_card,
        CardReturn { watch: card_watch, delay: CARD_RETURN_DELAY },
        // Plan T9: the production sound-retry setup — the four waits and the
        // real restart of the sound search.
        #[cfg(feature = "audio")]
        SoundRetry::production(),
        #[cfg(feature = "audio")]
        Arc::clone(audio_pipeline),
    );

    info!(
        "Capture thread spawned (target FPS: {}, channel capacity: 1)",
        config.pipeline.fps
    );

    (
        RunningCapture {
            handle: capture_handle,
            input_registry,
            redraw_proxy_holder,
            drop_counter,
            shutdown,
        },
        frame_rx,
    )
}
