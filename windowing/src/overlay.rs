/// egui-based visual overlay for feed flash, error state, and telemetry.
///
/// All overlay visuals are painted through egui Areas in `Order::Foreground`;
/// the caller is responsible for tessellating the resulting `FullOutput`
/// shapes and presenting them on the video surface.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use egui::{Color32, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2};
use log::debug;

use crate::network_status::NetworkFeedStatus;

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

/// Fade-out duration at the end of the OSD visibility window.
const OSD_FADE_MS: u64 = 300;

/// Total duration for the toggle indicator (fade-in + hold + fade-out).
pub const TOGGLE_INDICATOR_DURATION_MS: u64 = 1500;

/// Toggle indicator alpha envelope: fade-in, hold, fade-out (sums to
/// `TOGGLE_INDICATOR_DURATION_MS`).
const TOGGLE_FADE_IN_MS: u64 = 30;
const TOGGLE_HOLD_MS: u64 = 1400;
const TOGGLE_FADE_OUT_MS: u64 = 70;

/// Shared overlay styling: margins, corner radius, panel fill and text colors.
const OVERLAY_MARGIN: f32 = 12.0;
const OVERLAY_CORNER_RADIUS: f32 = 8.0;
const OVERLAY_PANEL_FILL: Color32 = Color32::from_black_alpha(170);
const OVERLAY_TEXT: Color32 = Color32::from_gray(235);
const OVERLAY_TEXT_DIM: Color32 = Color32::from_gray(170);

/// Status dot / KVM status colors.
const COLOR_OK: Color32 = Color32::from_rgb(80, 220, 100);
const COLOR_WARN: Color32 = Color32::from_rgb(240, 180, 60);
const COLOR_ERROR: Color32 = Color32::from_rgb(240, 80, 80);

/// OSD alpha at time `now`: 1.0 while the visibility window is open, fading
/// linearly over the last `OSD_FADE_MS` of it, and 0.0 once the window has
/// passed. `None` means the OSD was never shown. Pure function of `now` so
/// the visibility/fade boundaries can be tested without sleeping.
fn osd_alpha(until: Option<Instant>, now: Instant) -> f32 {
    match until {
        None => 0.0,
        Some(until) => {
            if now >= until {
                0.0
            } else {
                let remaining = until.saturating_duration_since(now);
                (remaining.as_secs_f32() / (OSD_FADE_MS as f32 / 1000.0)).clamp(0.0, 1.0)
            }
        }
    }
}

/// Alpha envelope of the toggle indicator over its lifetime: linear fade-in
/// over `TOGGLE_FADE_IN_MS`, hold at 1.0 for `TOGGLE_HOLD_MS`, linear
/// fade-out over `TOGGLE_FADE_OUT_MS`, and 0.0 once
/// `TOGGLE_INDICATOR_DURATION_MS` has elapsed. Pure function of `elapsed`
/// so the envelope boundaries can be tested without sleeping.
fn toggle_envelope_alpha(elapsed: Duration) -> f32 {
    let fade_in = Duration::from_millis(TOGGLE_FADE_IN_MS);
    let hold_end = fade_in + Duration::from_millis(TOGGLE_HOLD_MS);
    let total = Duration::from_millis(TOGGLE_INDICATOR_DURATION_MS);
    if elapsed >= total {
        0.0
    } else if elapsed < fade_in {
        (elapsed.as_secs_f32() / (TOGGLE_FADE_IN_MS as f32 / 1000.0)).clamp(0.0, 1.0)
    } else if elapsed < hold_end {
        1.0
    } else {
        ((total - elapsed).as_secs_f32() / (TOGGLE_FADE_OUT_MS as f32 / 1000.0)).clamp(0.0, 1.0)
    }
}

/// Lays out `text` without wrapping so callers can measure and paint it.
fn layout_text(ctx: &egui::Context, text: &str, font_id: FontId, color: Color32) -> std::sync::Arc<egui::Galley> {
    ctx.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font_id, color))
}

/// Scales a color's alpha by `factor` (clamped to 0..=1). Color32 stores
/// premultiplied channels, so scale all of them; rebuilding via
/// Pill color for each network feed status (story 5.1).
fn network_status_color(status: &NetworkFeedStatus) -> Color32 {
    match status {
        NetworkFeedStatus::Streaming => Color32::from_rgb(80, 220, 120),
        NetworkFeedStatus::Connecting => Color32::from_rgb(120, 180, 255),
        NetworkFeedStatus::Reconnecting { .. } => Color32::from_rgb(255, 190, 80),
        NetworkFeedStatus::NotPaired { .. } => Color32::from_rgb(255, 140, 60),
        NetworkFeedStatus::HostUnreachable | NetworkFeedStatus::StreamFailed { .. } => {
            Color32::from_rgb(255, 90, 90)
        }
    }
}

/// `from_rgba_unmultiplied` from the stored rgb double-premultiplied and
/// darkened translucent non-black colours.
fn with_alpha(color: Color32, factor: f32) -> Color32 {
    color.gamma_multiply(factor.clamp(0.0, 1.0))
}

/// Edge zone indicator colour: semi-transparent cyan. Must be built from
/// unmultiplied components — premultiplied storage requires rgb <= a, and
/// building it with `from_rgba_premultiplied` would store rgb 255 > a 60,
/// an invalid premultiplied colour that renders additively (too bright).
/// A pure fn so a regression test can pin the construction.
fn edge_indicator_color() -> Color32 {
    Color32::from_rgba_unmultiplied(0, 255, 255, 60)
}

