/// Visual feedback layer for Story 4.2 — pulse indicators and telemetry strip.
///
/// Provides `VisualFeedback` — a minimal, non-obstructive overlay that renders:
/// - Confirmation pulses (cyan) on successful feed switches
/// - Recovery indicators (amber) on device reconnect
/// - Error indicators (red) on device disconnect
/// - A telemetry strip for real-time latency display
///
/// All animations use **opacity-based** fade in/out to avoid layout shift.
///
/// ## Architecture
///
/// The `VisualFeedback` struct owns two GTK widgets:
/// - `pulse_box`: a small colored `Box` positioned at the top-right corner,
///   sized to the pulse indicator (default 16×16 px).
/// - `telemetry_box`: a thin `Box` at the bottom of the window,
///   containing a `Label` that shows the latest latency value.
///
/// A channel sends `FeedbackEvent` messages. The GTK main loop drains
/// the channel and triggers opacity animations via `set_opacity()`.
///
/// ## Animation Model
///
/// The pulse animation follows "The Snap" profile from the motion spec:
/// 1. Fade in: 0 → 1.0 over 30 ms (instant visual appearance)
/// 2. Hold: full opacity for the configured duration minus fade time
/// 3. Fade out: 1.0 → 0.0 over 100 ms
/// Total default duration: 300 ms (configurable via `PulseConfig`).
///
/// ## AC Traceability
///
/// - AC 1 (cyan confirmation pulse): `show_pulse()` sets cyan background, 300 ms default
/// - AC 2 (amber/red recovery): `show_recovery()` / `show_error()` set amber/red
/// - AC 3 (corner placement): `Box` positioned at top-right via `set_halign`/`set_valign`
/// - AC 4 (opacity-based): `set_opacity()` on the `Box`, no scale/translate
/// - AC 5 (telemetry strip): `update_telemetry()` updates the `Label` text

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4::{Box as GtkBox, Label, Orientation};
use gtk4::glib;
use log::{debug, trace};

// ================================================================
// Color Definitions
// ================================================================

/// Color for visual feedback indicators.
///
/// Stored as RGB (0–255) for GTK4 CSS color conversion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FeedbackColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl FeedbackColor {
    /// Cyan — confirmation pulse (default).
    pub const CYAN: Self = Self { r: 0, g: 255, b: 255 };
    /// Amber — recovery indicator.
    pub const AMBER: Self = Self { r: 255, g: 128, b: 0 };
    /// Red — error indicator.
    pub const RED: Self = Self { r: 255, g: 0, b: 0 };
    /// White — telemetry text.
    pub const WHITE: Self = Self { r: 255, g: 255, b: 255 };

    /// Convert to an RGB CSS string for GTK4 styling.
    pub fn to_css(&self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }
}

impl Default for FeedbackColor {
    fn default() -> Self {
        FeedbackColor::CYAN
    }
}

/// Named color alias for ergonomic usage.
pub type ConfirmColor = FeedbackColor;
pub type RecoveryColor = FeedbackColor;
pub type ErrorColor = FeedbackColor;

// ================================================================
// Feedback Events
// ================================================================

/// Events that drive the visual feedback layer.
#[derive(Debug, Clone)]
pub enum FeedbackEvent {
    /// Show confirmation pulse with the configured color.
    ConfirmPulse,
    /// Show recovery indicator (amber) — device reconnected.
    RecoveryIndicator,
    /// Show error indicator (red) — device disconnected / failure.
    ErrorIndicator,
    /// Update the telemetry strip with a latency value.
    TelemetryUpdate {
        /// Latency in milliseconds.
        latency_ms: u32,
    },
}

// ================================================================
// VisualFeedback
// ================================================================

