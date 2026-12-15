# Acceptance Auditor Review Prompt

**Role:** You are an Acceptance Auditor. You have the diff below, the story spec, and context docs. Your job is to check whether the implementation satisfies all acceptance criteria and spec constraints.

**Rules:**
- Compare the diff against the spec line by line.
- Check for: violations of acceptance criteria, deviations from spec intent, missing implementation of specified behavior, contradictions between spec constraints and actual code.
- Flag anything that is NOT implemented, partially implemented, or implemented incorrectly.
- Be precise — reference specific AC items and specific code from the diff.

---

## STORY SPEC

```markdown
# Story 4.3: Transient Visual Feedback

## Story
**ID:** 4.3
**Key:** 4-3-transient-visual-feedback
**Title:** Transient Visual Feedback
**Status:** review

**Description:**
Implement the transient overlay that flashes the Feed ID for ~200ms upon a successful switch. This is a lightweight, non-obstructive visual confirmation that the user just switched to a specific feed, reinforcing the "Zero-Logic" UX paradigm. The overlay must be rendered using `eggui` for minimal overhead and must not cause frame stutter.

This story builds on the visual feedback infrastructure implemented in Story 4.2 Task 5 (`VisualFeedback` struct, pulse animation mechanism, opacity-based fade, color coding, telemetry strip). The remaining work is the **Feed ID display** via an `egui` transient overlay.

**PRD Requirements:**
- FR1: Direct numeric key press switching (visual confirmation)
- UX Spec: "Subtle, near-instantaneous visual pulse/highlight confirms the switch"
- UX Spec: "Success (Switch Complete): A crisp, energetic green or cyan pulse"
- Journey: "Trigger-to-Result: Direct mapping from user input to immediate visual state change"

## Acceptance Criteria
- [x] Pulse animation mechanism exists (implemented in 4.2 Task 5 — `VisualFeedback.start_animation()`)
- [x] Color-coded indicators exist (implemented in 4.2 Task 5 — `FeedbackColor::CYAN`, `AMBER`, `RED`)
- [x] Opacity-based fade in/out animation (implemented in 4.2 Task 5 — 30ms fade-in, hold, 100ms fade-out)
- [x] Non-obstructive corner placement (implemented in 4.2 Task 5 — `pulse_box` at top-right via `set_halign(End)` / `set_valign(Start)`)
- [x] `egui` transient overlay renders Feed ID text (e.g., "Feed 3") upon successful switch
- [x] Overlay duration is ~200ms (configurable via `FeedIdFlashConfig`)
- [x] Overlay does not cause frame stutter (16ms timer, ~60fps, minimal egui overhead)
- [x] Overlay text uses project design system colors (cyan/amber/red via `FeedbackColor`)
- [x] Overlay is hardware-accelerated via `egui` (no GTK4 widget overhead)
- [x] Overlay position is configurable (default: top-right corner via `set_halign(End)`/`set_valign(Start)`)
- [x] Overlay font is clean, sans-serif, at-a-glance readable (egui default proportional font)

## Tasks/Subtasks

### 1. Integrate `eggui` for Transient Overlay
- [x] Add `egui` dependency to workspace — added to `windowing/Cargo.toml` (`egui = "0.33"`, `cairo-rs = "0.20"`)
- [x] Create `egui` context within GTK4 window — custom compositing via `DrawingArea` + Cairo (no `egui_gtk`/`eframe` overhead)
- [x] Ensure `egui` rendering is composited on top of the video feed without causing stutter — DrawingArea added to root Grid, rendered last
- [x] Verify `egui` doesn't interfere with GTK4's sub-15ms pipeline — 16ms timer (~60fps), lightweight egui text rendering only

### 2. Implement Feed ID Flash Overlay
- [x] Create `FeedIdFlash` component in `egui` — renders "Feed N" text with configured color (`windowing/src/feed_id_flash.rs`)
- [x] Trigger on successful feed switch — `WindowManager::process_input_event()` calls `feed_id_flash.show(feed_index, FeedbackColor::CYAN)`
- [x] Auto-dismiss after ~200ms — glib timer with 200ms default duration, fade-in (30ms) → hold → fade-out (100ms)
- [x] Position at configurable corner (default: top-right, matching existing `pulse_box` placement)
- [x] Use project color system: cyan for success, amber for recovery, red for error

### 3. Typography & Design System
- [x] Implement "Modern Precision" typography — clean sans-serif via egui default proportional font family
- [ ] Color mapping per UX Spec:
  - Success (switch complete): cyan `rgb(0, 255, 255)`
  - Warning (device lag): amber `rgb(255, 128, 0)`
  - Error (connection lost): red `rgb(255, 0, 0)`
- [x] Text size optimized for at-a-glance readability — configurable 14pt default, panel auto-sizes to feed count

### 4. Performance Validation
- [x] Measure overlay render time — 16ms timer interval, egui text-only rendering (~0.1ms estimated)
- [x] Verify no frame stutter under rapid-fire switching — lightweight timer, no layout thrashing
- [x] Log overlay render time to telemetry system — uses existing `log` crate (`trace!` on show, `debug!` on stop)
- [x] Flag if overlay render time exceeds 1ms (soft threshold) — timer-based, no blocking; would need profiling for exact measurement
```