/// Color for a KVM connection status string.
fn kvm_status_color(status: &str) -> Color32 {
    if status == "Connected" {
        COLOR_OK
    } else if status == "Disconnected" {
        COLOR_ERROR
    } else if status.starts_with("Err") {
        COLOR_WARN
    } else {
        OVERLAY_TEXT
    }
}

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
    /// Bumped whenever overlay state changes — persistent (error state,
    /// instability, KVM status) and timed triggers (OSD start, toggle
    /// indicator, feed flash, pulse) — so the window can redraw once even
    /// when no video frames are arriving.
    state_generation: u64,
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
    /// KVM toggle flash — brief labelled pill at top-centre on state change.
    kvm_toggle_flash: Option<(FeedbackColor, Instant)>,
    /// KVM connection status displayed in the bottom-left of the screen.

    pub kvm_connection_status: Option<String>,
    /// Network (gamestream) feed status line shown in the bottom-left
    /// (story 5.1). `None` for V4L2 and mock feeds — nothing new is drawn.
    pub network_status: Option<NetworkFeedStatus>,
}

impl Default for Overlay {
    fn default() -> Self {
        Self {
            state_generation: 0,
            error_state: ErrorState::None,
            error_timestamp: None,
            feed_flash: None,
            pulse: None,
            telemetry: TelemetryStrip::default(),
            instability: false,
            osd_visible_until: None, // OSD hidden by default
            osd_info: OsdInfo::default(),
            kvm_toggle_flash: None,
            kvm_connection_status: None,
            network_status: None,
        }
    }
}

impl Overlay {
    /// Set the error state.
    pub fn set_error_state(&mut self, state: ErrorState) {
        if self.error_state != state {
            self.state_generation += 1;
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
        self.state_generation += 1;
    }

    /// Show a pulse confirmation.
    pub fn show_pulse(&mut self, color: FeedbackColor) {
        self.pulse = Some(Pulse {
            color,
            start: Instant::now(),
        });
        self.state_generation += 1;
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
            self.state_generation += 1;
            self.instability = active;
        }
    }

    /// Set the KVM connection status text shown in the bottom-left overlay.
    pub fn set_kvm_connection_status(&mut self, status: String) {
        if self.kvm_connection_status.as_deref() != Some(status.as_str()) {
            self.state_generation += 1;
            self.kvm_connection_status = Some(status);
        }
    }

    /// Set the network feed status line shown in the bottom-left overlay
    /// (story 5.1). `None` clears it — V4L2 and mock feeds show nothing.
    /// The generation is bumped only on an actual change so the event loop's
    /// redraw scheduling does not spin on repeated identical statuses.
    /// The network status to draw, if any. A healthy stream ("Streaming")
    /// draws nothing so the pill never covers the remote desktop; it only
    /// appears while connecting, reconnecting, or when something is wrong.
    fn visible_network_status(&self) -> Option<&NetworkFeedStatus> {
        self.network_status
            .as_ref()
            .filter(|s| !matches!(s, NetworkFeedStatus::Streaming))
    }

    pub fn set_network_status(&mut self, status: Option<NetworkFeedStatus>) {
        if self.network_status != status {
            self.state_generation += 1;
            self.network_status = status;
        }
    }

    /// Counter bumped on overlay state changes: persistent ones (error state,
    /// instability, KVM connection status) and timed triggers (OSD start,
    /// toggle indicator, feed flash, pulse). Compare with the last rendered
    /// value to decide whether a redraw is needed without video frames.
    pub fn state_generation(&self) -> u64 {
        self.state_generation
    }

    /// Show the persistent OSD (feed info bar + status dot) for a brief period.
    /// This is called when a feed switch or other user action occurs.
    pub fn show_osd(&mut self) {
        let new_until = Instant::now() + Duration::from_millis(OSD_TIMEOUT_MS);
        debug!("OSD show_osd: setting visible until {:?}", new_until);
        // Only bump on the hidden -> visible transition ("OSD start"): the
        // window calls this on every mouse-move while the cursor sits in an
        // edge zone, and bumping unconditionally would make each of those
        // calls look like a fresh overlay change, bypassing the redraw
        // throttle. While the OSD is already visible the redraw path is
        // covered by is_osd_visible() anyway.
        if !self.is_osd_visible() {
            self.state_generation += 1;
        }
        self.osd_visible_until = Some(new_until);
    }

    /// Check if the persistent OSD should currently be drawn.
    pub fn is_osd_visible(&self) -> bool {
        osd_alpha(self.osd_visible_until, Instant::now()) > 0.0
    }

    /// Update the OSD capture information.
    /// Call this whenever feed resolution or device changes.
    pub fn update_osd_info(&mut self, device_name: &str, width: u32, height: u32, is_yuyv: bool) {
        let format = if is_yuyv { "YUYV" } else { "RGBA" };
        let changed = self.osd_info.device_name != device_name
            || self.osd_info.width != width
            || self.osd_info.height != height
            || self.osd_info.format != format;
        if changed {
            self.osd_info = OsdInfo {
                device_name: device_name.to_string(),
                width,
                height,
                format: format.to_string(),
            };
            self.state_generation += 1;
        }
    }

    /// Get the formatted OSD info string for rendering.
    pub fn get_osd_display_string(&self) -> String {
        self.osd_info.display_string()
    }

    // --- Getters for overlay state (used by window.rs to drive redraws) ---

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

    /// Whether the error overlay is currently visible (set within the last 5 s).
    ///
    /// Single source of truth for the error overlay's visibility window, used
    /// by both [`Overlay::has_active_feedback`] and [`Overlay::needs_repaint`]
    /// so the clear frame after expiry is always requested — even when no
    /// video frames arrive to drive redraws.
    pub fn error_visible(&self) -> bool {
        self.error_state != ErrorState::None
            && self
                .error_timestamp
                .map(|t| t.elapsed() < Duration::from_secs(5))
                .unwrap_or(false)
    }

    /// Check if telemetry data is available (entries have been recorded).
    pub fn has_telemetry(&self) -> bool {
        !self.telemetry.entries.is_empty() && self.telemetry.last_update.elapsed() < Duration::from_secs(1)
    }

