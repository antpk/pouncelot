/// egui-based visual overlay for feed flash, error state, and telemetry.
///
/// Uses egui Area widgets for rendering on top of the wgpu video surface.
/// Compatible with egui 0.28 + wgpu 0.20.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use egui::{Align2, Color32, FontId, Pos2, Stroke, StrokeKind, Vec2};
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

/// Color for visual feedback — matches UX spec exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackColor {
    /// Cyan — success/switch complete.
    Green,
    /// Red — error/disconnected.
    Red,
    /// Amber — warning/reconnecting.
    Yellow,
    /// White — feed ID flash.
    White,
}

impl FeedbackColor {
    fn egui_color(&self) -> Color32 {
        match self {
            // UX spec: cyan=success, amber=warning, red=error
            FeedbackColor::Green => Color32::from_rgb(0, 255, 255),   // cyan
            FeedbackColor::Red => Color32::from_rgb(255, 0, 0),        // red
            FeedbackColor::Yellow => Color32::from_rgb(255, 128, 0),   // amber
            FeedbackColor::White => Color32::WHITE,
        }
    }
}

/// How long the persistent OSD (feed info bar + status dot) stays visible after last trigger.
const OSD_TIMEOUT_MS: u64 = 3000;

/// Total duration for the toggle indicator (fade-in + visible + fade-out).
const TOGGLE_INDICATOR_DURATION_MS: u64 = 1500;

/// OSD capture information displayed in the top-right info bar.
#[derive(Debug, Clone, Default)]
pub struct OsdInfo {
    /// Device/capture card name.
    pub device_name: String,
    /// Capture resolution.
    pub width: u32,
    pub height: u32,
    /// Pixel format (YUYV or RGBA).
    pub format: String,
}

impl OsdInfo {
    fn display_string(&self) -> String {
        if self.device_name.is_empty() && self.width == 0 {
            return String::new();
        }
        let mut parts = Vec::new();
        if !self.device_name.is_empty() {
            parts.push(self.device_name.clone());
        }
        if self.width > 0 && self.height > 0 {
            parts.push(format!("{}x{}", self.width, self.height));
        }
        if !self.format.is_empty() {
            parts.push(self.format.clone());
        }
        parts.join("  •  ")
    }
}

/// Overlay state for visual feedback.
///
/// Manages feed flash, error overlay, pulse, telemetry, instability indicator,
/// and a persistent OSD that fades out after inactivity.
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
    /// Instability indicator — yellow border when frame drops exceed threshold.
    instability: bool,
    /// When the persistent OSD (feed bar + status dot) should stop being drawn.
    /// None = always hidden; Some(t) = draw until time t passes.
    osd_visible_until: Option<Instant>,
    /// Current capture info shown in the OSD info bar.
    osd_info: OsdInfo,
    /// Toggle indicator — brief center-top text on KVM state change.
    toggle_indicator: Option<ToggleIndicator>,
    /// KVM connection status displayed in the bottom-left of the screen.
    pub kvm_connection_status: Option<String>,
}

