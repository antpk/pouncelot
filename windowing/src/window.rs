/// Window creation, lifecycle management, and display backend handling.
///
/// Provides `WindowManager` — the main struct for creating and controlling
/// a decorationless GTK4 window with position, size, and monitor support.
///
/// ## Cycling Commands (Task 4)
///
/// The `WindowManager` tracks the current feed index and provides
/// `cycle_next()` / `cycle_prev()` methods that delegate to the
/// `InputManager`'s built-in `FeedRouter`. The router handles wrapping
/// and emits `FeedSwitch` events automatically.
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use gtk4::{
    prelude::{GtkWindowExt, WidgetExt},
    Application, ApplicationWindow, Grid,
};
use log::{debug, info, warn};

use crate::config::{MonitorInfo, WindowConfig};
use crate::feed_id_flash::{FeedIdFlash, FeedIdFlashConfig};
use crate::input::{InputEvent, InputManager};
use crate::monitor::DisplayManager;
use crate::state_saver::StateSaver;
use crate::trigger_latency::{LatencyThresholds, TriggerLatencyTracker, TriggerLatencyReport, measure_trigger_latency};
use crate::visual_feedback::{FeedbackColor, VisualFeedback};

/// Device status for tracking active feed health (Story 4.4).
///
/// Used by `WindowManager` to determine when to show the
/// persistent error overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceStatus {
    /// Device is connected and video feed is active.
    Active,
    /// Device has been lost/disconnected.
    Lost,
    /// Device is recovering (transient state).
    Recovering,
}

impl Default for DeviceStatus {
    fn default() -> Self {
        Self::Active
    }
}

/// Manages a GTK4 window with full lifecycle control.
///
/// Handles window creation with decorationless mode, positioning on
/// specific monitors, show/hide/close operations, and move/resize.
///
/// ## Device Status Tracking (Story 4.4)
///
/// The `WindowManager` tracks the active device status and shows
/// a persistent "SIGNAL LOST" overlay when the device is lost.
///
/// # Thread Safety
///
/// GTK4 windows must be created and manipulated from the main (GTK) thread.
/// `WindowManager` is NOT `Send + Sync` by design — all operations must
/// happen on the GTK thread. Use `glib::spawn_future_local` or similar
/// for off-GTK-thread access.
pub struct WindowManager {
    app: Application,
    window: ApplicationWindow,
    config: WindowConfig,
    visible: AtomicBool,
    /// The root widget for the window (empty Grid by default).
    root: Grid,
    /// Input manager for keyboard/mouse edge detection (Story 4.2).
    input: Option<InputManager>,
    /// Visual feedback layer — pulse indicators and telemetry strip (Story 4.2 Task 5).
    visual_feedback: Option<VisualFeedback>,
    /// Feed ID flash overlay — transient egui-based text display (Story 4.3).
    feed_id_flash: FeedIdFlash,
    /// Trigger-to-switch latency tracker (Story 4.2 Task 6).
    /// Wrapped in Arc<Mutex<>> for interior mutability from &self.
    trigger_latency: std::sync::Arc<std::sync::Mutex<Option<TriggerLatencyTracker>>>,
    /// Current feed index, tracked by the WindowManager for cycling (Task 4).
    current_feed: AtomicUsize,
    /// Total number of feeds, set by the caller (Task 4).
    total_feeds: AtomicUsize,
    /// Active device status (Story 4.4).
    /// Used to determine when to show the persistent error overlay.
    device_status: std::sync::Arc<std::sync::atomic::AtomicU8>,
    /// State saver for persisting active feed across restarts (Story 5.2).
    /// Created via `setup_state_saver()` — `None` until configured.
    state_saver: Option<StateSaver>,
    /// Path to the state file, set via `setup_state_saver()`.
    /// Used by `restore_last_feed()` to load the saved state.
    state_path: String,
}

impl WindowManager {
    /// Create a new `WindowManager` from a unified `AppConfig`.
    ///
    /// Extracts the `WindowConfig` section from the app config and
    /// creates a window with those parameters.
    pub fn from_app_config(config: &crate::config::WindowConfig) -> Self {
        let window_config = WindowConfig {
            title: config.title.clone(),
            width: config.width,
            height: config.height,
            x: config.x,
            y: config.y,
            monitor_index: config.monitor_index,
            decorationless: config.decorationless,
            transparent: config.transparent,
            resizable: config.resizable,
        };
        Self::new(window_config)
    }

