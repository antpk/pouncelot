/// egui-based visual overlay for feed flash, error state, and telemetry.
///
/// Replaces the GTK4 Cairo-based `feed_id_flash` and `visual_feedback` modules.
/// Uses egui for lightweight, GPU-accelerated overlay rendering.

use std::time::{Duration, Instant};

use log::debug;

/// Error state for the overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ErrorState {
    #[default]
    None,
    Disconnected,
    Reconnecting,
}

impl std::fmt::Display for ErrorState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ErrorState::None => write!(f, ""),
            ErrorState::Disconnected => write!(f, "DEVICE DISCONNECTED"),
            ErrorState::Reconnecting => write!(f, "RECONNECTING..."),
        }
    }
}

/// Visual feedback event types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackEvent {
    /// Feed switch confirmation.
    FeedSwitch,
    /// Device state change.
    DeviceStateChange,
    /// Error state.
    Error,
}

/// Color for visual feedback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackColor {
    /// Green — success/active.
    Green,
    /// Red — error/disconnected.
    Red,
    /// Yellow — warning/reconnecting.
    Yellow,
    /// White — feed ID flash.
    White,
}

impl FeedbackColor {
    fn egui_color(&self) -> egui::Color32 {
        match self {
            FeedbackColor::Green => egui::Color32::from_rgb(0, 200, 0),
            FeedbackColor::Red => egui::Color32::from_rgb(200, 0, 0),
            FeedbackColor::Yellow => egui::Color32::from_rgb(200, 200, 0),
            FeedbackColor::White => egui::Color32::WHITE,
        }
    }
}

/// Overlay state for visual feedback.
///
/// Manages feed flash, error overlay, and telemetry display.
/// All visual feedback is rendered via egui overlays on top of the video frame.
pub struct Overlay {
    /// Error state (disconnected, reconnecting).
    error_state: ErrorState,
    /// Error state timestamp (for timeout).
    error_timestamp: Option<Instant>,
    /// Feed ID flash state.
    feed_flash: Option<FeedFlash>,
    /// Pulse confirmation state.
    pulse: Option<Pulse>,
    /// Telemetry strip state.
    telemetry: TelemetryStrip,
}

impl Default for Overlay {
    fn default() -> Self {
        Self {
            error_state: ErrorState::None,
            error_timestamp: None,
            feed_flash: None,
            pulse: None,
            telemetry: TelemetryStrip::default(),
        }
    }
}

impl Overlay {
    /// Set the error state.
    pub fn set_error_state(&mut self, state: ErrorState) {
        if self.error_state != state {
            self.error_state = state;
            self.error_timestamp = if state != ErrorState::None {
                Some(Instant::now())
            } else {
                None
            };
            debug!("Overlay error state: {:?}", state);
        }
    }

    /// Flash the feed ID briefly.
    pub fn flash_feed_id(&mut self, feed: usize) {
        self.feed_flash = Some(FeedFlash {
            feed,
            start: Instant::now(),
        });
    }

    /// Show a pulse confirmation.
    pub fn show_pulse(&mut self, color: FeedbackColor) {
        self.pulse = Some(Pulse {
            color,
            start: Instant::now(),
        });
    }

    /// Record a telemetry event.
    pub fn record_telemetry(&mut self, label: &str, value: f64) {
        self.telemetry.record(label, value);
    }