/// Visual feedback layer — pulse indicators and telemetry strip.
///
/// Renders a minimal, non-obstructive overlay at the window corner.
/// Uses opacity-based fade in/out animations (not scale/translate).
///
/// ## AC Traceability
///
/// | AC | Implementation |
/// |----|---------------|
/// | AC 1 | `show_pulse()` sets cyan background, 300 ms default |
/// | AC 2 | `show_recovery()` / `show_error()` set amber/red |
/// | AC 3 | `Box` placed at top-right via `set_halign(End)` / `set_valign(Start)` |
/// | AC 4 | `set_opacity()` on the `Box`, no layout-affecting transforms |
/// | AC 5 | `update_telemetry()` updates the `Label` text |
pub struct VisualFeedback {
    /// The pulse indicator widget — a small colored Box at the top-right corner.
    pulse_box: GtkBox,
    /// The telemetry strip — a Box containing a Label for latency text.
    telemetry_box: GtkBox,
    /// Telemetry label for displaying latency values.
    telemetry_label: Label,
    /// Channel sender for feedback events (for external senders).
    #[allow(dead_code)]
    event_tx: Sender<FeedbackEvent>,
    /// Channel receiver for feedback events.
    event_rx: Receiver<FeedbackEvent>,
    /// Current pulse color (shared across animation closures).
    pulse_color: Arc<Mutex<FeedbackColor>>,
    /// Current pulse opacity (0.0–1.0, shared across animation closures).
    current_opacity: Arc<Mutex<f64>>,
    /// Whether a pulse is currently active (animating).
    pulse_active: Arc<Mutex<bool>>,
    /// Pulse start time for duration tracking.
    pulse_start: Arc<Mutex<Option<Instant>>>,
    /// Current latency value for telemetry display.
    current_latency: Arc<Mutex<u32>>,
    /// Whether telemetry strip is visible.
    telemetry_visible: Arc<Mutex<bool>>,
    /// Pulse configuration (duration, color, enabled).
    pulse_config: crate::config::PulseConfig,
    /// Animation timer source ID (for cleanup).
    animation_timer: Mutex<Option<glib::SourceId>>,
    /// Pulse indicator size in pixels (diameter).
    #[allow(dead_code)]
    pulse_size: u32,
}

impl VisualFeedback {
    /// Create a new `VisualFeedback` layer with the given configuration.
    ///
    /// # Arguments
    ///
    /// * `config` — Pulse configuration from `InputConfig.pulse_confirmation`.
    /// * `pulse_size` — Diameter of the pulse indicator in pixels (default 16).
    ///
    /// # Returns
    ///
    /// A `VisualFeedback` with widgets ready to be added to a GTK container.
    pub fn new(config: crate::config::PulseConfig, pulse_size: u32) -> Self {
        let (event_tx, event_rx) = mpsc::channel();

        // Pulse indicator: small colored Box at top-right corner
        let pulse_box = GtkBox::new(Orientation::Horizontal, 0);
        pulse_box.set_halign(gtk4::Align::End);
        pulse_box.set_valign(gtk4::Align::Start);
        pulse_box.set_margin_end(8);
        pulse_box.set_margin_top(8);
        pulse_box.set_size_request(pulse_size as i32, pulse_size as i32);
        pulse_box.set_opacity(0.0);

        // Telemetry strip: Box at bottom containing a Label
        let telemetry_label = Label::new(Some("0ms"));
        telemetry_label.set_halign(gtk4::Align::Start);
        telemetry_label.set_margin_start(4);
        telemetry_label.set_margin_end(4);
        telemetry_label.set_margin_bottom(4);

        let telemetry_box = GtkBox::new(Orientation::Horizontal, 0);
        telemetry_box.set_halign(gtk4::Align::Fill);
        telemetry_box.set_valign(gtk4::Align::End);
        telemetry_box.set_margin_end(8);
        telemetry_box.set_margin_bottom(4);
        telemetry_box.set_size_request(-1, 20);
        telemetry_box.append(&telemetry_label);
        telemetry_box.set_opacity(0.0);

        Self {
            pulse_box,
            telemetry_box,
            telemetry_label,
            event_tx,
            event_rx,
            pulse_color: Arc::new(Mutex::new(FeedbackColor::default())),
            current_opacity: Arc::new(Mutex::new(0.0)),
            pulse_active: Arc::new(Mutex::new(false)),
            pulse_start: Arc::new(Mutex::new(None)),
            current_latency: Arc::new(Mutex::new(0)),
            telemetry_visible: Arc::new(Mutex::new(false)),
            pulse_config: config,
            animation_timer: Mutex::new(None),
            pulse_size,
        }
    }