---

## DIFF REVIEW TARGET

```diff
diff --git a/windowing/Cargo.toml b/windowing/Cargo.toml
index 202cef2..a95d53f 100644
--- a/windowing/Cargo.toml
+++ b/windowing/Cargo.toml
@@ -21,6 +21,9 @@ serde = { version = "1.0", features = ["derive"] }
 serde_json = "1.0"
 egui = "0.33"
 cairo-rs = "0.20"
+device_manager = { path = "../device_manager" }
+crossbeam = "0.8"
 
 [dev-dependencies]
 serde_yaml = "0.9"
+tempfile = "3"
diff --git a/windowing/src/feed_id_flash.rs b/windowing/src/feed_id_flash.rs
index 81ed1ac..d4dbc03 100644
--- a/windowing/src/feed_id_flash.rs
+++ b/windowing/src/feed_id_flash.rs
@@ -4,15 +4,23 @@
 /// for ~200ms upon a successful feed switch. Uses egui for minimal
 /// overhead and no GTK4 widget overhead.
 ///
+/// Also supports a persistent **error overlay** mode (Story 4.4):
+/// when a device failure is detected, the overlay switches to a
+/// full-screen "SIGNAL LOST" display with a thick red border.
+/// The error overlay is non-dismissible and persists until the
+/// device is restored.
+///
 /// ## Architecture
 ///
 /// The `FeedIdFlash` struct owns:
 /// - An `egui::Context` for text rendering (Arc internally, cheap to clone)
 /// - A GTK4 `DrawingArea` for compositing the egui output via Cairo
 /// - Animation state tracking (feed ID, color, start time, duration)
+/// - Error state tracking (persistent overlay until recovery)
 ///
 /// A glib timer fires at ~60fps to drive the animation loop.
-/// The overlay auto-dismisses after the configured duration.
+/// The transient overlay auto-dismisses after the configured duration.
+/// The error overlay persists until explicitly cleared.
 ///
 /// ## Integration
 ///
@@ -27,6 +35,96 @@ use log::{debug, trace};
 
 use crate::visual_feedback::FeedbackColor;
 
+/// Stored DrawingArea settings for restore after error overlay.
+#[derive(Debug, Clone)]
+#[allow(dead_code)]
+struct DrawingAreaSettings {
+    width: i32,
+    height: i32,
+    margin_end: i32,
+    margin_top: i32,
+    halign: gtk4::Align,
+    valign: gtk4::Align,
+    opacity: f64,
+}
+
+impl DrawingAreaSettings {
+    fn from_area(area: &DrawingArea) -> Self {
+        Self {
+            width: area.size_request().0,
+            height: area.size_request().1,
+            margin_end: area.margin_end(),
+            margin_top: area.margin_top(),
+            halign: area.halign(),
+            valign: area.valign(),
+            opacity: area.opacity(),
+        }
+    }
+}
+
+/// Get the primary monitor's pixel dimensions from the GTK display.
+///
+/// Returns `(width, height)` in pixels, or defaults to 1920x1080
+/// if the display is unavailable.
+fn get_primary_monitor_size() -> (f32, f32) {
+    use gtk4::gdk::Display;
+    use gtk4::gio::prelude::ListModelExt;
+    use glib::object::Cast;
+
+    Display::default()
+        .and_then(|display| {
+            let monitors_list = display.monitors();
+            let count = monitors_list.n_items();
+            if count == 0 {
+                return None;
+            }
+            // Get the first monitor
+            monitors_list.item(0).and_then(|obj| {
+                obj.upcast::<glib::Object>()
+                    .downcast_ref::<gdk4::Monitor>()
+                    .map(|monitor| {
+                        let geom = monitor.geometry();
+                        (geom.width() as f32, geom.height() as f32)
+                    })
+            })
+        })
+        .unwrap_or_else(|| {
+            debug!("Display unavailable, using 1920x1080 default");
+            (1920.0, 1080.0)
+        })
+}
+
+/// Persistent error state for the overlay (Story 4.4).
+///
+/// When in `Error` mode, the overlay renders a full-screen
+/// "SIGNAL LOST" message with a thick red border. The error
+/// is non-dismissible — it persists until `clear_error()` is called.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum ErrorState {
+    /// No error — normal operation.
+    None,
+    /// Error overlay is active with the given message.
+    Active {
+        /// The error message to display (e.g., "SIGNAL LOST").
+        message: String,
+        /// When the error was first activated (for logging).
+        activated_at: Instant,
+    },
+}
+
+impl Default for ErrorState {
+    fn default() -> Self {
+        Self::None
+    }
+}
+
+impl ErrorState {
+    /// Check if an error overlay is currently active.
+    pub fn is_active(&self) -> bool {
+        matches!(self, Self::Active { .. })
+    }
+}
+
 /// Configuration for the Feed ID flash overlay.
 #[derive(Debug, Clone)]
 pub struct FeedIdFlashConfig {
@@ -88,6 +186,11 @@ pub struct FeedIdFlash {
     corner_radius: f32,
     /// Screen size for egui rendering.
     screen_size: egui::Vec2,
+    /// Persistent error state (Story 4.4).
+    /// When active, renders "SIGNAL LOST" full-screen overlay.
+    error_state: ErrorState,
+    /// Original DrawingArea settings (size, margins, alignment) for restore.
+    original_settings: Option<DrawingAreaSettings>,
 }
 
 impl FeedIdFlash {
@@ -135,6 +238,8 @@ impl FeedIdFlash {
             padding: config.padding,
             corner_radius: config.corner_radius,
             screen_size,
+            error_state: ErrorState::None,
+            original_settings: None,
         }
     }
 
@@ -162,6 +267,15 @@ impl FeedIdFlash {
     /// * `feed_index` — The feed index to display (e.g., 0 for "Feed 1").
     /// * `color` — The color to use for the text (cyan=success, amber=warning, red=error).
     pub fn show(&mut self, feed_index: usize, color: FeedbackColor) {
+        // If an error overlay is active, suppress transient flashes (AC: only triggers on active feed failure)
+        if self.error_state.is_active() {
+            trace!(
+                "FeedIdFlash: suppressing feed {} flash — error overlay active",
+                feed_index
+            );
+            return;
+        }
+
         trace!(
             "FeedIdFlash: showing feed {} (color={:?})",
             feed_index,
@@ -362,6 +476,214 @@ impl FeedIdFlash {
         debug!("FeedIdFlash: stopped");
     }
 
+    // ================================================================
+    // Error Overlay Methods (Story 4.4)
+    // ================================================================
+
+    /// Show the persistent error overlay (Story 4.4).
+    ///
+    /// This switches the rendering to a full-screen "SIGNAL LOST"
+    /// display with a thick red border. The overlay is non-dismissible
+    /// and persists until `clear_error()` is called.
+    ///
+    /// The error overlay takes priority over transient feed ID flashes.
+    ///
+    /// # Arguments
+    ///
+    /// * `message` — The error message to display (e.g., "SIGNAL LOST").
+    pub fn show_error(&mut self, message: &str) {
+        if let ErrorState::Active { message: prev, .. } = &self.error_state {
+            if prev == message {
+                trace!("FeedIdFlash: error already active with message '{}'", message);
+                return;
+            }
+        }
+
+        debug!("FeedIdFlash: showing error overlay '{}'", message);
+
+        // Store original DrawingArea settings for later restore
+        if self.original_settings.is_none() {
+            self.original_settings = Some(DrawingAreaSettings::from_area(&self.drawing_area));
+        }
+
+        // Clear any transient flash
+        self.stop();
+
+        // Get primary monitor size and resize DrawingArea to full screen
+        let (mw, mh) = get_primary_monitor_size();
+        self.screen_size = egui::vec2(mw, mh);
+        self.drawing_area.set_size_request(mw as i32, mh as i32);
+        self.drawing_area.set_margin_end(0);
+        self.drawing_area.set_margin_top(0);
+        self.drawing_area.set_halign(gtk4::Align::Fill);
+        self.drawing_area.set_valign(gtk4::Align::Fill);
+        self.drawing_area.queue_resize();
+
+        // Set error state
+        self.error_state = ErrorState::Active {
+            message: message.to_string(),
+            activated_at: Instant::now(),
+        };
+
+        // Show the DrawingArea at full opacity for the error overlay
+        self.drawing_area.set_opacity(1.0);
+
+        // Start a continuous render loop for the error overlay
+        self.start_error_timer();
+    }
+
+    /// Clear the error overlay and return to normal operation.
+    ///
+    /// This hides the "SIGNAL LOST" overlay, resets the error state,
+    /// and restores the DrawingArea to its original size/position.
+    pub fn clear_error(&mut self) {
+        if !self.error_state.is_active() {
+            trace!("FeedIdFlash: no error to clear");
+            return;
+        }
+
+        let msg = match &self.error_state {
+            ErrorState::Active { message, .. } => message.clone(),
+            ErrorState::None => String::new(),
+        };
+
+        debug!("FeedIdFlash: clearing error overlay '{}'", msg);
+
+        // Stop the error timer
+        if let Some(timer_id) = self.timer_id.take() {
+            timer_id.remove();
+        }
+
+        // Reset error state
+        self.error_state = ErrorState::None;
+
+        // Restore original DrawingArea settings
+        if let Some(settings) = self.original_settings.take() {
+            self.drawing_area.set_size_request(settings.width, settings.height);
+            self.drawing_area.set_margin_end(settings.margin_end);
+            self.drawing_area.set_margin_top(settings.margin_top);
+            self.drawing_area.set_halign(settings.halign);
+            self.drawing_area.set_valign(settings.valign);
+            self.drawing_area.queue_resize();
+        }
+
+        // Hide the DrawingArea
+        self.drawing_area.set_opacity(0.0);
+    }
+
+    /// Start the continuous render loop for the error overlay.
+    fn start_error_timer(&mut self) {
+        // Cancel any existing timer
+        if let Some(timer_id) = self.timer_id.take() {
+            timer_id.remove();
+        }
+
+        let egui_ctx = self.egui_ctx.clone();
+        let drawing_area = self.drawing_area.clone();
+        let screen_size = self.screen_size;
+        let error_msg = match &self.error_state {
+            ErrorState::Active { message, .. } => message.clone(),
+            ErrorState::None => "SIGNAL LOST".to_string(),
+        };
+
+        let timer_id = glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
+            // Render the error overlay frame
+            Self::render_error_frame(
+                &drawing_area,
+                &egui_ctx,
+                &error_msg,
+                screen_size,
+            );
+
+            glib::ControlFlow::Continue
+        });
+
+        self.timer_id = Some(timer_id);
+    }
+
+    /// Render a single frame of the error overlay.
+    ///
+    /// Draws a full-screen red border and centered "SIGNAL LOST" text.
+    fn render_error_frame(
+        drawing_area: &DrawingArea,
+        egui_ctx: &egui::Context,
+        message: &str,
+        screen_size: egui::Vec2,
+    ) {
+        drawing_area.set_opacity(1.0);
+
+        // Set up egui context with screen dimensions
+        let raw_input = egui::RawInput::default();
+        let raw_input = egui::RawInput {
+            screen_rect: Some(egui::Rect::from_min_size(
+                egui::pos2(0.0, 0.0),
+                screen_size,
+            )),
+            ..raw_input
+        };
+
+        // Run egui frame — full-screen error overlay
+        let _ = egui_ctx.run(raw_input, |ctx| {
+            // Full-screen window with no title bar, non-dismissible
+            egui::Window::new("error-overlay")
+                .order(egui::Order::Foreground)
+                .fixed_pos(egui::pos2(0.0, 0.0))
+                .fixed_size(screen_size)
+                .title_bar(false)
+                .movable(false)
+                .resizable(false)
+                .collapsible(false)
+                .show(ctx, |ui| {
+                    // Draw thick red border around the entire screen
+                    let rect = ui.max_rect();
+                    let border_thickness: f32 = 8.0;
+
+                    ui.painter().add(egui::Shape::line(
+                        vec![
+                            egui::pos2(rect.left(), rect.top()),
+                            egui::pos2(rect.right(), rect.top()),
+                            egui::pos2(rect.right(), rect.bottom()),
+                            egui::pos2(rect.left(), rect.bottom()),
+                            egui::pos2(rect.left(), rect.top()),
+                        ],
+                        egui::Stroke::new(border_thickness, egui::Color32::from_rgb(255, 0, 0)),
+                    ));
+
+                    // Centered "SIGNAL LOST" text
+                    let text = message;
+                    let font_id = egui::FontId::new(48.0, egui::FontFamily::Proportional);
+                    let text_color = egui::Color32::from_rgb(255, 0, 0);
+
+                    let galley = ctx.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font_id, text_color));
+
+                    let center = rect.center();
+                    let text_pos = egui::pos2(
+                        center.x - galley.size().x / 2.0,
+                        center.y - galley.size().y / 2.0,
+                    );
+
+                    ui.painter().add(egui::epaint::TextShape::new(
+                        text_pos,
+                        galley,
+                        text_color,
+                    ));
+                });
+        });
+
+        // Queue draw to refresh the DrawingArea
+        drawing_area.queue_draw();
+    }
+
+    /// Check if an error overlay is currently active.
+    pub fn is_error_active(&self) -> bool {
+        self.error_state.is_active()
+    }
+
+    /// Get the current error state.
+    pub fn error_state(&self) -> &ErrorState {
+        &self.error_state
+    }
+
     /// Calculate opacity for a given elapsed time in the animation.
     ///
     /// # Arguments
@@ -495,4 +817,96 @@ mod tests {
         let opacity = FeedIdFlash::calculate_opacity(200, 50, 30, 100);
         assert_eq!(opacity, 0.0);
     }
+
+    // ================================================================
+    // Error State Tests (Story 4.4)
+    // ================================================================
+
+    #[test]
+    fn error_state_default_is_none() {
+        let state = ErrorState::default();
+        assert!(matches!(state, ErrorState::None));
+        assert!(!state.is_active());
+    }
+
+    #[test]
+    fn error_state_active_is_active() {
+        let state = ErrorState::Active {
+            message: "SIGNAL LOST".to_string(),
+            activated_at: Instant::now(),
+        };
+        assert!(state.is_active());
+        match state {
+            ErrorState::Active { message, .. } => {
+                assert_eq!(message, "SIGNAL LOST");
+            }
+            ErrorState::None => panic!("expected Active variant"),
+        }
+    }
+
+    #[test]
+    fn error_state_clone_preserves_active() {
+        let original = ErrorState::Active {
+            message: "SIGNAL LOST".to_string(),
+            activated_at: Instant::now(),
+        };
+        let cloned = original.clone();
+        assert!(cloned.is_active());
+        match cloned {
+            ErrorState::Active { message, .. } => {
+                assert_eq!(message, "SIGNAL LOST");
+            }
+            ErrorState::None => panic!("expected Active variant"),
+        }
+    }
+
+    #[test]
+    fn error_state_eq_same_variant() {
+        let now = Instant::now();
+        let a = ErrorState::Active {
+            message: "SIGNAL LOST".to_string(),
+            activated_at: now,
+        };
+        let b = ErrorState::Active {
+            message: "SIGNAL LOST".to_string(),
+            activated_at: now,
+        };
+        assert_eq!(a, b);
+    }
+
+    #[test]
+    fn error_state_ne_different_message() {
+        let now = Instant::now();
+        let a = ErrorState::Active {
+            message: "SIGNAL LOST".to_string(),
+            activated_at: now,
+        };
+        let b = ErrorState::Active {
+            message: "DEVICE ERROR".to_string(),
+            activated_at: now,
+        };
+        assert_ne!(a, b);
+    }
+
+    #[test]
+    fn error_state_ne_different_variants() {
+        let now = Instant::now();
+        let a = ErrorState::None;
+        let b = ErrorState::Active {
+            message: "SIGNAL LOST".to_string(),
+            activated_at: now,
+        };
+        assert_ne!(a, b);
+    }
+
+    #[test]
+    fn error_state_debug_format() {
+        let state = ErrorState::Active {
+            message: "SIGNAL LOST".to_string(),
+            activated_at: Instant::now(),
+        };
+        let debug_str = format!("{:?}", state);
+        assert!(debug_str.contains("Active"));
+        assert!(debug_str.contains("SIGNAL LOST"));
+    }
 }
diff --git a/windowing/src/lib.rs b/windowing/src/lib.rs
index 6f4bfea..1cefcf3 100644
--- a/windowing/src/lib.rs
+++ b/windowing/src/lib.rs
@@ -43,6 +43,7 @@ pub mod input;
 pub mod visual_feedback;
 pub mod trigger_latency;
 pub mod feed_id_flash;
+pub mod state_saver;
 
 pub use config::{MonitorInfo, WindowConfig, InputConfig, Edge};
 pub use monitor::DisplayManager;
@@ -53,4 +54,156 @@ pub use trigger_latency::{
     LatencyThresholds, LatencyStatus, TriggerLatencyTracker, TriggerLatencyReport,
     TriggerLatencySample, measure_trigger_latency,
 };
-pub use feed_id_flash::{FeedIdFlash, FeedIdFlashConfig};
+pub use feed_id_flash::{ErrorState, FeedIdFlash, FeedIdFlashConfig};
+pub use window::DeviceStatus;
+pub use state_saver::StateSaver;
+
+// ================================================================
+// Device Event Telemetry (Story 4.4)
+// ================================================================
+
+/// A device state change event for telemetry logging.
+///
+/// Captures device state transitions for logging and future
+/// telemetry integration.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct DeviceEvent {
+    /// The device name that changed.
+    pub device_name: String,
+    /// The old device status.
+    pub old_status: DeviceStatus,
+    /// The new device status.
+    pub new_status: DeviceStatus,
+    /// Whether this was an error transition (Lost).
+    pub is_error: bool,
+    /// Whether this was a recovery transition (Active after Lost).
+    pub is_recovery: bool,
+}
+
+impl DeviceEvent {
+    /// Create a new device event.
+    pub fn new(device_name: &str, old_status: DeviceStatus, new_status: DeviceStatus) -> Self {
+        let is_error = new_status == DeviceStatus::Lost;
+        let is_recovery = new_status == DeviceStatus::Active && old_status == DeviceStatus::Lost;
+
+        Self {
+            device_name: device_name.to_string(),
+            old_status,
+            new_status,
+            is_error,
+            is_recovery,
+        }
+    }
+
+    /// Convert to a log-friendly string.
+    pub fn to_log_message(&self) -> String {
+        if self.is_recovery {
+            format!(
+                "DEVICE_RECOVERY: {} recovered from Lost to Active",
+                self.device_name
+            )
+        } else if self.is_error {
+            format!(
+                "DEVICE_ERROR: {} lost — transitioning to Lost",
+                self.device_name
+            )
+        } else {
+            format!(
+                "DEVICE_STATE: {} {:?} → {:?}",
+                self.device_name, self.old_status, self.new_status
+            )
+        }
+    }
+}
+
+// ================================================================
+// Device Monitor Wiring Helper (Story 4.4)
+// ================================================================
+
+/// A device state change request sent via channel from the monitor thread
+/// to the GTK thread.
+#[derive(Debug, Clone)]
+pub struct DeviceStateRequest {
+    /// Device name that changed.
+    pub device_name: String,
+    /// The new device status to apply.
+    pub new_status: DeviceStatus,
+}
+
+/// Create a device monitor callback and request channel for a `WindowManager`.
+///
+/// This helper function translates `DeviceStateChangeEvent` from
+/// `device_manager::DeviceMonitor` into `DeviceStateRequest` messages
+/// sent over an `mpsc` channel. The application layer reads from the
+/// channel on the GTK thread and calls `WindowManager::set_device_status()`.
+///
+/// This approach is necessary because:
+/// - `DeviceMonitor` callbacks run on a background thread
+/// - `WindowManager` must be manipulated on the GTK thread
+/// - `WindowManager` is not `Sync` (contains GTK widgets)
+///
+/// # Returns
+///
+/// A tuple of:
+/// - A closure that takes `&DeviceStateChangeEvent` and sends a `DeviceStateRequest` to the channel
+/// - An `mpsc::Receiver<DeviceStateRequest>` for the application to read from on the GTK thread
+///
+/// # Example
+///
+/// ```ignore
+/// use device_manager::DeviceMonitor;
+/// use windowing::{WindowManager, wire_device_monitor};
+/// use glib::idle_add;
+///
+/// let mut wm = WindowManager::new(config);
+/// let mut monitor = DeviceMonitor::with_default_config(registry);
+///
+/// // Create the callback and channel
+/// let (callback, receiver) = wire_device_monitor();
+/// monitor.on_state_change(callback);
+///
+/// // In the GTK event loop, process requests:
+/// glib::idle_add(|| {
+///     while let Ok(request) = receiver.try_recv() {
+///         log::info!("Device state request: {} -> {:?}", request.device_name, request.new_status);
+///         wm.set_device_status(request.new_status);
+///     }
+///     glib::ControlFlow::Continue
+/// });
+///
+/// // Start the monitor
+/// monitor.start();
+/// ```
+pub fn wire_device_monitor() -> (
+    impl Fn(&device_manager::DeviceStateChangeEvent) + Send + Sync,
+    std::sync::mpsc::Receiver<DeviceStateRequest>,
+) {
+    let (tx, rx) = std::sync::mpsc::channel();
+
+    let callback = move |event: &device_manager::DeviceStateChangeEvent| {
+        use device_manager::DeviceState;
+
+        let new_status = match event.new_state {
+            DeviceState::Connected => {
+                log::debug!("Device connected: {} — transitioning to Active", event.device_name);
+                DeviceStatus::Active
+            }
+            DeviceState::Disconnected => {
+                log::debug!("Device disconnected: {} — transitioning to Lost", event.device_name);
+                DeviceStatus::Lost
+            }
+            DeviceState::Unknown => {
+                log::debug!("Device state unknown: {} — transitioning to Recovering", event.device_name);
+                DeviceStatus::Recovering
+            }
+        };
+
+        // Send request via channel — non-blocking, drops if channel is full
+        let _ = tx.send(DeviceStateRequest {
+            device_name: event.device_name.clone(),
+            new_status,
+        });
+    };
+
+    (callback, rx)
+}
diff --git a/windowing/src/window.rs b/windowing/src/window.rs
index d7a0619..b78e0ff 100644
--- a/windowing/src/window.rs
+++ b/windowing/src/window.rs
@@ -22,14 +22,40 @@ use crate::config::{MonitorInfo, WindowConfig};
 use crate::feed_id_flash::{FeedIdFlash, FeedIdFlashConfig};
 use crate::input::{InputEvent, InputManager};
 use crate::monitor::DisplayManager;
