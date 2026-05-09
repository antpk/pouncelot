/// Feed ID flash overlay — transient egui-based text display.
///
/// Renders "Feed N" text in a small panel at the top-right corner
/// for ~200ms upon a successful feed switch. Uses egui for minimal
/// overhead and no GTK4 widget overhead.
///
/// Also supports a persistent **error overlay** mode (Story 4.4):
/// when a device failure is detected, the overlay switches to a
/// full-screen "SIGNAL LOST" display with a thick red border.
/// The error overlay is non-dismissible and persists until the
/// device is restored.
///
/// ## Architecture
///
/// The `FeedIdFlash` struct owns:
/// - An `egui::Context` for text rendering (Arc internally, cheap to clone)
/// - A GTK4 `DrawingArea` for compositing the egui output via Cairo
/// - Animation state tracking (feed ID, color, start time, duration)
/// - Error state tracking (persistent overlay until recovery)
///
/// A glib timer fires at ~60fps to drive the animation loop.
/// The transient overlay auto-dismisses after the configured duration.
/// The error overlay persists until explicitly cleared.
///
/// ## Integration
///
/// Created via `FeedIdFlash::new()` and shown via `show()`.
/// The DrawingArea should be added to the WindowManager's root container.

use std::time::Instant;

use gtk4::prelude::*;
use gtk4::DrawingArea;
use log::{debug, trace};

use crate::visual_feedback::FeedbackColor;

/// Stored DrawingArea settings for restore after error overlay.
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct DrawingAreaSettings {
    width: i32,
    height: i32,
    margin_end: i32,
    margin_top: i32,
    halign: gtk4::Align,
    valign: gtk4::Align,
    opacity: f64,
}

impl DrawingAreaSettings {
    fn from_area(area: &DrawingArea) -> Option<Self> {
        let (width, height) = area.size_request();
        // Guard against unallocated DrawingArea returning -1,-1
        if width < 0 || height < 0 {
            return None;
        }
        Some(Self {
            width,
            height,
            margin_end: area.margin_end(),
            margin_top: area.margin_top(),
            halign: area.halign(),
            valign: area.valign(),
            opacity: area.opacity(),
        })
    }
}

/// Get the primary monitor's pixel dimensions from the GTK display.
///
/// Returns `(width, height)` in pixels, or defaults to 1920x1080
/// if the display is unavailable.
fn get_primary_monitor_size() -> (f32, f32) {
    use gtk4::gdk::Display;
    use gtk4::gio::prelude::ListModelExt;
    use glib::object::Cast;

    Display::default()
        .and_then(|display| {
            let monitors_list = display.monitors();
            let count = monitors_list.n_items();
            if count == 0 {
                return None;
            }
            // Get the first monitor
            monitors_list.item(0).and_then(|obj| {
                obj.upcast::<glib::Object>()
                    .downcast_ref::<gdk4::Monitor>()
                    .map(|monitor| {
                        let geom = monitor.geometry();
                        (geom.width() as f32, geom.height() as f32)
                    })
            })
        })
        .unwrap_or_else(|| {
            debug!("Display unavailable, using 1920x1080 default");
            (1920.0, 1080.0)
        })
}

/// Persistent error state for the overlay (Story 4.4).
///
/// When in `Error` mode, the overlay renders a full-screen
/// "SIGNAL LOST" message with a thick red border. The error
/// is non-dismissible — it persists until `clear_error()` is called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorState {
    /// No error — normal operation.
    None,
    /// Error overlay is active with the given message.
    Active {
        /// The error message to display (e.g., "SIGNAL LOST").
        message: String,
        /// When the error was first activated (for logging).
        activated_at: Instant,
    },
}

impl Default for ErrorState {
    fn default() -> Self {
        Self::None
    }
}

impl ErrorState {
    /// Check if an error overlay is currently active.
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Active { .. })
    }
}

/// Configuration for the Feed ID flash overlay.
#[derive(Debug, Clone)]
pub struct FeedIdFlashConfig {
    /// Duration of the flash in milliseconds (default: 200).
    pub duration_ms: u64,
    /// Text size in points (default: 14).
    pub text_size: f32,
    /// Panel padding in pixels (default: 8).
    pub padding: u32,
    /// Corner radius in pixels (default: 6).
    pub corner_radius: f32,
}