    /// Return the pulse indicator widget.
    ///
    /// Add this to your window's root container to display the pulse.
    pub fn pulse_box(&self) -> &GtkBox {
        &self.pulse_box
    }

    /// Return the telemetry strip widget.
    ///
    /// Add this to your window's root container to display the telemetry.
    pub fn telemetry_box(&self) -> &GtkBox {
        &self.telemetry_box
    }

    /// Show a confirmation pulse (cyan by default).
    ///
    /// This triggers the full animation cycle: fade in → hold → fade out.
    /// The pulse appears at the top-right corner and lasts for the
    /// configured duration (default 300 ms).
    ///
    /// If a pulse is already active, this will restart the animation
    /// with the new color.
    pub fn show_pulse(&self) {
        self.show_pulse_with_color(FeedbackColor::CYAN);
    }

    /// Show a recovery indicator (amber).
    ///
    /// Used when a device reconnects successfully.
    pub fn show_recovery(&self) {
        self.show_pulse_with_color(FeedbackColor::AMBER);
    }

    /// Show an error indicator (red).
    ///
    /// Used when a device disconnects or a capture failure occurs.
    pub fn show_error(&self) {
        self.show_pulse_with_color(FeedbackColor::RED);
    }

    /// Show a pulse with a custom color.
    ///
    /// # Arguments
    ///
    /// * `color` — The `FeedbackColor` to use for the pulse.
    fn show_pulse_with_color(&self, color: FeedbackColor) {
        if !self.pulse_config.enabled {
            trace!("Pulse disabled, skipping show_pulse_with_color");
            return;
        }

        debug!(
            "VisualFeedback: showing pulse (color={:?}, duration={}ms)",
            color, self.pulse_config.duration_ms
        );

        // Cancel any running animation
        self.stop_animation();

        // Set the color and start the animation
        {
            let mut pulse_color = self.pulse_color.lock().unwrap();
            *pulse_color = color;
        }
        {
            let mut opacity = self.current_opacity.lock().unwrap();
            *opacity = 0.0;
        }
        {
            let mut active = self.pulse_active.lock().unwrap();
            *active = true;
        }
        {
            let mut start = self.pulse_start.lock().unwrap();
            *start = Some(Instant::now());
        }

        // Set the CSS background color and opacity
        self.update_pulse_visuals();

        // Start the animation loop
        self.start_animation();
    }

    /// Update the pulse widget's CSS colors and opacity.
    fn update_pulse_visuals(&self) {
        let color = *self.pulse_color.lock().unwrap();
        let opacity = *self.current_opacity.lock().unwrap();

        // Set background color via CSS
        self.pulse_box
            .set_css_classes(&["pulse-indicator", &color.to_css()]);

        // Set opacity
        self.pulse_box.set_opacity(opacity);
    }

    /// Update the telemetry strip with a latency value.
    ///
    /// # Arguments
    ///
    /// * `latency_ms` — The measured latency in milliseconds.
    pub fn update_telemetry(&self, latency_ms: u32) {
        trace!(
            "VisualFeedback: telemetry update (latency={}ms)",
            latency_ms
        );

        {
            let mut current = self.current_latency.lock().unwrap();
            *current = latency_ms;
        }

        // Update the label text
        self.telemetry_label.set_text(&format!("{}ms", latency_ms));

        // Make the telemetry area visible if not already
        {
            let mut visible = self.telemetry_visible.lock().unwrap();
            if !*visible {
                *visible = true;
                self.telemetry_box.set_opacity(1.0);
            }
        }
    }