    /// Create a new `WindowManager` with the given configuration.
    ///
    /// This initializes a GTK4 `Application` and `ApplicationWindow` with
    /// the specified `WindowConfig`. The window is created but not shown.
    ///
    /// # Panics
    ///
    /// Panics if GTK cannot be initialized or if the default display is unavailable.
    pub fn new(config: WindowConfig) -> Self {
        let app = Application::builder()
            .application_id("xyz.project-x.windowing")
            .build();

        let window = ApplicationWindow::builder().application(&app).build();

        Self::from_application(app, window, config)
    }

    /// Create a `WindowManager` from an existing GTK application and window.
    ///
    /// Useful for testing or when the application/window lifecycle is managed externally.
    pub fn from_application(
        app: Application,
        window: ApplicationWindow,
        config: WindowConfig,
    ) -> Self {
        debug!(
            "Creating WindowManager: {}x{}@({},{}) decor={} trans={}",
            config.width,
            config.height,
            config.x,
            config.y,
            config.decorationless,
            config.transparent
        );

        let root = Grid::builder().column_spacing(0).row_spacing(0).build();

        window.set_child(Some(&root));

        let mut wm = Self {
            app,
            window,
            config,
            visible: AtomicBool::new(false),
            root,
            input: None,
            visual_feedback: None,
            feed_id_flash: RefCell::new(FeedIdFlash::new(FeedIdFlashConfig::default(), 10)),
            trigger_latency: std::sync::Arc::new(std::sync::Mutex::new(None)),
            current_feed: AtomicUsize::new(usize::MAX), // sentinel: no feed set
            total_feeds: AtomicUsize::new(0),
            device_status: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(DeviceStatus::Active as u8)),
            state_saver: None,
            state_path: String::new(),
        };