impl Default for FeedIdFlashConfig {
    fn default() -> Self {
        Self {
            duration_ms: 200,
            text_size: 14.0,
            padding: 8,
            corner_radius: 6.0,
        }
    }
}

/// Transient overlay that flashes the Feed ID for ~200ms.
///
/// Renders "Feed N" text in a small panel at the top-right corner.
/// Uses egui for text rendering with Cairo compositing on a GTK4 DrawingArea.
///
/// ## Animation Model
///
/// 1. Fade in: 0 → 1.0 opacity over 30ms
/// 2. Hold: full opacity for (duration - 30ms - 100ms)
/// 3. Fade out: 1.0 → 0.0 opacity over 100ms
///
/// The total default duration is 200ms.
pub struct FeedIdFlash {
    /// The DrawingArea used for egui rendering.
    drawing_area: DrawingArea,
    /// Current feed ID being displayed.
    feed_id: Option<usize>,
    /// Current color (cyan=success, amber=warning, red=error).
    color: FeedbackColor,
    /// Animation start time.
    start_time: Option<Instant>,
    /// Configured duration in milliseconds.
    duration_ms: u64,
    /// egui context for text rendering.
    egui_ctx: egui::Context,
    /// glib timer source ID (for cleanup).
    timer_id: Option<glib::SourceId>,
    /// Whether the overlay is currently active.
    active: bool,
    /// Configured text size in points.
    text_size: f32,
    /// Configured panel padding in pixels.
    padding: u32,
    /// Configured corner radius in pixels.
    corner_radius: f32,
    /// Screen size for egui rendering.
    screen_size: egui::Vec2,
    /// Persistent error state (Story 4.4).
    /// When active, renders "SIGNAL LOST" full-screen overlay.
    error_state: ErrorState,
    /// Original DrawingArea settings (size, margins, alignment) for restore.
    original_settings: Option<DrawingAreaSettings>,
}

impl FeedIdFlash {
    /// Create a new `FeedIdFlash` with the given configuration.
    ///
    /// # Arguments
    ///
    /// * `config` — Overlay configuration (duration, text size, padding, corner radius).
    /// * `total_feeds` — Total number of feeds, used to determine text width.
    ///
    /// # Returns
    ///
    /// A `FeedIdFlash` with a DrawingArea ready to be added to the window.
    pub fn new(config: FeedIdFlashConfig, total_feeds: usize) -> Self {
        let egui_ctx = egui::Context::default();

        // Determine panel size based on number of feeds
        // "Feed 9" is the widest possible text
        let max_digits = total_feeds.to_string().len();
        let panel_width = 16 * (max_digits + 5) as u32 + config.padding * 2;
        let panel_height = 36 + config.padding * 2;

        // Create the DrawingArea
        let drawing_area = DrawingArea::new();
        drawing_area.set_size_request(panel_width as i32, panel_height as i32);
        drawing_area.set_margin_end(8);
        drawing_area.set_margin_top(8);
        drawing_area.set_halign(gtk4::Align::End);
        drawing_area.set_valign(gtk4::Align::Start);
        drawing_area.set_opacity(0.0);

        // Default screen size (will be set by caller if needed)
        let screen_size = egui::vec2(1920.0, 1080.0);

        Self {
            drawing_area,
            feed_id: None,
            color: FeedbackColor::CYAN,
            start_time: None,
            duration_ms: config.duration_ms,
            egui_ctx,
            timer_id: None,
            active: false,
            text_size: config.text_size,
            padding: config.padding,
            corner_radius: config.corner_radius,
            screen_size,
            error_state: ErrorState::None,
            original_settings: None,
        }
    }

    /// Set the screen size for egui rendering.
    ///
    /// Call this after the DrawingArea is added to the window and has a known size.
    pub fn set_screen_size(&mut self, width: f32, height: f32) {
        self.screen_size = egui::vec2(width, height);
    }