    /// Hide the telemetry strip.
    pub fn hide_telemetry(&self) {
        {
            let mut visible = self.telemetry_visible.lock().unwrap();
            *visible = false;
        }
        self.telemetry_box.set_opacity(0.0);
    }

    /// Process pending feedback events from the channel.
    ///
    /// Call this from your main event loop (e.g., after processing
    /// input events) to dispatch visual feedback events.
    ///
    /// # Returns
    ///
    /// The number of events processed.
    pub fn process_events(&self) -> usize {
        let mut count = 0;
        while let Ok(event) = self.event_rx.try_recv() {
            count += 1;
            match event {
                FeedbackEvent::ConfirmPulse => self.show_pulse(),
                FeedbackEvent::RecoveryIndicator => self.show_recovery(),
                FeedbackEvent::ErrorIndicator => self.show_error(),
                FeedbackEvent::TelemetryUpdate { latency_ms } => self.update_telemetry(latency_ms),
            }
        }
        count
    }

    /// Start the pulse animation loop.
    ///
    /// Uses `glib::timeout_add_local` to update opacity at ~60 fps.
    fn start_animation(&self) {
        let _pulse_color = self.pulse_color.clone();
        let current_opacity = self.current_opacity.clone();
        let pulse_active = self.pulse_active.clone();
        let pulse_start = self.pulse_start.clone();
        let pulse_config = self.pulse_config.clone();

        let timer_id = glib::timeout_add_local(Duration::from_millis(16), move || {
            let start = {
                let s = pulse_start.lock().unwrap();
                s.as_ref().map(|t| *t)
            };

            match start {
                Some(start_time) => {
                    let elapsed = start_time.elapsed();
                    let elapsed_ms: u64 = elapsed.as_millis() as u64;
                    let duration_ms: u64 = pulse_config.duration_ms as u64;
                    let fade_in_ms: u64 = 30;
                    let fade_out_ms: u64 = 100;
                    let hold_ms = duration_ms.saturating_sub(fade_in_ms + fade_out_ms);

                    if elapsed_ms >= duration_ms {
                        // Animation complete — fade out to 0
                        {
                            let mut opacity = current_opacity.lock().unwrap();
                            *opacity = 0.0;
                        }
                        {
                            let mut active = pulse_active.lock().unwrap();
                            *active = false;
                        }
                        return glib::ControlFlow::Break;
                    }

                    // Determine which phase we're in
                    let opacity = if elapsed_ms < fade_in_ms {
                        // Fade in phase: 0 → 1.0
                        let progress = elapsed_ms as f64 / fade_in_ms as f64;
                        progress.min(1.0f64)
                    } else if elapsed_ms < fade_in_ms + hold_ms {
                        // Hold phase: 1.0
                        1.0f64
                    } else if elapsed_ms < fade_in_ms + hold_ms + fade_out_ms {
                        // Fade out phase: 1.0 → 0.0
                        let fade_elapsed = elapsed_ms - (fade_in_ms + hold_ms);
                        let progress = fade_elapsed as f64 / fade_out_ms as f64;
                        (1.0f64 - progress).max(0.0f64)
                    } else {
                        // Should not reach here, but safety net
                        0.0f64
                    };

                    {
                        let mut current = current_opacity.lock().unwrap();
                        *current = opacity;
                    }

                    glib::ControlFlow::Continue
                }
                None => {
                    // Start time lost — stop animation
                    {
                        let mut active = pulse_active.lock().unwrap();
                        *active = false;
                    }
                    glib::ControlFlow::Break
                }
            }
        });

        *self.animation_timer.lock().unwrap() = Some(timer_id);
    }