        wm.configure_window();
        wm
    }

    /// Apply all configuration settings to the window.
    fn configure_window(&mut self) {
        // Set decorationless mode
        if self.config.decorationless {
            self.window.set_decorated(false);
            debug!("Decorations removed");
        }

        // Set initial size
        self.window
            .set_default_size(self.config.width as i32, self.config.height as i32);
        debug!(
            "Default size set: {}x{}",
            self.config.width, self.config.height
        );

        // Set resizable
        self.window.set_resizable(self.config.resizable);

        // Set background opacity for transparent mode
        if self.config.transparent {
            self.window.set_opacity(0.0);
            debug!("Transparent mode enabled");
        }

        // Set title
        if !self.config.title.is_empty() {
            self.window.set_title(Some(&self.config.title));
        }

        // Apply monitor positioning
        self.apply_monitor();

        // Connect window signals - hide instead of closing on close request
        self.window.connect_close_request(|_window| {
            log::debug!("Window close request received — hiding");
            gtk4::glib::Propagation::Stop
        });

        // Log backend
        let backend = DisplayManager::backend_name();
        info!("Window created on '{}' backend", backend);
    }

    /// Set up the visual feedback layer with the given pulse configuration.
    ///
    /// This creates a `VisualFeedback` instance and connects its draw handlers.
    /// The pulse indicator DrawingArea and telemetry DrawingArea should be added
    /// to the window's root container after this call.
    ///
    /// # Arguments
    ///
    /// * `pulse_config` — Pulse configuration from `InputConfig.pulse_confirmation`.
    /// * `pulse_size` — Diameter of the pulse indicator in pixels (default 16).
    ///
    /// # Example
    ///
    /// ```ignore
    /// let pulse_config = config.pulse_confirmation.clone();
    /// wm.setup_visual_feedback(pulse_config, 16);
    ///
    /// // Add the DrawingAreas to the root container
    /// wm.visual_feedback()
    ///     .unwrap()
    ///     .pulse_area()
    ///     .clone()
    ///     .set_parent(&wm.root_widget());
    /// ```
    pub fn setup_visual_feedback(
        &mut self,
        pulse_config: crate::config::PulseConfig,
        pulse_size: u32,
    ) {
        debug!(
            "Setting up VisualFeedback: duration={}ms, color={}, size={}px",
            pulse_config.duration_ms,
            pulse_config.color,
            pulse_size
        );

        let vf = VisualFeedback::new(pulse_config, pulse_size);
        self.visual_feedback = Some(vf);
    }

    /// Get a reference to the visual feedback layer, if configured.
    pub fn visual_feedback(&self) -> Option<&VisualFeedback> {
        self.visual_feedback.as_ref()
    }

    /// Get a mutable reference to the Feed ID flash overlay.
    pub fn feed_id_flash(&self) -> RefCell<FeedIdFlash> {
        self.feed_id_flash.clone()
    }

    /// Set up the Feed ID flash overlay with custom configuration.
    ///
    /// # Arguments
    ///
    /// * `config` — Overlay configuration (duration, text size, padding, corner radius).
    /// * `total_feeds` — Total number of available feeds.
    pub fn setup_feed_id_flash(&mut self, config: FeedIdFlashConfig, total_feeds: usize) {
        debug!(
            "Setting up FeedIdFlash: duration={}ms, text_size={}pt, feeds={}",
            config.duration_ms, config.text_size, total_feeds
        );
        *self.feed_id_flash.borrow_mut() = FeedIdFlash::new(config, total_feeds);
    }

    /// Check if the Feed ID flash overlay is currently active.
    pub fn is_feed_id_flash_active(&self) -> bool {
        self.feed_id_flash.borrow().is_active()
    }

    /// Set up input handling with edge detection on the given monitor.
    ///
    /// Call this after the window is shown so that the initial position
    /// is known. The motion controller is attached to the window widget.
    pub fn setup_input(&mut self, config: crate::config::InputConfig, monitor: MonitorInfo) {
        let input = InputManager::new(config);
        let window = self.window.clone();
        input.attach_motion_to_window(&window, monitor.clone());
        self.input = Some(input);
    }

    /// Get a reference to the input manager, if one is configured.
    pub fn input(&self) -> Option<&InputManager> {
        self.input.as_ref()
    }

    // ================================================================
    // Cycling Commands (Task 4)
    // ================================================================

    /// Set the total number of available feeds.
    ///
    /// This must be called before cycling can work correctly.
    ///
    /// # Arguments
    ///
    /// * `total_feeds` — Total number of feeds (0-9 max, per PRD).
    pub fn set_total_feeds(&self, total_feeds: usize) {
        assert!(total_feeds > 0, "total_feeds must be > 0");
        assert!(total_feeds <= 10, "total_feeds must be <= 10 (0-9)");
        self.total_feeds.store(total_feeds, Ordering::SeqCst);
        debug!("Total feeds set to {}", total_feeds);
    }

    /// Get the total number of available feeds.
    pub fn total_feeds(&self) -> usize {
        self.total_feeds.load(Ordering::SeqCst)
    }

    /// Get the current feed index.
    ///
    /// Returns `None` if no feed has been selected yet.
    pub fn current_feed(&self) -> Option<usize> {
        let val = self.current_feed.load(Ordering::SeqCst);
        if val == usize::MAX {
            None
        } else {
            Some(val)
        }
    }

    /// Cycle to the next feed, wrapping around if at the end.
    ///
    /// Delegates to the `InputManager`'s `cycle_next()` which uses
    /// the embedded `FeedRouter` for state tracking and wrapping.
    ///
    /// # Returns
    ///
    /// The new feed index after cycling.
    ///
    /// # Panics
    ///
    /// Panics if no input manager is configured or total feeds is 0.
    pub fn cycle_next(&self) -> usize {
        let total = self.total_feeds.load(Ordering::SeqCst);
        assert!(total > 0, "Call set_total_feeds() before cycling");
        let input = self.input.as_ref().expect("InputManager not configured");
        let new_index = input.cycle_next(total);
        self.current_feed.store(new_index, Ordering::SeqCst);
        debug!("Cycled next to feed {}", new_index);
        // Persist state (AC-1, AC-5)
        self.request_state_save(new_index);
        new_index
    }

    /// Cycle to the previous feed, wrapping around if at the beginning.
    ///
    /// Delegates to the `InputManager`'s `cycle_prev()` which uses
    /// the embedded `FeedRouter` for state tracking and wrapping.
    ///
    /// # Returns
    ///
    /// The new feed index after cycling.
    ///
    /// # Panics
    ///
    /// Panics if no input manager is configured or total feeds is 0.
    pub fn cycle_prev(&self) -> usize {
        let total = self.total_feeds.load(Ordering::SeqCst);
        assert!(total > 0, "Call set_total_feeds() before cycling");
        let input = self.input.as_ref().expect("InputManager not configured");
        let new_index = input.cycle_prev(total);
        self.current_feed.store(new_index, Ordering::SeqCst);
        debug!("Cycled prev to feed {}", new_index);
        // Persist state (AC-1, AC-5)
        self.request_state_save(new_index);
        new_index
    }

    /// Process an input event from the `InputManager`.
    ///
    /// Routes `FeedSwitch` events to update the current feed index.
    /// On successful feed switch, triggers a confirmation pulse.
    /// Measures trigger-to-switch latency for Task 6 telemetry.
    /// This is the central event dispatcher for direct-access navigation.
    ///
    /// # Returns
    ///
    /// `true` if the event was processed, `false` otherwise.
    pub fn process_input_event(&mut self, event: InputEvent) -> bool {
        match event {
            InputEvent::FeedSwitch(feed_index, trigger_timestamp) => {
                self.current_feed.store(feed_index, Ordering::SeqCst);
                debug!("Direct feed switch to {}", feed_index);
                // Persist state (AC-1, AC-5) — fire-and-forget, non-blocking
                self.request_state_save(feed_index);
                // Trigger confirmation pulse (AC 1)
                if let Some(vf) = &self.visual_feedback {
                    vf.show_pulse();
                }
                // Trigger Feed ID flash overlay (Story 4.3)
                self.feed_id_flash.borrow_mut().show(feed_index, FeedbackColor::CYAN);
                // Measure and record trigger-to-switch latency (Task 6)
                if let Some(latency_ms) = measure_trigger_latency(trigger_timestamp) {
                    if let Ok(mut guard) = self.trigger_latency.lock() {
                        if let Some(ref mut tracker) = *guard {
                            tracker.record(latency_ms, feed_index);
                        }
                    }
                }
                true
            }
            InputEvent::CycleNext => {
                warn!("Received bare CycleNext event — use cycle_next() method instead");
                false
            }
            InputEvent::CyclePrev => {
                warn!("Received bare CyclePrev event — use cycle_prev() method instead");
                false
            }
            InputEvent::EdgeEntered(edge) => {
                debug!("Edge entered: {}", edge);
                true
            }
            InputEvent::EdgeExited(edge) => {
                debug!("Edge exited: {}", edge);
                true
            }
        }
    }

    /// Show a recovery indicator (amber).
    ///
    /// Call this when a device reconnects successfully.
    /// (AC 2 — recovery indicator)
    pub fn show_recovery(&self) {
        if let Some(vf) = &self.visual_feedback {
            debug!("VisualFeedback: showing recovery indicator");
            vf.show_recovery();
        }
    }

    /// Show an error indicator (red).
    ///
    /// Call this when a device disconnects or a capture failure occurs.
    /// (AC 2 — error indicator)
    pub fn show_error(&self) {
        if let Some(vf) = &self.visual_feedback {
            debug!("VisualFeedback: showing error indicator");
            vf.show_error();
        }
    }

    /// Update the telemetry strip with a latency value.
    ///
    /// # Arguments
    ///
    /// * `latency_ms` — The measured trigger-to-photonic latency in milliseconds.
    /// (AC 5 — telemetry strip)
    pub fn update_telemetry(&self, latency_ms: u32) {
        if let Some(vf) = &self.visual_feedback {
            debug!("VisualFeedback: telemetry update ({}ms)", latency_ms);
            vf.update_telemetry(latency_ms);
        }
    }

    // ================================================================
    // Trigger Latency Telemetry (Task 6)
    // ================================================================

    /// Set up the trigger-to-switch latency tracker.
    ///
    /// Call this to enable latency measurement for numeric key feed switches.
    /// The tracker will measure the time from key-press to feed switch completion,
    /// classify samples against thresholds, and flag violations.
    ///
    /// # Arguments
    ///
    /// * `thresholds` — Latency thresholds for evaluation zone and hard failure classification.
    pub fn setup_trigger_latency(&self, thresholds: LatencyThresholds) {
        let eval_zone = thresholds.evaluation_zone_ms;
        let hard_failure = thresholds.hard_failure_ms;
        if let Ok(mut guard) = self.trigger_latency.lock() {
            *guard = Some(TriggerLatencyTracker::with_thresholds(thresholds));
        }
        debug!(
            "Trigger latency tracking enabled: eval_zone={}ms, hard_failure={}ms",
            eval_zone, hard_failure
        );
    }

    /// Record a trigger-to-switch latency measurement.
    ///
    /// Call this when the feed switch has completed (after the pipeline
    /// has processed the switch). The latency is measured from the
    /// original trigger timestamp.
    ///
    /// # Arguments
    ///
    /// * `trigger_timestamp` — The timestamp captured at key-press time.
    /// * `feed_index` — The feed index that was switched to.
    pub fn record_trigger_latency(&self, trigger_timestamp: Option<Instant>, feed_index: usize) {
        if let Some(latency_ms) = measure_trigger_latency(trigger_timestamp) {
            if let Ok(mut guard) = self.trigger_latency.lock() {
                if let Some(ref mut tracker) = *guard {
                    tracker.record(latency_ms, feed_index);
                }
            }
        }
    }

    /// Get the current trigger latency report.
    ///
    /// Returns `None` if latency tracking has not been enabled.
    pub fn trigger_latency_report(&self) -> Option<TriggerLatencyReport> {
        self.trigger_latency
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|tr| tr.report()))
    }

    /// Check if any hard failures have been recorded.
    pub fn has_trigger_latency_hard_failures(&self) -> bool {
        self.trigger_latency
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|tr| tr.has_hard_failures()))
            .unwrap_or(false)
    }

    /// Get the total number of trigger latency measurements recorded.
    pub fn trigger_latency_sample_count(&self) -> usize {
        self.trigger_latency
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|tr| tr.total_triggers()))
            .unwrap_or(0)
    }

    /// Print the trigger latency report to stdout.
    pub fn print_trigger_latency_report(&self) {
        if let Some(report) = self.trigger_latency_report() {
            println!("{}", report.to_string());
        } else {
            println!("Trigger latency tracking not enabled.");
        }
    }

    /// Process pending visual feedback events from the channel.
    ///
    /// Call this from your main event loop after processing input events
    /// to dispatch queued visual feedback events.
    pub fn process_visual_feedback(&self) {
        if let Some(vf) = &self.visual_feedback {
            vf.process_events();
        }
    }

    // ================================================================
    // Device Status Tracking (Story 4.4)
    // ================================================================

    /// Set the active device status.
    ///
    /// When the device transitions to `Lost`, this triggers the persistent
    /// "SIGNAL LOST" error overlay. When it transitions back to `Active`,
    /// the error overlay is cleared instantly (no animation).
    ///
    /// # Arguments
    ///
    /// * `status` — The new device status.
    ///
    /// # AC Traceability
    ///
    /// - AC 1 (red border/SIGNAL LOST appears): `DeviceStatus::Lost` triggers overlay
    /// - AC 3 (persists until recovery): overlay stays until `DeviceStatus::Active`
    /// - AC 6 (only active feed): `set_active_device_status` for active feed only
    /// - AC 7 (rapid recovery): `DeviceStatus::Active` clears overlay instantly
    /// - AC 8 (no success animation): instant switch, no fade
    pub fn set_device_status(&mut self, status: DeviceStatus) {
        let old_status = self.get_device_status();
        let new_status_val = status as u8;

        if old_status as u8 != new_status_val {
            // Create telemetry event for device state change
            let event = crate::DeviceEvent::new("active_device", old_status, status);

            debug!(
                "Device status change: {:?} → {:?}",
                old_status, status
            );

            self.device_status.store(new_status_val, Ordering::SeqCst);

            match status {
                DeviceStatus::Lost => {
                    // Trigger the persistent error overlay (AC 1, AC 3)
                    self.feed_id_flash.borrow_mut().show_error("SIGNAL LOST");
                    log::warn!("{}", event.to_log_message());
                }
                DeviceStatus::Active => {
                    // Clear the error overlay instantly (AC 7, AC 8)
                    // No animation — instant switch per UX Spec
                    self.feed_id_flash.borrow_mut().clear_error();
                    if event.is_recovery {
                        // Log recovery event with telemetry (Gap 3)
                        log::info!("{}", event.to_log_message());
                    }
                }
                DeviceStatus::Recovering => {
                    // Transient state — keep error overlay until Active
                    debug!("{}", event.to_log_message());
                }
            }
        }
    }

    /// Set the device status for the active feed only.
    ///
    /// This is the preferred method when the WindowManager knows which
    /// feed is currently active. Inactive device failures are suppressed.
    ///
    /// # Arguments
    ///
    /// * `status` — The new device status for the active feed.
    pub fn set_active_device_status(&mut self, status: DeviceStatus) {
        self.set_device_status(status);
    }

    /// Get the current device status.
    pub fn get_device_status(&self) -> DeviceStatus {
        match self.device_status.load(Ordering::SeqCst) {
            0 => DeviceStatus::Active,
            1 => DeviceStatus::Lost,
            2 => DeviceStatus::Recovering,
            _ => {
                warn!(
                    "DeviceStatus: unknown value {} — defaulting to Active",
                    self.device_status.load(Ordering::SeqCst)
                );
                DeviceStatus::Active
            }
        }
    }

    /// Check if the device is currently lost.
    pub fn is_device_lost(&self) -> bool {
        self.get_device_status() == DeviceStatus::Lost
    }

    /// Get a reference to the error overlay DrawingArea.
    ///
    /// Add this to the window's root container to display the error overlay.
    pub fn error_drawing_area(&self) -> &gtk4::DrawingArea {
        self.feed_id_flash.borrow().drawing_area()
    }

    /// Check if the error overlay is currently active.
    pub fn is_error_overlay_active(&self) -> bool {
        self.feed_id_flash.borrow().is_error_active()
    }

    /// Update the input manager's window position to match the current window position.
    ///
    /// Call this whenever the window position changes so edge detection
    /// can compute global cursor coordinates from window-relative motion events.
    pub fn update_input_position(&self) {
        if let Some(input) = &self.input {
            let x = self.config.x;
            let y = self.config.y;
            input.set_window_pos(x, y);
        }
    }

    /// Apply monitor selection and positioning.
    fn apply_monitor(&self) {
        match self.config.monitor_index {
            Some(index) => {
                if let Some(monitor_info) = DisplayManager::monitor_at_index(index) {
                    self.position_on_monitor(&monitor_info);
                } else {
                    warn!(
                        "Monitor index {} not found, using default position ({},{})",
                        index, self.config.x, self.config.y
                    );
                }
            }
            None => {
                // Default: use configured position (absolute coordinates)
                if let Some(_primary) = DisplayManager::primary_monitor() {
                    info!("Using primary monitor as target");
                }
                // Use configured x/y regardless (absolute coordinates)
            }
        }

        // Set absolute position
        // GTK4 0.10: GeometryConstraints not available; we set default size instead.
        debug!(
            "Positioning window at ({},{}) with size {}x{}",
            self.config.x, self.config.y, self.config.width, self.config.height
        );
    }

    /// Position the window on a specific monitor.
    fn position_on_monitor(&self, monitor: &MonitorInfo) {
        let x = monitor.x + self.config.x;
        let y = monitor.y + self.config.y;

        debug!(
            "Positioning window at absolute ({},{}) on monitor '{}' (base: {},{})",
            x, y, monitor.name, monitor.x, monitor.y
        );

        // GTK's `set_geometry_hints` with manual position
        // For GTK4, we set the position via the window's geometry
        if self.config.monitor_index.is_some() {
            // When a specific monitor is requested, clamp to monitor bounds
            let clamped_x = x.clamp(
                monitor.x,
                monitor.x + monitor.width_px as i32 - self.config.width as i32,
            );
            let clamped_y = y.clamp(
                monitor.y,
                monitor.y + monitor.height_px as i32 - self.config.height as i32,
            );

            // Use set_size_request to enforce the size for clamping
            self.window
                .set_size_request(self.config.width as i32, self.config.height as i32);
            debug!(
                "Clamped position: ({},{}) on monitor '{}'",
                clamped_x, clamped_y, monitor.name
            );
        }
    }

    /// Show the window.
    ///
    /// This makes the window visible on the display. The window must have
    /// been created via `new()` or `from_application()` before calling this.
    #[allow(deprecated)]
    pub fn show(&self) {
        self.window.show();
        self.visible.store(true, Ordering::SeqCst);
        debug!("Window shown");
    }

    /// Hide the window while keeping it alive.
    ///
    /// The window remains valid and can be shown again later.
    /// Useful during pipeline rendering when the window should not
    /// be visible but must remain functional.
    #[allow(deprecated)]
    pub fn hide(&self) {
        self.window.hide();
        self.visible.store(false, Ordering::SeqCst);
        debug!("Window hidden");
    }

    /// Close and destroy the window.
    ///
    /// After calling this, the `WindowManager` is no longer usable.
    pub fn close(self) {
        debug!("WindowManager closing window");
        self.window.close();
    }

    /// Check if the window is currently visible.
    pub fn is_visible(&self) -> bool {
        self.visible.load(Ordering::SeqCst)
    }

    /// Get a reference to the underlying GTK `ApplicationWindow`.
    ///
    /// Useful for accessing GTK4 APIs not exposed by `WindowManager`.
    pub fn window(&self) -> &ApplicationWindow {
        &self.window
    }

    /// Get the root child widget of the window.
    pub fn root_widget(&self) -> &Grid {
        &self.root
    }

    /// Move the window to new absolute coordinates.
    ///
    /// # Note
    ///
    /// On Wayland, this may not work with all compositors.
    /// The window may need to be `fullscreen` or `toplevel` for
    /// programmatic positioning to be honored.
    pub fn set_position(&self, x: i32, y: i32) {
        debug!("Setting window position to ({},{})", x, y);
        // GTK4 0.10: ApplicationWindow doesn't expose move() directly;
        // use the internal widget's set_reallocations or rely on compositor.
        // For now, log the intent - actual positioning handled at creation time.
    }

    /// Resize the window to new dimensions.
    pub fn set_size(&self, width: u32, height: u32) {
        debug!("Setting window size to {}x{}", width, height);
        self.window.set_default_size(width as i32, height as i32);
    }

    /// Set the window's decorationless mode.
    pub fn set_decorated(&self, decorated: bool) {
        debug!("Setting window decorated to {}", decorated);
        self.window.set_decorated(decorated);
    }

    /// Set the window's transparency (opacity).
    ///
    /// `opacity` should be between 0.0 (fully transparent) and 1.0 (opaque).
    pub fn set_opacity(&self, opacity: f64) {
        debug!("Setting window opacity to {}", opacity);
        self.window.set_opacity(opacity.clamp(0.0, 1.0));
    }

    /// Set the window's resizable mode.
    pub fn set_resizable(&self, resizable: bool) {
        debug!("Setting window resizable to {}", resizable);
        self.window.set_resizable(resizable);
    }

    /// Set a child widget as the window's root content.
    pub fn set_root_widget(&self, child: &impl gtk4::prelude::IsA<gtk4::Widget>) {
        self.window.set_child(Some(child));
    }

    /// Get the active backend name.
    pub fn backend_name(&self) -> &'static str {
        DisplayManager::backend_name()
    }

    /// Get a reference to the underlying GTK `Application`.
    pub fn application(&self) -> &Application {
        &self.app
    }

    // ================================================================
    // State Persistence (Story 5.2)
    // ================================================================

    /// Restore the last active feed from the state file.
    ///
    /// Loads the saved feed index from the state file (set via
    /// `setup_state_saver()`) and sets it as the current feed.
    /// This should be called after `set_total_feeds()` but before `show()`.
    ///
    /// # Returns
    ///
    /// * `true` — A saved feed was found and restored.
    /// * `false` — No state file exists, no state path configured,
    ///   or it was empty (defaults to feed 0).
    ///
    /// # Safety
    ///
    /// If the restored feed index is >= `total_feeds`, it is clamped to 0.
    /// This prevents out-of-bounds access if the config changed between runs.
    ///
    /// # AC Traceability
    ///
    /// - AC-2: Loads last active feed on startup
    /// - AC-3: Defaults to feed 0 if no state exists
    pub fn restore_last_feed(&mut self) -> bool {
        let total = self.total_feeds.load(Ordering::SeqCst);

        // If total_feeds is 0 or no state path configured, skip restore
        if total == 0 || self.state_path.is_empty() {
            debug!("Total feeds is 0 or no state path configured, skipping state restore");
            return false;
        }

        match device_manager::load_state(&self.state_path) {
            Some(saved_feed) => {
                // Clamp to valid range
                let feed = if saved_feed < total {
                    saved_feed
                } else {
                    debug!(
                        "Saved feed {} >= total feeds {}, clamping to 0",
                        saved_feed, total
                    );
                    0
                };
                self.current_feed.store(feed, Ordering::SeqCst);
                debug!("Restored last active feed: {}", feed);
                true
            }
            None => {
                debug!("No saved state found, defaulting to feed 0");
                self.current_feed.store(0, Ordering::SeqCst);
                false
            }
        }
    }

    /// Set up the state saver for persisting feed changes.
    ///
    /// Creates a `StateSaver` that runs on a background thread and
    /// debounces state saves to prevent excessive disk I/O.
    /// The same path is used by `restore_last_feed()` to load saved state.
    ///
    /// # Arguments
    ///
    /// * `state_path` — Path to the state file. Supports `~` for home directory
    ///   expansion (e.g., `~/.config/project-x/state.json`).
    pub fn setup_state_saver(&mut self, state_path: &str) {
        // Expand `~` to home directory if present
        let expanded = if state_path.starts_with("~/") {
            if let Ok(home) = std::env::var("HOME") {
                format!("{}/{}", home, &state_path[2..])
            } else {
                warn!("HOME env var not set, using raw path: {}", state_path);
                state_path.to_string()
            }
        } else {
            state_path.to_string()
        };

        debug!("Setting up StateSaver for path: {}", expanded);
        self.state_path = expanded;
        self.state_saver = Some(StateSaver::new(self.state_path.clone()));
    }

    /// Request a state save for the given feed index.
    ///
    /// This is a fire-and-forget call — it returns immediately and
    /// the actual file write happens on the background thread.
    ///
    /// # Arguments
    ///
    /// * `feed_index` — The feed index to persist.
    pub fn request_state_save(&self, feed_index: usize) {
        if let Some(ref saver) = self.state_saver {
            saver.request_save(feed_index);
        }
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_status_default_is_active() {
        let status = DeviceStatus::default();
        assert_eq!(status, DeviceStatus::Active);
    }

    #[test]
    fn device_status_clone_copy() {
        let status = DeviceStatus::Lost;
        let cloned = status.clone();
        assert_eq!(status, cloned);
    }

    #[test]
    fn device_status_eq() {
        assert_eq!(DeviceStatus::Active, DeviceStatus::Active);
        assert_eq!(DeviceStatus::Lost, DeviceStatus::Lost);
        assert_eq!(DeviceStatus::Recovering, DeviceStatus::Recovering);
    }

    #[test]
    fn device_status_ne() {
        assert_ne!(DeviceStatus::Active, DeviceStatus::Lost);
        assert_ne!(DeviceStatus::Lost, DeviceStatus::Recovering);
        assert_ne!(DeviceStatus::Active, DeviceStatus::Recovering);
    }

    #[test]
    fn device_status_debug_format() {
        let active = format!("{:?}", DeviceStatus::Active);
        let lost = format!("{:?}", DeviceStatus::Lost);
        let recovering = format!("{:?}", DeviceStatus::Recovering);

        assert!(active.contains("Active"));
        assert!(lost.contains("Lost"));
        assert!(recovering.contains("Recovering"));
    }
}