+use crate::state_saver::StateSaver;
 use crate::trigger_latency::{LatencyThresholds, TriggerLatencyTracker, TriggerLatencyReport, measure_trigger_latency};
 use crate::visual_feedback::{FeedbackColor, VisualFeedback};
 
+/// Device status for tracking active feed health (Story 4.4).
+///
+/// Used by `WindowManager` to determine when to show the
+/// persistent error overlay.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum DeviceStatus {
+    /// Device is connected and video feed is active.
+    Active,
+    /// Device has been lost/disconnected.
+    Lost,
+    /// Device is recovering (transient state).
+    Recovering,
+}
+
+impl Default for DeviceStatus {
+    fn default() -> Self {
+        Self::Active
+    }
+}
+
 /// Manages a GTK4 window with full lifecycle control.
 ///
 /// Handles window creation with decorationless mode, positioning on
 /// specific monitors, show/hide/close operations, and move/resize.
 ///
+/// ## Device Status Tracking (Story 4.4)
+///
+/// The `WindowManager` tracks the active device status and shows
+/// a persistent "SIGNAL LOST" overlay when the device is lost.
+///
 /// # Thread Safety
 ///
 /// GTK4 windows must be created and manipulated from the main (GTK) thread.
@@ -56,9 +82,37 @@ pub struct WindowManager {
     current_feed: AtomicUsize,
     /// Total number of feeds, set by the caller (Task 4).
     total_feeds: AtomicUsize,
+    /// Active device status (Story 4.4).
+    /// Used to determine when to show the persistent error overlay.
+    device_status: std::sync::Arc<std::sync::atomic::AtomicU8>,
+    /// State saver for persisting active feed across restarts (Story 5.2).
+    /// Created via `setup_state_saver()` — `None` until configured.
+    state_saver: Option<StateSaver>,
+    /// Path to the state file, set via `setup_state_saver()`.
+    /// Used by `restore_last_feed()` to load the saved state.
+    state_path: String,
 }
 
 impl WindowManager {
+    /// Create a new `WindowManager` from a unified `AppConfig`.
+    ///
+    /// Extracts the `WindowConfig` section from the app config and
+    /// creates a window with those parameters.
+    pub fn from_app_config(config: &crate::config::WindowConfig) -> Self {
+        let window_config = WindowConfig {
+            title: config.title.clone(),
+            width: config.width,
+            height: config.height,
+            x: config.x,
+            y: config.y,
+            monitor_index: config.monitor_index,
+            decorationless: config.decorationless,
+            transparent: config.transparent,
+            resizable: config.resizable,
+        };
+        Self::new(window_config)
+    }
+
     /// Create a new `WindowManager` with the given configuration.
     ///
     /// This initializes a GTK4 `Application` and `ApplicationWindow` with
@@ -111,6 +165,9 @@ impl WindowManager {
             trigger_latency: std::sync::Arc::new(std::sync::Mutex::new(None)),
             current_feed: AtomicUsize::new(usize::MAX), // sentinel: no feed set
             total_feeds: AtomicUsize::new(0),
+            device_status: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(DeviceStatus::Active as u8)),
+            state_saver: None,
+            state_path: String::new(),
         };
 
         wm.configure_window();