    /// Return a reference to the DrawingArea widget.
    ///
    /// Add this to your window's root container to display the overlay.
    pub fn drawing_area(&self) -> &DrawingArea {
        &self.drawing_area
    }

    /// Show the Feed ID flash for the given feed index.
    ///
    /// This triggers the full animation cycle: fade in → hold → fade out.
    /// If a flash is already active, this will restart the animation.
    ///
    /// # Arguments
    ///
    /// * `feed_index` — The feed index to display (e.g., 0 for "Feed 1").
    /// * `color` — The color to use for the text (cyan=success, amber=warning, red=error).
    pub fn show(&mut self, feed_index: usize, color: FeedbackColor) {
        // If an error overlay is active, suppress transient flashes (AC: only triggers on active feed failure)
        if self.error_state.is_active() {
            trace!(
                "FeedIdFlash: suppressing feed {} flash — error overlay active",
                feed_index
            );
            // Add visible suppressed-flash indicator (amber flash) for UX feedback
            self.feed_id = Some(feed_index);
            self.color = FeedbackColor::AMBER;
            self.start_time = Some(Instant::now());
            self.active = true;
            self.start_timer();
            return;
        }

        trace!(
            "FeedIdFlash: showing feed {} (color={:?})",
            feed_index,
            color
        );

        self.feed_id = Some(feed_index);
        self.color = color;
        self.start_time = Some(Instant::now());
        self.active = true;

        // Start the animation timer
        self.start_timer();
    }