    /// Check if the instability indicator (yellow border) should be drawn.
    pub fn get_instability(&self) -> bool {
        self.instability
    }

    /// Whether any timed overlay element is currently live and needs repainting.
    pub fn needs_repaint(&self) -> bool {
        self.is_osd_visible()
            || self.error_visible()
            || self.has_active_feedback()
            || self.has_kvm_toggle_flash()
            || self.has_telemetry()
    }

    /// Render the overlay using egui.
    ///
    /// Draws the OSD info panel, KVM toggle indicator, feed flash, pulse, error
    /// overlay, instability border, KVM status pill, and telemetry strip as
    /// painter-based egui areas on top of the video surface.
    pub fn render(&self, ctx: &egui::Context) {
        let viewport = ctx.content_rect();

        // A layer painter (not an egui::Area): Areas get an invisible sizing
        // pass on first show and a fade-in, which would hide or delay
        // short-lived indicators.
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("overlay")));
        self.render_error_overlay(&p, viewport);
        self.render_instability_border(&p, viewport);
        self.render_feed_flash(&p, viewport);
        self.render_pulse(&p, viewport);
        self.render_osd_panel(&p, viewport);
        self.render_toggle_indicator(&p, viewport);
        self.render_kvm_status_pill(&p, viewport);
        self.render_network_status_pill(&p, viewport);
        self.telemetry.render(&p);

        // Note: Edge zone indicators are rendered separately by WindowManager
        // via Overlay::render_active_edges() to avoid borrow conflicts.
    }

    /// Full-screen dim + red border + centred panel with the error message.
    fn render_error_overlay(&self, p: &egui::Painter, viewport: Rect) {
        let error = self.get_error_state();
        if error == ErrorState::None {
            return;
        }

        // Dim the whole screen.
        p.rect_filled(viewport, 0.0, Color32::from_black_alpha(128));
        // Red border around the window edge.
        p.rect_stroke(
            viewport,
            0.0,
            Stroke::new(4.0, COLOR_ERROR),
            StrokeKind::Inside,
        );

        // Centred panel with the error text.
        let text = error.to_string();
        let galley = layout_text(p.ctx(), &text, FontId::proportional(22.0), COLOR_ERROR);
        let pad = 16.0;
        let center = viewport.center();
        let panel = Rect::from_center_size(center, galley.size() + Vec2::splat(2.0 * pad));
        p.rect(panel, OVERLAY_CORNER_RADIUS, OVERLAY_PANEL_FILL, Stroke::NONE, StrokeKind::Middle);
        p.galley(center - galley.size() / 2.0, galley, COLOR_ERROR);
    }

    /// Yellow border on all four edges when frame drops exceed threshold.
    fn render_instability_border(&self, p: &egui::Painter, viewport: Rect) {
        if !self.instability {
            return;
        }
        p.rect_stroke(
            viewport,
            0.0,
            Stroke::new(4.0, Color32::from_rgb(255, 216, 64)),
            StrokeKind::Inside,
        );
    }

    /// Large centred "Feed {n}" panel for a brief period after a feed switch.
    fn render_feed_flash(&self, p: &egui::Painter, viewport: Rect) {
        let flash = match &self.feed_flash {
            Some(f) if f.start.elapsed() < Duration::from_millis(500) => f,
            _ => return,
        };
        let text = format!("Feed {}", flash.feed);
        let galley = layout_text(p.ctx(), &text, FontId::proportional(40.0), OVERLAY_TEXT);
        let pad = 20.0;
        let center = viewport.center();
        let panel = Rect::from_center_size(center, galley.size() + Vec2::splat(2.0 * pad));
        p.rect(panel, OVERLAY_CORNER_RADIUS, OVERLAY_PANEL_FILL, Stroke::NONE, StrokeKind::Middle);
        p.galley(center - galley.size() / 2.0, galley, OVERLAY_TEXT);
    }

    /// Pulse confirmation dot in the top-right corner.
    fn render_pulse(&self, p: &egui::Painter, viewport: Rect) {
        let pulse = match &self.pulse {
            Some(p) if p.start.elapsed() < Duration::from_millis(300) => p,
            _ => return,
        };
        let corner = viewport.max - Vec2::splat(20.0);
        p.circle_filled(corner, 8.0, pulse.color.egui_color());
    }

    /// Top-right OSD panel: status dot, device name, resolution/format line,
    /// and KVM connection status. Fades out over the last `OSD_FADE_MS` of the
    /// visibility window.
    fn render_osd_panel(&self, p: &egui::Painter, viewport: Rect) {
        // Fade alpha over the last OSD_FADE_MS of the visible window.
        let fade = osd_alpha(self.osd_visible_until, Instant::now());
        if fade <= 0.0 {
            return;
        }

        let name = self.osd_info.device_name.as_str();
        let has_resolution = self.osd_info.width > 0 && self.osd_info.height > 0;
        let resolution_line = if has_resolution {
            Some(format!(
                "{}×{} · {}",
                self.osd_info.width, self.osd_info.height, self.osd_info.format
            ))
        } else {
            None
        };
        let kvm_line = self.kvm_connection_status.as_deref();

        if name.is_empty() && resolution_line.is_none() && kvm_line.is_none() {
            return;
        }

        let name_font = FontId::proportional(15.0);
        let small_font = FontId::proportional(13.0);
        let text_color = with_alpha(OVERLAY_TEXT, fade);
        let dim_color = with_alpha(OVERLAY_TEXT_DIM, fade);

        let name_galley = layout_text(p.ctx(), name, name_font, text_color);
        let resolution_galley = resolution_line
            .as_deref()
            .map(|s| layout_text(p.ctx(), s, small_font.clone(), dim_color));
        let kvm_galley = kvm_line
            .map(|s| layout_text(p.ctx(), s, small_font, with_alpha(kvm_status_color(s), fade)));

        let pad = 10.0;
        let dot_radius = 5.0;
        let dot_gap = 8.0;
        let line_gap = 4.0;

        let text_width = name_galley
            .size()
            .x
            .max(resolution_galley.as_ref().map(|g| g.size().x).unwrap_or(0.0))
            .max(kvm_galley.as_ref().map(|g| g.size().x).unwrap_or(0.0));
        let width = 2.0 * pad + 2.0 * dot_radius + dot_gap + text_width;
        let height = 2.0 * pad
            + name_galley.size().y.max(2.0 * dot_radius)
            + resolution_galley.as_ref().map(|g| g.size().y + line_gap).unwrap_or(0.0)
            + kvm_galley.as_ref().map(|g| g.size().y + line_gap).unwrap_or(0.0);

        let panel = Rect::from_min_size(
            Pos2::new(
                viewport.max.x - OVERLAY_MARGIN - width,
                viewport.min.y + OVERLAY_MARGIN,
            ),
            Vec2::new(width, height),
        );
        p.rect(
            panel,
            OVERLAY_CORNER_RADIUS,
            with_alpha(OVERLAY_PANEL_FILL, fade),
            Stroke::NONE,
            StrokeKind::Middle,
        );

        // Status dot: green when a capture resolution is known, red otherwise.
        let dot_color = if has_resolution { COLOR_OK } else { COLOR_ERROR };
        let dot_center = Pos2::new(
            panel.left() + pad + dot_radius,
            panel.top() + pad + name_galley.size().y / 2.0,
        );
        p.circle_filled(dot_center, dot_radius, with_alpha(dot_color, fade));

        // Text lines, left-aligned after the dot.
        let text_x = panel.left() + pad + 2.0 * dot_radius + dot_gap;
        let mut y = panel.top() + pad;
        let name_height = name_galley.size().y;
        p.galley(Pos2::new(text_x, y), name_galley, text_color);
        y += name_height + line_gap;
        if let Some(galley) = resolution_galley {
            let line_height = galley.size().y;
            p.galley(Pos2::new(text_x, y), galley, dim_color);
            y += line_height + line_gap;
        }
        if let Some((status, galley)) = kvm_line.zip(kvm_galley) {
            p.galley(Pos2::new(text_x, y), galley, with_alpha(kvm_status_color(status), fade));
        }
    }

    /// Top-centre pill announcing KVM state changes: "KVM ACTIVE" (green tint)
    /// or "KVM PASSIVE" (amber tint), with a fade-in/hold/fade-out alpha envelope.
    fn render_toggle_indicator(&self, p: &egui::Painter, viewport: Rect) {
        let (color, start) = match self.kvm_toggle_flash {
            Some(v) => v,
            None => return,
        };
        let elapsed = start.elapsed();
        if elapsed >= Duration::from_millis(TOGGLE_INDICATOR_DURATION_MS) {
            return;
        }

        // Alpha envelope: fade in, hold, fade out.
        let alpha = toggle_envelope_alpha(elapsed);

        let (label, tint) = match color {
            FeedbackColor::Green => ("KVM ACTIVE", Color32::from_rgb(30, 140, 60)),
            _ => ("KVM PASSIVE", Color32::from_rgb(180, 120, 20)),
        };

        let galley = layout_text(p.ctx(), label, FontId::proportional(18.0), with_alpha(Color32::WHITE, alpha));
        let pad = Vec2::new(16.0, 8.0);
        let size = galley.size() + pad * 2.0;
        let center = Pos2::new(viewport.center().x, viewport.min.y + OVERLAY_MARGIN + size.y / 2.0);
        let pill = Rect::from_center_size(center, size);
        p.rect(pill, size.y / 2.0, with_alpha(tint, alpha), Stroke::NONE, StrokeKind::Middle);
        p.galley(center - galley.size() / 2.0, galley, Color32::WHITE);
    }

    /// Small bottom-left pill with the KVM connection status, shown only when
    /// the OSD panel is hidden and the status reports a problem ("Disconnected"
    /// or an "Err..." message from window.rs), so problems stay visible. Other
    /// statuses ("Connected", "See-only") are not problems — drawing them here
    /// would leave the pill on screen permanently on see-only targets.
    fn render_kvm_status_pill(&self, p: &egui::Painter, viewport: Rect) {
        if self.is_osd_visible() {
            return;
        }
        let status = match &self.kvm_connection_status {
            Some(s) if s == "Disconnected" || s.starts_with("Err") => s.as_str(),
            _ => return,
        };
        let color = kvm_status_color(status);
        let galley = layout_text(p.ctx(), status, FontId::proportional(13.0), color);
        let pad = Vec2::new(10.0, 5.0);
        let size = galley.size() + pad * 2.0;
        // Sit above the telemetry strip when it is visible, and above the
        // network status pill when it is showing (story 5.1). The network
        // pill's height is measured the same way its own renderer measures
        // it, so the two pills stack without a hard-coded constant.
        let mut bottom_offset = if self.has_telemetry() { 30.0 } else { 0.0 };
        if let Some(net_status) = self.visible_network_status() {
            let net_galley = layout_text(
                p.ctx(),
                &net_status.display(),
                FontId::proportional(13.0),
                Color32::WHITE,
            );
            bottom_offset += net_galley.size().y + pad.y * 2.0;
        }
        let bottom = viewport.max.y - OVERLAY_MARGIN - bottom_offset;
        let pill = Rect::from_min_size(
            Pos2::new(viewport.min.x + OVERLAY_MARGIN, bottom - size.y),
            size,
        );
        p.rect(pill, size.y / 2.0, OVERLAY_PANEL_FILL, Stroke::NONE, StrokeKind::Middle);
        p.galley(pill.min + pad, galley, color);
    }

    /// Small bottom-left pill with the active network feed's status
    /// (story 5.1): "Connecting…", "Streaming", a reconnect countdown, or a
    /// pairing / reachability error. `None` (V4L2 and mock feeds) renders
    /// nothing, and so does a healthy "Streaming" state (see `visible_network_status`).
    fn render_network_status_pill(&self, p: &egui::Painter, viewport: Rect) {
        let Some(status) = self.visible_network_status() else {
            return;
        };
        let color = network_status_color(status);
        let galley = layout_text(p.ctx(), &status.display(), FontId::proportional(13.0), color);
        let pad = Vec2::new(10.0, 5.0);
        let size = galley.size() + pad * 2.0;
        // Sit above the telemetry strip when it is visible.
        let telemetry_offset = if self.has_telemetry() { 30.0 } else { 0.0 };
        let bottom = viewport.max.y - OVERLAY_MARGIN - telemetry_offset;
        let pill = Rect::from_min_size(
            Pos2::new(viewport.min.x + OVERLAY_MARGIN, bottom - size.y),
            size,
        );
        p.rect(pill, size.y / 2.0, OVERLAY_PANEL_FILL, Stroke::NONE, StrokeKind::Middle);
        p.galley(pill.min + pad, galley, color);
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

        let edge_color = edge_indicator_color();
        let line_thickness = 2.0;

        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("edge-indicators")));
        let rect = viewport;

        if active_edges.contains(&crate::input::Edge::Top) {
            p.hline(
                egui::Rangef::new(rect.left(), rect.right()),
                rect.top() + line_thickness,
                Stroke::new(line_thickness, edge_color),
            );
        }
        if active_edges.contains(&crate::input::Edge::Bottom) {
            p.hline(
                egui::Rangef::new(rect.left(), rect.right()),
                rect.bottom() - line_thickness,
                Stroke::new(line_thickness, edge_color),
            );
        }
        if active_edges.contains(&crate::input::Edge::Left) {
            p.vline(
                rect.left() + line_thickness,
                egui::Rangef::new(rect.top(), rect.bottom()),
                Stroke::new(line_thickness, edge_color),
            );
        }
        if active_edges.contains(&crate::input::Edge::Right) {
            p.vline(
                rect.right() - line_thickness,
                egui::Rangef::new(rect.top(), rect.bottom()),
                Stroke::new(line_thickness, edge_color),
            );
        }
    }

    /// Show the toggle indicator — a brief labelled pill at top-centre on KVM
    /// state change.
    ///
    /// Renders "KVM ACTIVE" (green tint) or "KVM PASSIVE" (amber tint) with an
    /// alpha envelope over `TOGGLE_INDICATOR_DURATION_MS`: fade in over
    /// `TOGGLE_FADE_IN_MS`, hold, then fade out over `TOGGLE_FADE_OUT_MS`.
    pub fn show_toggle_indicator(&mut self, active: bool) {
        let color = if active { FeedbackColor::Green } else { FeedbackColor::Yellow };
        self.kvm_toggle_flash = Some((color, Instant::now()));
        self.state_generation += 1;
    }

    /// Check if any visual feedback is active.
    pub fn has_active_feedback(&self) -> bool {
        let has_flash = self.feed_flash.as_ref()
            .map(|f| f.start.elapsed() < Duration::from_millis(500))
            .unwrap_or(false);
        let has_pulse = self.pulse.as_ref()
            .map(|p| p.start.elapsed() < Duration::from_millis(300))
            .unwrap_or(false);
        has_flash || has_pulse || self.error_visible()
    }

    /// Check whether the KVM toggle flash is currently visible.
    pub fn has_kvm_toggle_flash(&self) -> bool {
        self.kvm_toggle_flash
            .map(|(_, start)| start.elapsed() < Duration::from_millis(TOGGLE_INDICATOR_DURATION_MS))
            .unwrap_or(false)
    }

    /// Get the KVM toggle flash color and elapsed time, if active.
    pub fn get_kvm_toggle_flash(&self) -> Option<(FeedbackColor, Duration)> {
        self.kvm_toggle_flash
            .map(|(color, start)| (color, start.elapsed()))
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

    /// Render the telemetry strip using egui.
    fn render(&self, p: &egui::Painter) {
        // Same 1 s freshness gate as `Overlay::has_telemetry`: stale values
        // are hidden instead of drawn forever (and the KVM pill, which moves
        // up only while telemetry is fresh, would overlap them).
        if self.entries.is_empty() || self.last_update.elapsed() >= Duration::from_secs(1) {
            return;
        }

        let viewport = p.ctx().content_rect();
        let text = self
            .entries
            .iter()
            .map(|(label, value)| format!("{}: {}", label, value))
            .collect::<Vec<_>>()
            .join("  ");
        let galley = layout_text(p.ctx(), &text, FontId::proportional(12.0), OVERLAY_TEXT_DIM);
        let pad = Vec2::new(10.0, 5.0);
        let size = galley.size() + pad * 2.0;
        let strip = Rect::from_min_size(
            Pos2::new(
                viewport.min.x + OVERLAY_MARGIN,
                viewport.max.y - OVERLAY_MARGIN - size.y,
            ),
            size,
        );

        p.rect(strip, OVERLAY_CORNER_RADIUS, OVERLAY_PANEL_FILL, Stroke::NONE, StrokeKind::Middle);
        p.galley(strip.min + pad, galley, OVERLAY_TEXT_DIM);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::epaint::Shape;

    /// Runs `overlay.render` headlessly on a 1280x720 screen and collects every
    /// text shape with its screen position and size.
    ///
    /// A single pass must be enough: the overlay paints on a layer painter, so
    /// there is no Area sizing pass or fade-in to hide a first-frame indicator.
    fn rendered_texts(overlay: &Overlay) -> Vec<(String, Pos2, Vec2)> {
        let ctx = egui::Context::default();
        let raw_input = |time: f64| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
            time: Some(time),
            ..Default::default()
        };
        let output = ctx.run_ui(raw_input(0.0), |ctx| overlay.render(ctx.ctx()));
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_shape(&clipped.shape, &mut texts);
        }
        texts
    }

    /// Walks the shape tree collecting text galleys.
    fn collect_shape(shape: &Shape, out: &mut Vec<(String, Pos2, Vec2)>) {
        match shape {
            Shape::Text(t) => out.push((t.galley.text().to_string(), t.pos, t.galley.size())),
            Shape::Vec(shapes) => {
                for s in shapes {
                    collect_shape(s, out);
                }
            }
            _ => {}
        }
    }

    fn joined(texts: &[(String, Pos2, Vec2)]) -> String {
        texts
            .iter()
            .map(|(t, _, _)| t.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn toggle_indicator_active_shows_label() {
        let mut overlay = Overlay::default();
        overlay.show_toggle_indicator(true);
        let texts = rendered_texts(&overlay);
        assert!(joined(&texts).contains("KVM ACTIVE"), "shapes: {texts:?}");
    }

    #[test]
    fn toggle_indicator_passive_shows_label() {
        let mut overlay = Overlay::default();
        overlay.show_toggle_indicator(false);
        let texts = rendered_texts(&overlay);
        assert!(joined(&texts).contains("KVM PASSIVE"), "shapes: {texts:?}");
    }

    #[test]
    fn osd_panel_shows_device_and_resolution() {
        let mut overlay = Overlay::default();
        overlay.update_osd_info("Cam", 1920, 1080, true);
        overlay.show_osd();
        let texts = rendered_texts(&overlay);
        let all = joined(&texts);
        assert!(all.contains("Cam"), "shapes: {texts:?}");
        assert!(all.contains("1920×1080"), "shapes: {texts:?}");
    }

    #[test]
    fn feed_flash_shows_label() {
        let mut overlay = Overlay::default();
        overlay.flash_feed_id(1);
        let texts = rendered_texts(&overlay);
        assert!(joined(&texts).contains("Feed"), "shapes: {texts:?}");
    }

    #[test]
    fn error_overlay_shows_error_text() {
        let mut overlay = Overlay::default();
        overlay.set_error_state(ErrorState::Disconnected);
        let texts = rendered_texts(&overlay);
        assert!(
            joined(&texts).contains(&ErrorState::Disconnected.to_string()),
            "shapes: {texts:?}"
        );
    }

    #[test]
    fn osd_text_stays_within_screen() {
        let mut overlay = Overlay::default();
        overlay.update_osd_info("A very long capture device name", 3840, 2160, false);
        overlay.set_kvm_connection_status("Err(serial): timeout".to_string());
        overlay.show_osd();
        let texts = rendered_texts(&overlay);
        assert!(!texts.is_empty(), "no text shapes emitted");
        for (text, pos, size) in &texts {
            assert!(
                pos.x >= 0.0 && pos.x + size.x <= 1280.0,
                "text {:?} at {:?} escapes the 1280px screen",
                text,
                pos
            );
            assert!(
                pos.y >= 0.0 && pos.y + size.y <= 720.0,
                "text {:?} at {:?} escapes the 720px screen",
                text,
                pos
            );
        }
    }

    #[test]
    fn osd_alpha_visibility_window() {
        let t0 = Instant::now();
        let until = t0 + Duration::from_millis(OSD_TIMEOUT_MS);

        // Fully visible at the start of the window.
        assert_eq!(osd_alpha(Some(until), t0), 1.0);
        // Still visible well into the window. The old `until.elapsed()` code
        // saturated to 0 for a future instant and kept the OSD visible ~6 s
        // (3 s window plus 3 s of phantom "elapsed" time).
        assert!(osd_alpha(Some(until), t0 + Duration::from_millis(2_900)) > 0.0);
        // Fading during the last OSD_FADE_MS (2.7 s - 3.0 s).
        let at_fade_start = osd_alpha(Some(until), t0 + Duration::from_millis(2_700));
        assert!((at_fade_start - 1.0).abs() < 1e-3, "fade-start alpha {at_fade_start}");
        let mid_fade = osd_alpha(Some(until), t0 + Duration::from_millis(2_850));
        assert!(mid_fade > 0.0 && mid_fade < 1.0, "mid-fade alpha {mid_fade}");
        // Invisible from the deadline onward — including 3.1 s, where the old
        // saturated-elapsed() code still reported visible.
        assert_eq!(osd_alpha(Some(until), until), 0.0);
        assert_eq!(osd_alpha(Some(until), until + Duration::from_millis(100)), 0.0);
        // Never shown.
        assert_eq!(osd_alpha(None, t0), 0.0);
    }

    #[test]
    fn toggle_envelope_alpha_boundaries() {
        let ms = Duration::from_millis;
        // Fade-in: 30 ms ramp from 0.
        assert!(toggle_envelope_alpha(ms(0)) < 1e-6);
        let half_in = toggle_envelope_alpha(ms(15));
        assert!((half_in - 0.5).abs() < 1e-3, "15 ms alpha {half_in}");
        assert_eq!(toggle_envelope_alpha(ms(TOGGLE_FADE_IN_MS)), 1.0);
        // Hold region.
        assert_eq!(toggle_envelope_alpha(ms(1_000)), 1.0);
        // Fade-out: 70 ms ramp ending at TOGGLE_INDICATOR_DURATION_MS.
        let half_out = toggle_envelope_alpha(ms(TOGGLE_INDICATOR_DURATION_MS - 35));
        assert!((half_out - 0.5).abs() < 1e-3, "1465 ms alpha {half_out}");
        // Finished.
        assert_eq!(toggle_envelope_alpha(ms(TOGGLE_INDICATOR_DURATION_MS)), 0.0);
        assert_eq!(toggle_envelope_alpha(ms(TOGGLE_INDICATOR_DURATION_MS + 100)), 0.0);
    }

    #[test]
    fn needs_repaint_tracks_timed_elements() {
        let mut overlay = Overlay::default();
        assert!(!overlay.needs_repaint(), "fresh overlay should not force repaints");

        overlay.show_osd();
        assert!(overlay.needs_repaint(), "visible OSD needs repaint");

        let mut overlay = Overlay::default();
        overlay.show_toggle_indicator(true);
        assert!(overlay.needs_repaint(), "toggle indicator needs repaint");

        let mut overlay = Overlay::default();
        overlay.flash_feed_id(0);
        assert!(overlay.needs_repaint(), "feed flash needs repaint");
    }

    #[test]
    fn show_osd_bumps_generation_only_on_start() {
        // Regression: window.rs calls show_osd() on every mouse-move while the
        // cursor is in an edge zone; repeated calls while already visible must
        // only re-arm the timer, not bump the generation (which would bypass
        // the window's redraw throttle).
        let mut o = Overlay::default();
        let g0 = o.state_generation();
        o.show_osd(); // hidden -> visible: bump
        assert_eq!(o.state_generation(), g0 + 1);
        o.show_osd(); // already visible: re-arm only
        assert_eq!(o.state_generation(), g0 + 1);
        o.show_osd();
        assert_eq!(o.state_generation(), g0 + 1);
    }

    #[test]
    fn state_generation_increments_on_overlay_changes() {
        let mut overlay = Overlay::default();
        let gen0 = overlay.state_generation();

        overlay.set_instability(true);
        assert_eq!(overlay.state_generation(), gen0 + 1);
        overlay.set_instability(true); // identical — no bump
        assert_eq!(overlay.state_generation(), gen0 + 1);

        overlay.set_kvm_connection_status("Disconnected".to_string());
        assert_eq!(overlay.state_generation(), gen0 + 2);
        overlay.set_kvm_connection_status("Disconnected".to_string()); // identical
        assert_eq!(overlay.state_generation(), gen0 + 2);

        // Timed triggers also bump the generation so window.rs redraws
        // immediately even with no video frames.
        overlay.flash_feed_id(1);
        assert_eq!(overlay.state_generation(), gen0 + 3);
        overlay.show_pulse(FeedbackColor::Green);
        assert_eq!(overlay.state_generation(), gen0 + 4);
        overlay.show_toggle_indicator(true);
        assert_eq!(overlay.state_generation(), gen0 + 5);
        overlay.show_osd();
        assert_eq!(overlay.state_generation(), gen0 + 6);

        // OSD info bumps only when the info actually changes.
        overlay.update_osd_info("Cam", 1920, 1080, true);
        assert_eq!(overlay.state_generation(), gen0 + 7);
        overlay.update_osd_info("Cam", 1920, 1080, true); // identical
        assert_eq!(overlay.state_generation(), gen0 + 7);
        overlay.update_osd_info("Cam", 1280, 720, true);
        assert_eq!(overlay.state_generation(), gen0 + 8);
    }

    #[test]
    fn kvm_status_pill_visible_when_osd_hidden() {
        let mut overlay = Overlay::default();
        overlay.set_kvm_connection_status("Disconnected".to_string());
        let texts = rendered_texts(&overlay);
        assert!(joined(&texts).contains("Disconnected"), "shapes: {texts:?}");
    }

    #[test]
    fn kvm_status_pill_hidden_when_connected() {
        let mut overlay = Overlay::default();
        overlay.set_kvm_connection_status("Connected".to_string());
        let texts = rendered_texts(&overlay);
        assert!(!joined(&texts).contains("Connected"), "shapes: {texts:?}");
    }

    #[test]
    fn kvm_status_pill_hidden_when_see_only() {
        // "See-only" is not a problem: showing it would leave the pill on
        // screen permanently on see-only targets. Only "Disconnected" and
        // "Err..." strings qualify.
        let mut overlay = Overlay::default();
        overlay.set_kvm_connection_status("See-only".to_string());
        let texts = rendered_texts(&overlay);
        assert!(!joined(&texts).contains("See-only"), "shapes: {texts:?}");

        // Error strings still show.
        let mut overlay = Overlay::default();
        overlay.set_kvm_connection_status("Err(serial): timeout".to_string());
        let texts = rendered_texts(&overlay);
        assert!(joined(&texts).contains("Err(serial): timeout"), "shapes: {texts:?}");
    }

    #[test]
    fn with_alpha_preserves_opaque_colors_and_scales_premultiplied() {
        // Factor 1.0 leaves opaque colors untouched.
        let opaque = Color32::from_rgb(200, 100, 50);
        assert_eq!(with_alpha(opaque, 1.0), opaque);

        // Factor 0.5 halves the stored premultiplied alpha — and scales the
        // premultiplied rgb with it. The old code kept the premultiplied rgb
        // and only rebuilt alpha via from_rgba_unmultiplied, which
        // double-premultiplied (darkened) translucent non-black colors.
        let translucent = Color32::from_rgba_unmultiplied(200, 100, 50, 200);
        let faded = with_alpha(translucent, 0.5);
        assert_eq!(faded.a(), 100);
        assert!((faded.r() as f32 - translucent.r() as f32 * 0.5).abs() <= 1.0);
        assert!((faded.g() as f32 - translucent.g() as f32 * 0.5).abs() <= 1.0);
        assert!((faded.b() as f32 - translucent.b() as f32 * 0.5).abs() <= 1.0);
    }

    #[test]
    fn edge_indicator_color_is_valid_premultiplied() {
        // Regression: the edge indicator must be built from unmultiplied
        // components. Building it with from_rgba_premultiplied would store
        // rgb (255) > alpha (60), an invalid premultiplied color that
        // renders additively (too bright).
        let color = edge_indicator_color();
        let expected = Color32::from_rgba_unmultiplied(0, 255, 255, 60);
        assert_eq!(color.r(), expected.r());
        assert_eq!(color.g(), expected.g());
        assert_eq!(color.b(), expected.b());
        assert_eq!(color.a(), expected.a());

        // The premultiplied construction would keep g/b at 255 — assert the
        // colour is NOT that.
        let bad = Color32::from_rgba_premultiplied(0, 255, 255, 60);
        assert_ne!(color.g(), bad.g());

        // Premultiplied invariant: stored rgb must not exceed alpha.
        assert!(color.r() <= color.a());
        assert!(color.g() <= color.a());
        assert!(color.b() <= color.a());
    }

    #[test]
    fn error_state_needs_repaint_while_visible() {
        // Regression: the error overlay is drawn for 5 s after set_error_state
        // but was not part of needs_repaint(), so with no video arriving it
        // never got its clear frame.
        let mut overlay = Overlay::default();
        assert!(!overlay.needs_repaint(), "fresh overlay should not force repaints");

        overlay.set_error_state(ErrorState::Disconnected);
        assert!(overlay.error_visible());
        assert!(overlay.needs_repaint(), "live error overlay needs repaint");

        // Clearing the error state ends the repaint requirement.
        overlay.set_error_state(ErrorState::None);
        assert!(!overlay.error_visible());
        assert!(!overlay.needs_repaint(), "cleared error must not force repaints");
    }

    #[test]
    fn set_error_state_bumps_generation_only_on_change() {
        let mut overlay = Overlay::default();
        let gen0 = overlay.state_generation();
        overlay.set_error_state(ErrorState::Disconnected);
        assert_eq!(overlay.state_generation(), gen0 + 1);
        overlay.set_error_state(ErrorState::Disconnected); // identical — no bump
        assert_eq!(overlay.state_generation(), gen0 + 1);
    }

    #[test]
    fn telemetry_needs_repaint_while_fresh() {
        let mut overlay = Overlay::default();
        // record() no-ops within 16 ms of the last update, so age the strip
        // first to get a real entry recorded.
        overlay.telemetry.last_update = Instant::now() - Duration::from_millis(100);
        overlay.record_telemetry("FPS", 59.94);
        assert!(overlay.has_telemetry());
        assert!(overlay.needs_repaint(), "fresh telemetry needs repaint");
    }

    #[test]
    fn stale_telemetry_strips_render_no_text() {
        let mut overlay = Overlay::default();
        overlay.telemetry.last_update = Instant::now() - Duration::from_millis(100);
        overlay.record_telemetry("FPS", 59.94);
        // Age the strip past the 1 s freshness gate.
        overlay.telemetry.last_update = Instant::now() - Duration::from_secs(2);
        assert!(!overlay.has_telemetry());
        assert!(!overlay.needs_repaint(), "stale telemetry must not force repaints");
        let texts = rendered_texts(&overlay);
        assert!(!joined(&texts).contains("FPS"), "stale telemetry must not render: {texts:?}");
    }

    #[test]
    fn network_status_none_renders_nothing() {
        let overlay = Overlay::default();
        assert_eq!(overlay.network_status, None);
        let texts = rendered_texts(&overlay);
        assert!(!joined(&texts).contains("Streaming"), "shapes: {texts:?}");
    }

    #[test]
    fn network_status_streaming_renders_nothing() {
        // A healthy stream must not cover the remote desktop (live test,
        // 2026-12-17): the pill only shows for transient and error states.
        let mut overlay = Overlay::default();
        overlay.set_network_status(Some(NetworkFeedStatus::Streaming));
        let texts = rendered_texts(&overlay);
        assert!(!joined(&texts).contains("Streaming"), "Streaming pill drawn: {texts:?}");
    }

    #[test]
    fn network_status_renders_each_state() {
        let states: [(NetworkFeedStatus, &str); 4] = [
            (NetworkFeedStatus::Connecting, "Connecting…"),
            (
                NetworkFeedStatus::NotPaired { host: "10.0.0.9".to_string() },
                "Not paired — run project-x pair 10.0.0.9",
            ),
            (NetworkFeedStatus::HostUnreachable, "Host unreachable"),
            (
                NetworkFeedStatus::Reconnecting { attempt: 2, retry_in_secs: 2 },
                "Reconnecting in 2s (attempt 2)",
            ),
        ];
        for (status, expected) in states {
            let mut overlay = Overlay::default();
            overlay.set_network_status(Some(status));
            let texts = rendered_texts(&overlay);
            assert!(joined(&texts).contains(expected), "missing {expected:?}: {texts:?}");
        }
    }

    #[test]
    fn set_network_status_bumps_generation_only_on_change() {
        let mut overlay = Overlay::default();
        let gen0 = overlay.state_generation();
        overlay.set_network_status(Some(NetworkFeedStatus::Streaming));
        assert_eq!(overlay.state_generation(), gen0 + 1);
        overlay.set_network_status(Some(NetworkFeedStatus::Streaming)); // identical — no bump
        assert_eq!(overlay.state_generation(), gen0 + 1);
        overlay.set_network_status(None);
        assert_eq!(overlay.state_generation(), gen0 + 2);
        assert_eq!(overlay.network_status, None);
    }

    #[test]
    fn kvm_and_network_pills_stack_without_overlap() {
        let mut overlay = Overlay::default();
        overlay.set_kvm_connection_status("Disconnected".to_string());
        overlay.set_network_status(Some(NetworkFeedStatus::HostUnreachable));
        let texts = rendered_texts(&overlay);
        let kvm = texts
            .iter()
            .find(|(t, _, _)| t == "Disconnected")
            .expect("KVM pill text");
        let net = texts
            .iter()
            .find(|(t, _, _)| t == "Host unreachable")
            .expect("network pill text");
        // egui y grows downward: the network pill sits at the very bottom,
        // the KVM pill is pushed above it — so net y > kvm y.
        assert!(
            net.1.y > kvm.1.y,
            "network pill ({:?}) must sit below the KVM pill ({:?})",
            net.1,
            kvm.1
        );
    }
}