impl Default for Overlay {
    fn default() -> Self {
        Self {
            error_state: ErrorState::None,
            error_timestamp: None,
            feed_flash: None,
            pulse: None,
            telemetry: TelemetryStrip::default(),
            instability: false,
            osd_visible_until: None, // OSD hidden by default
            osd_info: OsdInfo::default(),
            toggle_indicator: None,
            kvm_connection_status: None,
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

    /// Set the instability indicator state.
    /// When true, a yellow border is drawn around the window edge.
    pub fn set_instability(&mut self, active: bool) {
        if self.instability != active {
            debug!("Overlay instability: {}", active);
            self.instability = active;
        }
    }

    /// Set the KVM connection status text shown in the bottom-left overlay.
    pub fn set_kvm_connection_status(&mut self, status: String) {
        self.kvm_connection_status = Some(status);
    }

    /// Show the persistent OSD (feed info bar + status dot) for a brief period.
    /// This is called when a feed switch or other user action occurs.
    pub fn show_osd(&mut self) {
        let new_until = Instant::now() + Duration::from_millis(OSD_TIMEOUT_MS);
        debug!("OSD show_osd: setting visible until {:?}", new_until);
        self.osd_visible_until = Some(new_until);
    }

    /// Check if the persistent OSD should currently be drawn.
    pub fn is_osd_visible(&self) -> bool {
        let result = match self.osd_visible_until {
            Some(until) => {
                let remaining = until.elapsed();
                let visible = remaining < Duration::from_millis(OSD_TIMEOUT_MS);
                if visible { debug!("OSD is_osd_visible=true ({}ms elapsed)", remaining.as_millis()); }
                visible
            }
            None => false,
        };
        result
    }

    /// Update the OSD capture information.
    /// Call this whenever feed resolution or device changes.
    pub fn update_osd_info(&mut self, device_name: &str, width: u32, height: u32, is_yuyv: bool) {
        let format = if is_yuyv { "YUYV" } else { "RGBA" };
        self.osd_info = OsdInfo {
            device_name: device_name.to_string(),
            width,
            height,
            format: format.to_string(),
        };
    }

    /// Get the formatted OSD info string for rendering.
    pub fn get_osd_display_string(&self) -> String {
        self.osd_info.display_string()
    }

    // --- Getters for OSD state (used by window renderer for colored-rect overlays) ---

    /// Check if there is an active feed flash overlay.
    pub fn has_feed_flash(&self) -> bool {
        match self.feed_flash {
            Some(ref flash) => flash.start.elapsed() < Duration::from_millis(500),
            None => false,
        }
    }

    /// Get the current error state (returns None if expired).
    pub fn get_error_state(&self) -> ErrorState {
        if let Some(ref ts) = self.error_timestamp {
            if ts.elapsed() < Duration::from_secs(5) {
                return self.error_state;
            }
        }
        ErrorState::None
    }

    /// Check if telemetry data is available (entries have been recorded).
    pub fn has_telemetry(&self) -> bool {
        !self.telemetry.entries.is_empty() && self.telemetry.last_update.elapsed() < Duration::from_secs(1)
    }

    /// Check if the instability indicator (yellow border) should be drawn.
    pub fn get_instability(&self) -> bool {
        self.instability
    }

    /// Render the overlay using egui.
    ///
    /// Draws error overlay, feed flash, pulse, and telemetry strip
    /// using egui Area widgets for proper layering.
    pub fn render(&self, ctx: &egui::Context) {
        let viewport = ctx.content_rect();
        let size = viewport.size();
        debug!("Overlay render called: content={:?}, error={}, toggle_indicator={:?}",
            size, self.error_state, self.toggle_indicator.as_ref().map(|i| (&i.text, i.start.elapsed())));

        // Error overlay (centered, semi-transparent with red border)
        if self.error_state != ErrorState::None {
            let show_error = match self.error_timestamp {
                Some(ts) => ts.elapsed() < Duration::from_secs(5),
                None => false,
            };

            if show_error {
                let text = format!("{}", self.error_state);
                let font_id = FontId::monospace(24.0);
                let galley = ctx.fonts_mut(|f| f.layout_no_wrap(text.clone(), font_id.clone(), Color32::WHITE));
                let text_size = galley.rect.size();
                let text_pos = Pos2::new(
                    (size.x - text_size.x) / 2.0,
                    (size.y - text_size.y) / 2.0,
                );

                // Use an Area for the error overlay — draws on top of video
                egui::Area::new(egui::Id::new("error-overlay"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(Pos2::ZERO)
                    .show(ctx, |ui| {
                        ui.set_min_size(size);
                        ui.painter().rect_filled(
                            ui.max_rect(),
                            0.0,
                            Color32::from_rgba_premultiplied(0, 0, 0, 180),
                        );
                        // Red border around the window edge (8px thick)
                        ui.painter().rect_stroke(
                            ui.max_rect(),
                            0.0,
                            Stroke::new(8.0, Color32::from_rgb(255, 0, 0)),
                            StrokeKind::Middle,
                        );
                        // Centered error text
                        ui.painter().text(
                            text_pos,
                            Align2::CENTER_CENTER,
                            &text,
                            font_id,
                            Color32::from_rgb(255, 0, 0),
                        );
                    });
            }
        }

        // Toggle indicator (center-top, brief fade)
        if let Some(ref indicator) = self.toggle_indicator {
            let elapsed = indicator.start.elapsed();
            if elapsed < Duration::from_millis(TOGGLE_INDICATOR_DURATION_MS) {
                // Compute alpha for debug output
                let fade_in_dur = Duration::from_millis(100);
                let visible_dur = Duration::from_millis(1300);
                let alpha = if elapsed < fade_in_dur {
                    (elapsed.as_millis() as u8).min(255)
                } else if elapsed < fade_in_dur + visible_dur {
                    255
                } else {
                    let fade_out_elapsed = elapsed - (fade_in_dur + visible_dur);
                    (255u32.saturating_sub(fade_out_elapsed.as_millis() as u32)) as u8
                };
                debug!("Toggle indicator rendering: '{}' alpha={} (elapsed={:?})",
                    indicator.text, alpha, elapsed);
                let fade_in_dur = Duration::from_millis(100);
                let visible_dur = Duration::from_millis(1300);

                // Compute alpha: 0→255 during fade-in, 255 during visible, 255→0 during fade-out
                let alpha = if elapsed < fade_in_dur {
                    (elapsed.as_millis() as u8).min(255)
                } else if elapsed < fade_in_dur + visible_dur {
                    255
                } else {
                    // Last 100ms fade-out
                    let fade_out_elapsed = elapsed - (fade_in_dur + visible_dur);
                    (255u32.saturating_sub(fade_out_elapsed.as_millis() as u32)) as u8
                };

                let text_color = Color32::from_rgba_premultiplied(255, 255, 255, alpha);
                let font_id = FontId::monospace(16.0);
                let galley = ctx.fonts_mut(|f| f.layout_no_wrap(indicator.text.clone(), font_id.clone(), text_color));
                let text_size = galley.rect.size();
                let text_pos = Pos2::new(
                    size.x / 2.0 - text_size.x / 2.0,
                    20.0,
                );

                egui::Area::new(egui::Id::new("toggle-indicator"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(Pos2::ZERO)
                    .show(ctx, |ui| {
                        ui.set_min_size(size);
                        ui.painter().text(
                            text_pos,
                            Align2::CENTER_TOP,
                            &indicator.text,
                            font_id,
                            text_color,
                        );
                    });
            }
        }

        // Feed ID flash (centered, brief)
        if let Some(ref flash) = self.feed_flash {
            if flash.start.elapsed() < Duration::from_millis(500) {
                let text = format!("Feed {}", flash.feed);
                let font_id = FontId::monospace(32.0);
                let galley = ctx.fonts_mut(|f| f.layout_no_wrap(text.clone(), font_id.clone(), Color32::WHITE));
                let text_size = galley.rect.size();
                let text_pos = Pos2::new(
                    (size.x - text_size.x) / 2.0,
                    (size.y - text_size.y) / 2.0,
                );

                egui::Area::new(egui::Id::new("feed-flash"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(Pos2::ZERO)
                    .show(ctx, |ui| {
                        ui.set_min_size(size);
                        ui.painter().text(
                            text_pos,
                            Align2::CENTER_CENTER,
                            &text,
                            font_id,
                            Color32::WHITE,
                        );
                    });
            }
        }

        // Pulse confirmation (corner indicator)
        if let Some(ref pulse) = self.pulse {
            if pulse.start.elapsed() < Duration::from_millis(300) {
                let corner = Pos2::new(viewport.max.x - 20.0, viewport.min.y + 20.0);
                egui::Area::new(egui::Id::new("pulse"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(corner)
                    .show(ctx, |ui| {
                        ui.painter().circle_filled(corner, 8.0, pulse.color.egui_color());
                    });
            }
        }

        // Telemetry strip (bottom-left)
        self.telemetry.render(ctx);

        // Instability indicator — yellow border when frame drops exceed threshold
        if self.instability {
            egui::Area::new(egui::Id::new("instability-border"))
                .order(egui::Order::Foreground)
                .fixed_pos(Pos2::ZERO)
                .show(ctx, |ui| {
                    ui.set_min_size(size);
                    // Yellow border around the window edge (4px thick)
                    ui.painter().rect_stroke(
                        ui.max_rect(),
                        0.0,
                        Stroke::new(4.0, Color32::from_rgb(255, 255, 0)),
                        StrokeKind::Middle,
                    );
                });
        }

        // Persistent OSD info bar (device name, resolution, format)
        // Drawn as egui text on top of the wgpu dark background rect.
        if self.is_osd_visible() {
            let display_text = self.get_osd_display_string();
            debug!("OSD render: visible={}, text='{}', device='{}', {}x{}, format={}",
                self.is_osd_visible(), display_text,
                self.osd_info.device_name, self.osd_info.width, self.osd_info.height, self.osd_info.format);
            if !display_text.is_empty() {
                let bar_w = 280.0;
                let bar_h = 48.0;
                let font_id = FontId::monospace(13.0);
                let text_color = Color32::from_rgb(220, 220, 220);

                egui::Area::new(egui::Id::new("osd-info-bar"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(Pos2::ZERO)
                    .show(ctx, |ui| {
                        ui.set_min_size(size);
                        let text_rect = egui::Rect::from_min_size(
                            Pos2::new(viewport.max.x - bar_w - 4.0, 8.0),
                            Vec2::new(bar_w - 12.0, bar_h - 4.0),
                        );
                        ui.painter().text(
                            text_rect.min + Vec2::new(6.0, 2.0),
                            Align2::LEFT_TOP,
                            &display_text,
                            font_id,
                            text_color,
                        );
                    });
            }
        }

        // KVM connection status (bottom-left, above telemetry strip)
        if let Some(ref status) = self.kvm_connection_status {
            let font_id = FontId::monospace(14.0);
            let color = if status == "Connected" {
                Color32::from_rgb(0, 255, 0)       // green
            } else if status == "Disconnected" {
                Color32::from_rgb(255, 0, 0)        // red
            } else if status.starts_with("Err") {
                Color32::from_rgb(255, 128, 0)      // yellow/amber
            } else {
                Color32::WHITE
            };

            egui::Area::new(egui::Id::new("kvm-connection-status"))
                .order(egui::Order::Foreground)
                .fixed_pos(Pos2::ZERO)
                .show(ctx, |ui| {
                    ui.set_min_size(size);
                    let pos = Pos2::new(16.0, size.y - 50.0);
                    ui.painter().text(pos, Align2::LEFT_BOTTOM, status.clone(), font_id, color);
                });
        }

        // Note: Edge zone indicators are rendered separately by WindowManager
        // via Overlay::render_active_edges() to avoid borrow conflicts.
    }

    /// Render edge zone indicators given active edges and window size.
    pub fn render_active_edges(
        &self,
        ctx: &egui::Context,
        viewport: egui::Rect,
        active_edges: &HashSet<crate::input::Edge>,
    ) {
        if active_edges.is_empty() {
            return;
        }

        let edge_color = Color32::from_rgba_premultiplied(0, 255, 255, 60); // Semi-transparent cyan
        let line_thickness = 2.0;

        egui::Area::new(egui::Id::new("edge-indicators"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_size(viewport.size());
                let rect = ui.max_rect();

                if active_edges.contains(&crate::input::Edge::Top) {
                    ui.painter().hline(
                        egui::Rangef::new(rect.left(), rect.right()),
                        rect.top() + line_thickness,
                        Stroke::new(line_thickness, edge_color),
                    );
                }
                if active_edges.contains(&crate::input::Edge::Bottom) {
                    ui.painter().hline(
                        egui::Rangef::new(rect.left(), rect.right()),
                        rect.bottom() - line_thickness,
                        Stroke::new(line_thickness, edge_color),
                    );
                }
                if active_edges.contains(&crate::input::Edge::Left) {
                    ui.painter().vline(
                        rect.left() + line_thickness,
                        egui::Rangef::new(rect.top(), rect.bottom()),
                        Stroke::new(line_thickness, edge_color),
                    );
                }
                if active_edges.contains(&crate::input::Edge::Right) {
                    ui.painter().vline(
                        rect.right() - line_thickness,
                        egui::Rangef::new(rect.top(), rect.bottom()),
                        Stroke::new(line_thickness, edge_color),
                    );
                }
            });
    }

    /// Show the toggle indicator — brief center-top text on KVM state change.
    pub fn show_toggle_indicator(&mut self, active: bool) {
        let (text, color) = if active {
            ("KVM ACTIVE".to_string(), FeedbackColor::Green)
        } else {
            ("KVM PASSIVE".to_string(), FeedbackColor::Yellow)
        };
        self.toggle_indicator = Some(ToggleIndicator {
            text,
            color,
            start: Instant::now(),
        });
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

/// Toggle indicator shown on state change (brief, fades).
struct ToggleIndicator {
    /// "KVM Active" or "KVM Passive"
    text: String,
    /// Color: green for active, amber/yellow for passive (not applied to text — pulse provides color feedback).
    #[allow(dead_code)]
    color: FeedbackColor,
    /// When the indicator started showing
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

    /// Render the telemetry strip using egui.
    fn render(&self, ctx: &egui::Context) {
        if self.entries.is_empty() {
            return;
        }

        let viewport = ctx.content_rect();
        let _strip_height = 24.0;

        egui::Area::new(egui::Id::new("telemetry-strip"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::ZERO)
            .show(ctx, |ui| {
                let strip_size = Vec2::new(viewport.width(), 24.0);
                ui.set_min_size(strip_size);
                // Semi-transparent background
                ui.painter().rect_filled(
                    ui.max_rect(),
                    0.0,
                    Color32::from_rgba_premultiplied(0, 0, 0, 128),
                );

                // Telemetry text
                let font_id = FontId::monospace(12.0);
                let text = self.entries
                    .iter()
                    .map(|(label, value)| format!("{}: {}", label, value))
                    .collect::<Vec<_>>()
                    .join("  ");

                ui.painter().text(
                    Pos2::new(8.0, 4.0),
                    Align2::LEFT_TOP,
                    &text,
                    font_id,
                    Color32::from_rgb(180, 180, 180),
                );
            });
    }
}