    /// Start the glib timer for animation updates.
    fn start_timer(&mut self) {
        // Cancel any existing timer
        if let Some(timer_id) = self.timer_id.take() {
            timer_id.remove();
        }

        // Clone the egui context (Arc internally, cheap)
        let egui_ctx = self.egui_ctx.clone();
        let feed_id = self.feed_id;
        let color = self.color;
        let duration_ms = self.duration_ms;
        let text_size = self.text_size;
        let padding = self.padding;
        let corner_radius = self.corner_radius;
        let screen_size = self.screen_size;
        let drawing_area = self.drawing_area.clone();
        let start_time = Instant::now();

        let timer_id = glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
            let elapsed_ms = start_time.elapsed().as_millis() as u64;

            if elapsed_ms >= duration_ms {
                // Animation complete
                drawing_area.set_opacity(0.0);
                return glib::ControlFlow::Break;
            }

            // Render the egui frame
            Self::render_frame(
                &drawing_area,
                &egui_ctx,
                feed_id.unwrap_or(0),
                color,
                text_size,
                padding,
                corner_radius,
                screen_size,
                elapsed_ms,
                duration_ms,
            );

            glib::ControlFlow::Continue
        });

        self.timer_id = Some(timer_id);
    }

    /// Render a single egui frame to the DrawingArea.
    ///
    /// This is called by the timer callback at ~60fps.
    fn render_frame(
        drawing_area: &DrawingArea,
        egui_ctx: &egui::Context,
        feed_id: usize,
        color: FeedbackColor,
        text_size: f32,
        _padding: u32,
        corner_radius: f32,
        screen_size: egui::Vec2,
        elapsed_ms: u64,
        duration_ms: u64,
    ) {
        // Calculate opacity based on animation phase
        let opacity = Self::calculate_opacity(elapsed_ms, duration_ms, 30, 100);
        drawing_area.set_opacity(opacity);

        // Set up egui context with screen dimensions
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                screen_size,
            )),
            ..Default::default()
        };

        // Run egui frame with render time tracking (AC: flag if > 1ms)
        let render_start = Instant::now();
        let _output = egui_ctx.run(raw_input, |ctx| {
            // Create a top-right anchored window for the overlay
            let panel_width = 160.0;
            let panel_height = 40.0;
            let margin = 8.0;

            let pos = egui::pos2(
                screen_size.x - panel_width - margin,
                margin,
            );

            egui::Window::new(format!("Feed {}", feed_id + 1))
                .fixed_pos(pos)
                .fixed_size(egui::vec2(panel_width, panel_height))
                .title_bar(false)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .show(ctx, |ui| {
                    // Panel background with rounded corners
                    let bg_color = egui::Color32::from_rgba_unmultiplied(
                        color.r,
                        color.g,
                        color.b,
                        40,
                    );

                    let rect = egui::Rect::from_min_size(
                        egui::pos2(0.0, 0.0),
                        egui::vec2(panel_width, panel_height),
                    );

                    ui.painter().add(egui::epaint::RectShape::new(
                        rect,
                        egui::epaint::CornerRadius::same(corner_radius as u8),
                        bg_color,
                        egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(
                            color.r,
                            color.g,
                            color.b,
                            180,
                        )),
                        egui::epaint::StrokeKind::Middle,
                    ));

                    // Center the text in the panel
                    let text = format!("Feed {}", feed_id + 1);
                    let text_color = egui::Color32::from_rgba_unmultiplied(
                        color.r,
                        color.g,
                        color.b,
                        255,
                    );

                    let font_id = egui::FontId::new(
                        text_size,
                        egui::FontFamily::Proportional,
                    );

                    let text_rect = ui.available_rect_before_wrap();
                    let galley = ctx.fonts_mut(|f| f.layout_no_wrap(text, font_id, text_color));

                    let text_pos = egui::pos2(
                        text_rect.left() + (text_rect.width() - galley.size().x) / 2.0,
                        text_rect.top() + (text_rect.height() - galley.size().y) / 2.0,
                    );

                    ui.painter().add(egui::epaint::TextShape::new(
                        text_pos,
                        galley,
                        text_color,
                    ));

                    ui.allocate_rect(text_rect, egui::Sense::hover());
                });
        });

        // Track render time and flag if exceeds 1ms threshold (AC)
        let render_ms = render_start.elapsed().as_micros();
        if render_ms > 1000 {
            warn!(
                "FeedIdFlash: render time {}us exceeds 1ms threshold",
                render_ms
            );
        }

        // Always queue draw when overlay is visible (opacity > 0)
        if opacity > 0.0 {
            drawing_area.queue_draw();
        }
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Get the current feed ID being displayed, if any.
    pub fn current_feed_id(&self) -> Option<usize> {
        self.feed_id
    }

    /// Stop the overlay animation and hide the DrawingArea.
    pub fn stop(&mut self) {
        self.active = false;
        self.feed_id = None;
        self.start_time = None;

        if let Some(timer_id) = self.timer_id.take() {
            timer_id.remove();
        }

        self.drawing_area.set_opacity(0.0);
        debug!("FeedIdFlash: stopped");
    }

    // ================================================================
    // Error Overlay Methods (Story 4.4)
    // ================================================================

    /// Show the persistent error overlay (Story 4.4).
    ///
    /// This switches the rendering to a full-screen "SIGNAL LOST"
    /// display with a thick red border. The overlay is non-dismissible
    /// and persists until `clear_error()` is called.
    ///
    /// The error overlay takes priority over transient feed ID flashes.
    ///
    /// # Arguments
    ///
    /// * `message` — The error message to display (e.g., "SIGNAL LOST").
    pub fn show_error(&mut self, message: &str) {
        if let ErrorState::Active { message: prev, .. } = &self.error_state {
            if prev == message {
                trace!("FeedIdFlash: error already active with message '{}'", message);
                return;
            }
        }

        debug!("FeedIdFlash: showing error overlay '{}'", message);

        // Store original DrawingArea settings for later restore
        if self.original_settings.is_none() {
            self.original_settings = DrawingAreaSettings::from_area(&self.drawing_area);
        }

        // Clear any transient flash
        self.stop();

        // Get primary monitor size and resize DrawingArea to full screen
        let (mw, mh) = get_primary_monitor_size();
        self.screen_size = egui::vec2(mw, mh);
        self.drawing_area.set_size_request(mw as i32, mh as i32);
        self.drawing_area.set_margin_end(0);
        self.drawing_area.set_margin_top(0);
        self.drawing_area.set_halign(gtk4::Align::Fill);
        self.drawing_area.set_valign(gtk4::Align::Fill);
        self.drawing_area.queue_resize();

        // Set error state
        self.error_state = ErrorState::Active {
            message: message.to_string(),
            activated_at: Instant::now(),
        };

        // Show the DrawingArea at full opacity for the error overlay
        self.drawing_area.set_opacity(1.0);

        // Start a continuous render loop for the error overlay
        self.start_error_timer();
    }

    /// Clear the error overlay and return to normal operation.
    ///
    /// This hides the "SIGNAL LOST" overlay, resets the error state,
    /// and restores the DrawingArea to its original size/position.
    pub fn clear_error(&mut self) {
        if !self.error_state.is_active() {
            trace!("FeedIdFlash: no error to clear");
            return;
        }

        let msg = match &self.error_state {
            ErrorState::Active { message, .. } => message.clone(),
            ErrorState::None => String::new(),
        };

        debug!("FeedIdFlash: clearing error overlay '{}'", msg);

        // Stop the error timer
        if let Some(timer_id) = self.timer_id.take() {
            timer_id.remove();
        }

        // Reset error state
        self.error_state = ErrorState::None;

        // Restore original DrawingArea settings
        if let Some(settings) = self.original_settings.take() {
            self.drawing_area.set_size_request(settings.width, settings.height);
            self.drawing_area.set_margin_end(settings.margin_end);
            self.drawing_area.set_margin_top(settings.margin_top);
            self.drawing_area.set_halign(settings.halign);
            self.drawing_area.set_valign(settings.valign);
            self.drawing_area.queue_resize();
        } else {
            // No settings saved — hide the DrawingArea as fallback
            self.drawing_area.set_opacity(0.0);
        }

        // Hide the DrawingArea
        self.drawing_area.set_opacity(0.0);
    }

    /// Start the continuous render loop for the error overlay.
    fn start_error_timer(&mut self) {
        // Cancel any existing timer
        if let Some(timer_id) = self.timer_id.take() {
            timer_id.remove();
        }

        let egui_ctx = self.egui_ctx.clone();
        let drawing_area = self.drawing_area.clone();
        let screen_size = self.screen_size;
        let error_msg = match &self.error_state {
            ErrorState::Active { message, .. } => message.clone(),
            ErrorState::None => "SIGNAL LOST".to_string(),
        };

        // Use idle_add instead of timeout_add_local to avoid race conditions
        // with clear_error() resizing the DrawingArea during render.
        // idle_add fires only when GTK is idle, ensuring safe ordering.
        let timer_id = glib::idle_add(move || {
            // Render the error overlay frame
            Self::render_error_frame(
                &drawing_area,
                &egui_ctx,
                &error_msg,
                screen_size,
            );

            glib::ControlFlow::Continue
        });

        self.timer_id = Some(timer_id);
    }

    /// Render a single frame of the error overlay.
    ///
    /// Draws a full-screen red border and centered "SIGNAL LOST" text.
    fn render_error_frame(
        drawing_area: &DrawingArea,
        egui_ctx: &egui::Context,
        message: &str,
        screen_size: egui::Vec2,
    ) {
        drawing_area.set_opacity(1.0);

        // Set up egui context with screen dimensions
        let raw_input = egui::RawInput::default();
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                screen_size,
            )),
            ..raw_input
        };

        // Run egui frame — full-screen error overlay
        let _ = egui_ctx.run(raw_input, |ctx| {
            // Full-screen window with no title bar, non-dismissible
            egui::Window::new("error-overlay")
                .order(egui::Order::Foreground)
                .fixed_pos(egui::pos2(0.0, 0.0))
                .fixed_size(screen_size)
                .title_bar(false)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .show(ctx, |ui| {
                    // Draw thick red border around the entire screen using rect_stroke
                    // for consistent corner rendering (avoids line-segment overlap)
                    let rect = ui.max_rect();
                    let border_thickness: f32 = 8.0;

                    ui.painter().rect_stroke(
                        rect,
                        egui::epaint::CornerRadius::ZERO,
                        egui::Stroke::new(border_thickness, egui::Color32::from_rgb(255, 0, 0)),
                    );

                    // Centered "SIGNAL LOST" text
                    let text = message;
                    let font_id = egui::FontId::new(48.0, egui::FontFamily::Proportional);
                    let text_color = egui::Color32::from_rgb(255, 0, 0);

                    let galley = ctx.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font_id, text_color));

                    let center = rect.center();
                    let text_pos = egui::pos2(
                        center.x - galley.size().x / 2.0,
                        center.y - galley.size().y / 2.0,
                    );

                    ui.painter().add(egui::epaint::TextShape::new(
                        text_pos,
                        galley,
                        text_color,
                    ));
                });
        });

        // Queue draw to refresh the DrawingArea
        drawing_area.queue_draw();
    }

    /// Check if an error overlay is currently active.
    pub fn is_error_active(&self) -> bool {
        self.error_state.is_active()
    }

    /// Get the current error state.
    pub fn error_state(&self) -> &ErrorState {
        &self.error_state
    }

    /// Calculate opacity for a given elapsed time in the animation.
    ///
    /// # Arguments
    ///
    /// * `elapsed_ms` — Elapsed time since animation start.
    /// * `duration_ms` — Total animation duration.
    /// * `fade_in_ms` — Fade-in duration.
    /// * `fade_out_ms` — Fade-out duration.
    ///
    /// # Returns
    ///
    /// Opacity value between 0.0 and 1.0.
    fn calculate_opacity(
        elapsed_ms: u64,
        duration_ms: u64,
        fade_in_ms: u64,
        fade_out_ms: u64,
    ) -> f64 {
        let hold_ms = duration_ms.saturating_sub(fade_in_ms + fade_out_ms);

        if elapsed_ms < fade_in_ms {
            // Fade in phase: 0 → 1.0
            (elapsed_ms as f64 / fade_in_ms as f64).min(1.0)
        } else if elapsed_ms < fade_in_ms + hold_ms {
            // Hold phase: 1.0
            1.0
        } else if elapsed_ms < fade_in_ms + hold_ms + fade_out_ms {
            // Fade out phase: 1.0 → 0.0
            let fade_elapsed = elapsed_ms - (fade_in_ms + hold_ms);
            (1.0 - fade_elapsed as f64 / fade_out_ms as f64).max(0.0)
        } else {
            // Past duration
            0.0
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
    fn feed_id_flash_config_defaults() {
        let config = FeedIdFlashConfig::default();
        assert_eq!(config.duration_ms, 200);
        assert_eq!(config.text_size, 14.0);
        assert_eq!(config.padding, 8);
        assert_eq!(config.corner_radius, 6.0);
    }

    #[test]
    fn feed_id_flash_config_custom_values() {
        let config = FeedIdFlashConfig {
            duration_ms: 300,
            text_size: 16.0,
            padding: 12,
            corner_radius: 8.0,
        };
        assert_eq!(config.duration_ms, 300);
        assert_eq!(config.text_size, 16.0);
        assert_eq!(config.padding, 12);
        assert_eq!(config.corner_radius, 8.0);
    }

    #[test]
    fn opacity_calculation_fade_in() {
        // Fade in phase: 0 → 1.0 over 30ms
        let opacity = FeedIdFlash::calculate_opacity(0, 200, 30, 100);
        assert_eq!(opacity, 0.0);

        let opacity = FeedIdFlash::calculate_opacity(15, 200, 30, 100);
        assert!((opacity - 0.5).abs() < 0.01);

        let opacity = FeedIdFlash::calculate_opacity(29, 200, 30, 100);
        assert!((opacity - 29.0 / 30.0).abs() < 0.01);

        let opacity = FeedIdFlash::calculate_opacity(30, 200, 30, 100);
        assert_eq!(opacity, 1.0);
    }

    #[test]
    fn opacity_calculation_hold() {
        // Hold phase: 1.0
        // hold_ms = 200 - 30 - 100 = 70
        // Hold range: [30, 100)
        let opacity = FeedIdFlash::calculate_opacity(99, 200, 30, 100);
        assert_eq!(opacity, 1.0);

        let opacity = FeedIdFlash::calculate_opacity(50, 200, 30, 100);
        assert_eq!(opacity, 1.0);
    }

    #[test]
    fn opacity_calculation_fade_out() {
        // Fade out phase: 1.0 → 0.0 over 100ms
        // fade_out starts at elapsed_ms = 30 + 70 = 100
        let opacity = FeedIdFlash::calculate_opacity(100, 200, 30, 100);
        assert_eq!(opacity, 1.0); // First ms of fade-out

        let opacity = FeedIdFlash::calculate_opacity(150, 200, 30, 100);
        assert!((opacity - 0.5).abs() < 0.01); // Mid fade-out

        let opacity = FeedIdFlash::calculate_opacity(200, 200, 30, 100);
        assert_eq!(opacity, 0.0); // End of fade-out
    }

    #[test]
    fn opacity_calculation_past_duration() {
        // Past duration: 0.0
        let opacity = FeedIdFlash::calculate_opacity(300, 200, 30, 100);
        assert_eq!(opacity, 0.0);
    }

    #[test]
    fn opacity_calculation_short_duration() {
        // Short duration where hold would be negative
        // hold_ms = 50 - 30 - 100 = 0 (saturating sub)
        // So: fade_in [0, 30), then fade_out [30, 130)
        let opacity = FeedIdFlash::calculate_opacity(10, 50, 30, 100);
        assert!((opacity - 10.0 / 30.0).abs() < 0.01);

        // At elapsed_ms=50, we're in fade-out: fade_elapsed = 50 - 30 - 0 = 20
        let opacity = FeedIdFlash::calculate_opacity(50, 50, 30, 100);
        assert!((opacity - 0.8).abs() < 0.01);

        // Past total duration
        let opacity = FeedIdFlash::calculate_opacity(200, 50, 30, 100);
        assert_eq!(opacity, 0.0);
    }

    // ================================================================
    // Error State Tests (Story 4.4)
    // ================================================================

    #[test]
    fn error_state_default_is_none() {
        let state = ErrorState::default();
        assert!(matches!(state, ErrorState::None));
        assert!(!state.is_active());
    }

    #[test]
    fn error_state_active_is_active() {
        let state = ErrorState::Active {
            message: "SIGNAL LOST".to_string(),
            activated_at: Instant::now(),
        };
        assert!(state.is_active());
        match state {
            ErrorState::Active { message, .. } => {
                assert_eq!(message, "SIGNAL LOST");
            }
            ErrorState::None => panic!("expected Active variant"),
        }
    }

    #[test]
    fn error_state_clone_preserves_active() {
        let original = ErrorState::Active {
            message: "SIGNAL LOST".to_string(),
            activated_at: Instant::now(),
        };
        let cloned = original.clone();
        assert!(cloned.is_active());
        match cloned {
            ErrorState::Active { message, .. } => {
                assert_eq!(message, "SIGNAL LOST");
            }
            ErrorState::None => panic!("expected Active variant"),
        }
    }

    #[test]
    fn error_state_eq_same_variant() {
        let now = Instant::now();
        let a = ErrorState::Active {
            message: "SIGNAL LOST".to_string(),
            activated_at: now,
        };
        let b = ErrorState::Active {
            message: "SIGNAL LOST".to_string(),
            activated_at: now,
        };
        assert_eq!(a, b);
    }

    #[test]
    fn error_state_ne_different_message() {
        let now = Instant::now();
        let a = ErrorState::Active {
            message: "SIGNAL LOST".to_string(),
            activated_at: now,
        };
        let b = ErrorState::Active {
            message: "DEVICE ERROR".to_string(),
            activated_at: now,
        };
        assert_ne!(a, b);
    }

    #[test]
    fn error_state_ne_different_variants() {
        let now = Instant::now();
        let a = ErrorState::None;
        let b = ErrorState::Active {
            message: "SIGNAL LOST".to_string(),
            activated_at: now,
        };
        assert_ne!(a, b);
    }

    #[test]
    fn error_state_debug_format() {
        let state = ErrorState::Active {
            message: "SIGNAL LOST".to_string(),
            activated_at: Instant::now(),
        };
        let debug_str = format!("{:?}", state);
        assert!(debug_str.contains("Active"));
        assert!(debug_str.contains("SIGNAL LOST"));
    }
}