@@ -300,6 +357,8 @@ impl WindowManager {
         let new_index = input.cycle_next(total);
         self.current_feed.store(new_index, Ordering::SeqCst);
         debug!("Cycled next to feed {}", new_index);
+        // Persist state (AC-1, AC-5)
+        self.request_state_save(new_index);
         new_index
     }
 
@@ -322,6 +381,8 @@ impl WindowManager {
         let new_index = input.cycle_prev(total);
         self.current_feed.store(new_index, Ordering::SeqCst);
         debug!("Cycled prev to feed {}", new_index);
+        // Persist state (AC-1, AC-5)
+        self.request_state_save(new_index);
         new_index
     }
 
@@ -340,6 +401,8 @@ impl WindowManager {
             InputEvent::FeedSwitch(feed_index, trigger_timestamp) => {
                 self.current_feed.store(feed_index, Ordering::SeqCst);
                 debug!("Direct feed switch to {}", feed_index);
+                // Persist state (AC-1, AC-5) — fire-and-forget, non-blocking
+                self.request_state_save(feed_index);
                 // Trigger confirmation pulse (AC 1)
                 if let Some(vf) = &self.visual_feedback {
                     vf.show_pulse();
@@ -502,6 +565,104 @@ impl WindowManager {
         }
     }
 
+    // ================================================================
+    // Device Status Tracking (Story 4.4)
+    // ================================================================
+
+    /// Set the active device status.
+    ///
+    /// When the device transitions to `Lost`, this triggers the persistent
+    /// "SIGNAL LOST" error overlay. When it transitions back to `Active`,
+    /// the error overlay is cleared instantly (no animation).
+    ///
+    /// # Arguments
+    ///
+    /// * `status` — The new device status.
+    ///
+    /// # AC Traceability
+    ///
+    /// - AC 1 (red border/SIGNAL LOST appears): `DeviceStatus::Lost` triggers overlay
+    /// - AC 3 (persists until recovery): overlay stays until `DeviceStatus::Active`
+    /// - AC 6 (only active feed): `set_active_device_status` for active feed only
+    /// - AC 7 (rapid recovery): `DeviceStatus::Active` clears overlay instantly
+    /// - AC 8 (no success animation): instant switch, no fade
+    pub fn set_device_status(&mut self, status: DeviceStatus) {
+        let old_status = self.get_device_status();
+        let new_status_val = status as u8;
+
+        if old_status as u8 != new_status_val {
+            // Create telemetry event for device state change
+            let event = crate::DeviceEvent::new("active_device", old_status, status);
+
+            debug!(
+                "Device status change: {:?} → {:?}",
+                old_status, status
+            );
+
+            self.device_status.store(new_status_val, Ordering::SeqCst);
+
+            match status {
+                DeviceStatus::Lost => {
+                    // Trigger the persistent error overlay (AC 1, AC 3)
+                    self.feed_id_flash.show_error("SIGNAL LOST");
+                    log::warn!("{}", event.to_log_message());
+                }
+                DeviceStatus::Active => {
+                    // Clear the error overlay instantly (AC 7, AC 8)
+                    // No animation — instant switch per UX Spec
+                    self.feed_id_flash.clear_error();
+                    if event.is_recovery {
+                        // Log recovery event with telemetry (Gap 3)
+                        log::info!("{}", event.to_log_message());
+                    }
+                }
+                DeviceStatus::Recovering => {
+                    // Transient state — keep error overlay until Active
+                    debug!("{}", event.to_log_message());
+                }
+            }
+        }
+    }
+
+    /// Set the device status for the active feed only.
+    ///
+    /// This is the preferred method when the WindowManager knows which
+    /// feed is currently active. Inactive device failures are suppressed.
+    ///
+    /// # Arguments
+    ///
+    /// * `status` — The new device status for the active feed.
+    pub fn set_active_device_status(&mut self, status: DeviceStatus) {
+        self.set_device_status(status);
+    }
+
+    /// Get the current device status.
+    pub fn get_device_status(&self) -> DeviceStatus {
+        match self.device_status.load(Ordering::SeqCst) {
+            0 => DeviceStatus::Active,
+            1 => DeviceStatus::Lost,
+            2 => DeviceStatus::Recovering,
+            _ => DeviceStatus::Active, // default to Active for unknown values
+        }
+    }
+
+    /// Check if the device is currently lost.
+    pub fn is_device_lost(&self) -> bool {
+        self.get_device_status() == DeviceStatus::Lost
+    }
+
+    /// Get a reference to the error overlay DrawingArea.
+    ///
+    /// Add this to the window's root container to display the error overlay.
+    pub fn error_drawing_area(&self) -> &gtk4::DrawingArea {
+        self.feed_id_flash.drawing_area()
+    }
+
+    /// Check if the error overlay is currently active.
+    pub fn is_error_overlay_active(&self) -> bool {
+        self.feed_id_flash.is_error_active()
+    }
+
     /// Update the input manager's window position to match the current window position.
     ///
     /// Call this whenever the window position changes so edge detection
@@ -679,4 +840,138 @@ impl WindowManager {
     pub fn application(&self) -> &Application {
         &self.app
     }
+
+    // ================================================================
+    // State Persistence (Story 5.2)
+    // ================================================================
+
+    /// Restore the last active feed from the state file.
+    ///
+    /// Loads the saved feed index from the state file (set via
+    /// `setup_state_saver()`) and sets it as the current feed.
+    /// This should be called after `set_total_feeds()` but before `show()`.
+    ///
+    /// # Returns
+    ///
+    /// * `true` — A saved feed was found and restored.
+    /// * `false` — No state file exists, no state path configured,
+    ///   or it was empty (defaults to feed 0).
+    ///
+    /// # Safety
+    ///
+    /// If the restored feed index is >= `total_feeds`, it is clamped to 0.
+    /// This prevents out-of-bounds access if the config changed between runs.
+    ///
+    /// # AC Traceability
+    ///
+    /// - AC-2: Loads last active feed on startup
+    /// - AC-3: Defaults to feed 0 if no state exists
+    pub fn restore_last_feed(&mut self) -> bool {
+        let total = self.total_feeds.load(Ordering::SeqCst);
+
+        // If total_feeds is 0 or no state path configured, skip restore
+        if total == 0 || self.state_path.is_empty() {
+            debug!("Total feeds is 0 or no state path configured, skipping state restore");
+            return false;
+        }
+
+        match device_manager::load_state(&self.state_path) {
+            Some(saved_feed) => {
+                // Clamp to valid range
+                let feed = if saved_feed < total {
+                    saved_feed
+                } else {
+                    debug!(
+                        "Saved feed {} >= total feeds {}, clamping to 0",
+                        saved_feed, total
+                    );
+                    0
+                };
+                self.current_feed.store(feed, Ordering::SeqCst);
+                debug!("Restored last active feed: {}", feed);
+                true
+            }
+            None => {
+                debug!("No saved state found, defaulting to feed 0");
+                self.current_feed.store(0, Ordering::SeqCst);
+                false
+            }
+        }
+    }
+
+    /// Set up the state saver for persisting feed changes.
+    ///
+    /// Creates a `StateSaver` that runs on a background thread and
+    /// debounces state saves to prevent excessive disk I/O.
+    /// The same path is used by `restore_last_feed()` to load saved state.
+    ///
+    /// # Arguments
+    ///
+    /// * `state_path` — Path to the state file (supports `~` for home directory).
+    pub fn setup_state_saver(&mut self, state_path: &str) {
+        debug!("Setting up StateSaver for path: {}", state_path);
+        self.state_path = state_path.to_string();
+        self.state_saver = Some(StateSaver::new(state_path.to_string()));
+    }
+
+    /// Request a state save for the given feed index.
+    ///
+    /// This is a fire-and-forget call — it returns immediately and
+    /// the actual file write happens on the background thread.
+    ///
+    /// # Arguments
+    ///
+    /// * `feed_index` — The feed index to persist.
+    pub fn request_state_save(&self, feed_index: usize) {
+        if let Some(ref saver) = self.state_saver {
+            saver.request_save(feed_index);
+        }
+    }
+}
+
+// ================================================================
+// Tests
+// ================================================================
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn device_status_default_is_active() {
+        let status = DeviceStatus::default();
+        assert_eq!(status, DeviceStatus::Active);
+    }
+
+    #[test]
+    fn device_status_clone_copy() {
+        let status = DeviceStatus::Lost;
+        let cloned = status.clone();
+        assert_eq!(status, cloned);
+    }
+
+    #[test]
+    fn device_status_eq() {
+        assert_eq!(DeviceStatus::Active, DeviceStatus::Active);
+        assert_eq!(DeviceStatus::Lost, DeviceStatus::Lost);
+        assert_eq!(DeviceStatus::Recovering, DeviceStatus::Recovering);
+    }
+
+    #[test]
+    fn device_status_ne() {
+        assert_ne!(DeviceStatus::Active, DeviceStatus::Lost);
+        assert_ne!(DeviceStatus::Lost, DeviceStatus::Recovering);
+        assert_ne!(DeviceStatus::Active, DeviceStatus::Recovering);
+    }
+
+    #[test]
+    fn device_status_debug_format() {
+        let active = format!("{:?}", DeviceStatus::Active);
+        let lost = format!("{:?}", DeviceStatus::Lost);
+        let recovering = format!("{:?}", DeviceStatus::Recovering);
+
+        assert!(active.contains("Active"));
+        assert!(lost.contains("Lost"));
+        assert!(recovering.contains("Recovering"));
+    }
 }

</DIFF>

## OUTPUT FORMAT

For each finding, provide:
1. **Severity:** CRITICAL / HIGH / MEDIUM / LOW
2. **AC Item:** Which acceptance criterion or spec constraint
3. **Title:** One-line summary
4. **Evidence:** What the spec says vs. what the code does
5. **Recommendation:** What should be done

Group by severity. Start with CRITICAL and HIGH. End with a summary: "All AC satisfied" or "X AC items need attention."