    /// Render the overlay using egui.
    ///
    /// Draws error overlay, feed flash, pulse, and telemetry strip.
    pub fn render(&self, ctx: &egui::Context) {
        use egui::Align2;

        // Error overlay (centered, semi-transparent)
        if self.error_state != ErrorState::None {
            let show_error = match self.error_timestamp {
                Some(ts) => ts.elapsed() < Duration::from_secs(5),
                None => false,
            };

            if show_error {
                let overlay_size = ctx.screen_rect().size();
                let text = format!("{}", self.error_state);
                let font_id = egui::FontId::monospace(egui::FontWeight::Bold, 24.0);

                ctx.set_clip_rect(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    overlay_size,
                ));

                let text_size = ctx.font(|f| f.measure_text(&text, font_id, f32::INFINITY));
                let text_pos = egui::Pos2::new(
                    (overlay_size.x - text_size.x) / 2.0,
                    (overlay_size.y - text_size.y) / 2.0,
                );

                // Semi-transparent background
                ctx.painter().rect_filled(
                    egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        overlay_size,
                    ),
                    0.0,
                    egui::Color32::from_rgba_premultiplied(0, 0, 0, 180),
                );

                // Error text
                ctx.painter().text(
                    text_pos,
                    Align2::CENTER_CENTER,
                    &text,
                    font_id,
                    egui::Color32::RED,
                );
            } else {
                // Error timed out — clear it
                // (handled by caller via set_error_state)
            }
        }

        // Feed ID flash (centered, brief)
        if let Some(ref flash) = self.feed_flash {
            if flash.start.elapsed() < Duration::from_millis(500) {
                let overlay_size = ctx.screen_rect().size();
                let text = format!("Feed {}", flash.feed);
                let font_id = egui::FontId::monospace(egui::FontWeight::Bold, 32.0);

                let text_size = ctx.font(|f| f.measure_text(&text, font_id, f32::INFINITY));
                let text_pos = egui::Pos2::new(
                    (overlay_size.x - text_size.x) / 2.0,
                    (overlay_size.y - text_size.y) / 2.0,
                );

                ctx.painter().text(
                    text_pos,
                    Align2::CENTER_CENTER,
                    &text,
                    font_id,
                    egui::Color32::WHITE,
                );
            } else {
                // Flash timed out
                // (handled by caller clearing feed_flash)
            }
        }

        // Pulse confirmation (corner indicator)
        if let Some(ref pulse) = self.pulse {
            if pulse.start.elapsed() < Duration::from_millis(300) {
                let corner = egui::pos2(ctx.screen_rect().max.x - 20.0, ctx.screen_rect().min.y + 20.0);
                let radius = 8.0;
                ctx.painter().circle_filled(corner, radius, pulse.color.egui_color());
            }
        }

        // Telemetry strip (bottom-left)
        self.telemetry.render(ctx);
    }

    /// Check if any visual feedback is active.
    pub fn has_active_feedback(&self) -> bool {
        let has_flash = self.feed_flash.as_ref()
            .map(|f| f.start.elapsed() < Duration::from_millis(500))
            .unwrap_or(false);
        let has_pulse = self.pulse.as_ref()
            .map(|p| p.start.elapsed() < Duration::from_millis(300))
            .unwrap_or(false);
        let has_error = self.error_state != ErrorState::None
            && self.error_timestamp
                .map(|t| t.elapsed() < Duration::from_secs(5))
                .unwrap_or(false);

        has_flash || has_pulse || has_error
    }
}

/// Feed ID flash overlay.
struct FeedFlash {
    feed: usize,
    start: Instant,
}

/// Pulse confirmation overlay.
struct Pulse {
    color: FeedbackColor,
    start: Instant,
}

/// Telemetry strip displayed at the bottom of the screen.
struct TelemetryStrip {
    /// Last recorded telemetry values.
    entries: Vec<(String, String)>,
    /// Timestamp of last update.
    last_update: Instant,
}

impl Default for TelemetryStrip {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            last_update: Instant::now(),
        }
    }
}

impl TelemetryStrip {
    /// Record a telemetry value.
    fn record(&mut self, label: &str, value: f64) {
        // Only update once per frame (~16ms)
        if self.last_update.elapsed() < Duration::from_millis(16) {
            return;
        }

        let formatted = if value < 1.0 {
            format!("{:.2}ms", value * 1000.0)
        } else {
            format!("{:.0}", value)
        };

        self.entries = vec![(label.to_string(), formatted)];
        self.last_update = Instant::now();
    }

    /// Render the telemetry strip.
    fn render(&self, ctx: &egui::Context) {
        if self.entries.is_empty() {
            return;
        }

        let strip_height = 24.0;
        let strip_rect = egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::Vec2::new(ctx.screen_rect().width(), strip_height),
        );

        // Semi-transparent background
        ctx.painter().rect_filled(
            strip_rect,
            0.0,
            egui::Color32::from_rgba_premultiplied(0, 0, 0, 128),
        );

        // Telemetry text
        let font_id = egui::FontId::monospace(12.0);
        let text = self.entries
            .iter()
            .map(|(label, value)| format!("{}: {}", label, value))
            .collect::<Vec<_>>()
            .join("  ");

        ctx.painter().text(
            egui::pos2(8.0, 4.0),
            egui::Align2::LEFT_TOP,
            &text,
            font_id,
            egui::Color32::from_rgb(180, 180, 180),
        );
    }
}