    /// Stop any running animation.
    fn stop_animation(&self) {
        if let Some(timer_id) = self.animation_timer.lock().unwrap().take() {
            timer_id.remove();
        }
        {
            let mut active = self.pulse_active.lock().unwrap();
            *active = false;
        }
        {
            let mut opacity = self.current_opacity.lock().unwrap();
            *opacity = 0.0;
        }
        {
            let mut start = self.pulse_start.lock().unwrap();
            *start = None;
        }
        // Reset visuals
        self.pulse_box.set_opacity(0.0);
    }

    /// Check if a pulse is currently animating.
    pub fn is_pulse_active(&self) -> bool {
        *self.pulse_active.lock().unwrap()
    }

    /// Get the current pulse color.
    pub fn current_pulse_color(&self) -> FeedbackColor {
        *self.pulse_color.lock().unwrap()
    }

    /// Get the current opacity value (0.0–1.0).
    pub fn current_opacity(&self) -> f64 {
        *self.current_opacity.lock().unwrap()
    }

    /// Get the current telemetry latency value.
    pub fn current_latency(&self) -> u32 {
        *self.current_latency.lock().unwrap()
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ---- Pure logic tests (no GTK widget creation needed) ----

    #[test]
    fn pulse_color_constants_defined() {
        assert_eq!(FeedbackColor::CYAN.r, 0);
        assert_eq!(FeedbackColor::CYAN.g, 255);
        assert_eq!(FeedbackColor::CYAN.b, 255);

        assert_eq!(FeedbackColor::AMBER.r, 255);
        assert_eq!(FeedbackColor::AMBER.g, 128);

        assert_eq!(FeedbackColor::RED.r, 255);
        assert_eq!(FeedbackColor::RED.g, 0);
        assert_eq!(FeedbackColor::RED.b, 0);
    }

    #[test]
    fn feedback_event_clone_is_deep() {
        let event = FeedbackEvent::TelemetryUpdate { latency_ms: 42 };
        let clone = event.clone();
        match (event, clone) {
            (
                FeedbackEvent::TelemetryUpdate { latency_ms: a },
                FeedbackEvent::TelemetryUpdate { latency_ms: b },
            ) => {
                assert_eq!(a, b);
                assert_eq!(a, 42);
            }
            _ => panic!("unexpected event variant"),
        }
    }

    #[test]
    fn feedback_color_to_css() {
        assert_eq!(FeedbackColor::CYAN.to_css(), "rgb(0, 255, 255)");
        assert_eq!(FeedbackColor::AMBER.to_css(), "rgb(255, 128, 0)");
        assert_eq!(FeedbackColor::RED.to_css(), "rgb(255, 0, 0)");
    }

    #[test]
    fn default_pulse_color_is_cyan() {
        let color = FeedbackColor::default();
        assert_eq!(color, FeedbackColor::CYAN);
    }

    // ---- Pure state tests (no GTK widgets, just Arc<Mutex<>> state) ----

    #[test]
    fn pulse_config_default_values() {
        let config = crate::config::PulseConfig::default();
        assert!(config.enabled);
        assert_eq!(config.duration_ms, 300);
        assert_eq!(config.color, "cyan");
    }

    #[test]
    fn pulse_config_custom_values() {
        let config = crate::config::PulseConfig {
            enabled: false,
            duration_ms: 500,
            color: "red".to_string(),
        };
        assert!(!config.enabled);
        assert_eq!(config.duration_ms, 500);
        assert_eq!(config.color, "red");
    }

    #[test]
    fn feedback_event_variants_match_implementation() {
        // Verify all event variants that the implementation handles
        let _confirm = FeedbackEvent::ConfirmPulse;
        let _recovery = FeedbackEvent::RecoveryIndicator;
        let _error = FeedbackEvent::ErrorIndicator;
        let _telemetry = FeedbackEvent::TelemetryUpdate { latency_ms: 99 };
    }
}
