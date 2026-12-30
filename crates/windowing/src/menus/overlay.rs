/// egui-based visual overlay for feed flash, error state, and telemetry.
///
/// Overlay visuals are painted through layer painters in `Order::Middle`, so
/// they sit under the egui Areas (settings panel, welcome page, feed and app
/// lists) that live in `Order::Foreground` — egui paints non-Area layers after
/// every Area of the same Order, so painting the overlay in `Foreground` would
/// put its full-screen not-live dim on top of an open panel. The transient
/// notice is the exception: it gets its own layer in `Order::Tooltip` so it
/// stays readable over an open panel. The caller is responsible for
/// tessellating the resulting `FullOutput` shapes and presenting them on the
/// video surface.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use egui::{Color32, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2};
use log::debug;
use pouncelot_config::KvmGesture;

use crate::cats::Cat;
use crate::frame_rate::FrameRateCounter;
use crate::network_status::{NetworkFeedStatus, StatusTone, VmAction};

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

/// How long a transient centred notice (ticket 11) stays visible.
const NOTICE_TIMEOUT_MS: u64 = 3000;

/// How long the "Hold Esc to quit" notice stays visible.
const QUIT_HINT_MS: u64 = 2000;

/// How long a hold runs before its countdown appears, so that taps and
/// shortcuts like Ctrl+C do not flash it.
const COUNTDOWN_DELAY: Duration = Duration::from_millis(200);

/// How long the notice after switching source stays visible (it fades like the OSD).
const SOURCE_NOTICE_MS: u64 = 2000;

/// Fade-out duration at the end of the OSD visibility window.
const OSD_FADE_MS: u64 = 300;

/// Total duration for the toggle indicator (fade-in + hold + fade-out).
pub const TOGGLE_INDICATOR_DURATION_MS: u64 = 3000;

/// Toggle indicator alpha envelope: fade-in, hold, fade-out (sums to
/// `TOGGLE_INDICATOR_DURATION_MS`).
const TOGGLE_FADE_IN_MS: u64 = 30;
const TOGGLE_HOLD_MS: u64 = 2900;
const TOGGLE_FADE_OUT_MS: u64 = 70;

/// Shared overlay styling: margins, corner radius, panel fill and text colors.
pub(crate) const OVERLAY_MARGIN: f32 = 12.0;
const OVERLAY_CORNER_RADIUS: f32 = 8.0;
pub(crate) const OVERLAY_PANEL_FILL: Color32 = Color32::from_black_alpha(170);
/// Fill of the F2/F3 drop-down lists: nearly opaque, so busy content behind
/// them (text, windows on the remote desktop) does not bleed through the rows.
pub(crate) const LIST_PANEL_FILL: Color32 = Color32::from_black_alpha(235);
/// Fill of the top status bar: darker than the small panels for the same reason.
const TOP_BAR_FILL: Color32 = Color32::from_black_alpha(215);
pub(crate) const OVERLAY_TEXT: Color32 = Color32::from_gray(235);
pub(crate) const OVERLAY_TEXT_DIM: Color32 = Color32::from_gray(170);

/// Height of the top status bar at scale 1.0 (a 1080-point-tall window).
const BAR_HEIGHT: f32 = 64.0;
/// Bar and list text sizes at scale 1.0.
const BAR_TEXT_SIZE: f32 = 24.0;
const BAR_SECONDARY_SIZE: f32 = 20.0;
/// Room the bar's buttons leave for the feed name in a narrow window, at
/// scale 1.0 (less when the name itself is shorter).
const NAME_MIN_WIDTH: f32 = 180.0;
/// Text size of the KVM toggle and status pills at scale 1.0.
const PILL_TEXT_SIZE: f32 = 20.0;

/// Overlay scale for a viewport: 1.0 at 1080 points tall, following the
/// window height within limits that keep text readable.
pub(crate) fn ui_scale(viewport: Rect) -> f32 {
    (viewport.height() / 1080.0).clamp(0.75, 2.0)
}

/// Height of the top status bar in points for this viewport.
pub(crate) fn bar_height(viewport: Rect) -> f32 {
    BAR_HEIGHT * ui_scale(viewport)
}

/// Status dot / KVM status colors.
pub(crate) const COLOR_OK: Color32 = Color32::from_rgb(80, 220, 100);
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

/// The running fade of the not-live dim: when it started and which way it
/// runs. Recorded by [`Overlay::set_network_status`] on a visible ↔ hidden
/// transition; `None` means settled (dim off, or a not-live → not-live
/// change that leaves the previous fade running).
#[derive(Debug, Clone, Copy, PartialEq)]
struct DimFade {
    start: Instant,
    /// true = fading in toward the full dim; false = fading out toward none.
    fading_in: bool,
}

/// Not-live dim alpha (0.0..=1.0, scaled by `NOT_LIVE_DIM` when painted) at
/// time `now`, from the running fade: `fading_in` eases 0 → 1 over
/// `DIM_FADE_IN_MS` and holds at 1; `fading_out` eases 1 → 0 over
/// `DIM_FADE_OUT_MS` and holds at 0. `None` means no dim. Pure function of
/// `(fade, now)` so the fade boundaries can be tested without sleeping.
fn not_live_dim_alpha(fade: Option<DimFade>, now: Instant) -> f32 {
    match fade {
        None => 0.0,
        Some(fade) => {
            let elapsed = now.saturating_duration_since(fade.start).as_secs_f32();
            if fade.fading_in {
                (elapsed / (DIM_FADE_IN_MS as f32 / 1000.0)).clamp(0.0, 1.0)
            } else {
                (1.0 - elapsed / (DIM_FADE_OUT_MS as f32 / 1000.0)).clamp(0.0, 1.0)
            }
        }
    }
}

/// Network pill entrance progress (0.0..=1.0) at time `now`: eases 0 → 1
/// over `PILL_ENTRANCE_MS` from `since` (when the pill first became
/// visible), and holds at 1.0. `None` (pill hidden) gives 0.0. Drives both
/// the pill fade and its upward slide. Pure function of `(since, now)`.
fn pill_entrance_alpha(since: Option<Instant>, now: Instant) -> f32 {
    match since {
        None => 0.0,
        Some(since) => (
            now.saturating_duration_since(since).as_secs_f32() / (PILL_ENTRANCE_MS as f32 / 1000.0)
        )
            .clamp(0.0, 1.0),
    }
}

/// Lays out `text` without wrapping so callers can measure and paint it.
fn layout_text(ctx: &egui::Context, text: &str, font_id: FontId, color: Color32) -> std::sync::Arc<egui::Galley> {
    ctx.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font_id, color))
}

/// Lays out `text` on one line, truncated with an ellipsis at `max_width`.
pub(crate) fn layout_truncated(
    ctx: &egui::Context,
    text: &str,
    font_id: FontId,
    color: Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font_id, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width);
    ctx.fonts_mut(|f| f.layout_job(job))
}

/// Paints a small downward caret ("opens a list") centred on `center`. Drawn
/// as a triangle so it does not depend on the font having a "▾" glyph.
fn paint_caret(p: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let half = size / 2.0;
    p.add(egui::Shape::convex_polygon(
        vec![
            center + Vec2::new(-half, -half * 0.55),
            center + Vec2::new(half, -half * 0.55),
            center + Vec2::new(0.0, half * 0.65),
        ],
        color,
        Stroke::NONE,
    ));
}

// The three pill colours, one place each (story 11.1 task 6):
// STATUS_BLUE is the "still working toward a picture" colour
// (Connecting, and the story 10 row S13 / Incus wait states that share
// the Connecting blue instead of the failure red); STATUS_ORANGE is the
// "user must act" colour (plan E1/E2: the host wants a password this
// source has none of — nothing was refused, the credential is missing —
// so it shares the NotPaired orange); STATUS_RED is the hard-failure
// colour (story 10: the SPICE park states S5/S6, S10, S11 join them).
/// Fill of the "Start VM" or "Resume VM" button.
const VM_BUTTON_FILL: Color32 = Color32::from_rgb(38, 92, 170);
const STATUS_BLUE: Color32 = Color32::from_rgb(120, 180, 255);
const STATUS_ORANGE: Color32 = Color32::from_rgb(255, 140, 60);
const STATUS_RED: Color32 = Color32::from_rgb(255, 90, 90);

/// Pill color for each network feed status (story 5.1).
fn network_status_color(status: &NetworkFeedStatus) -> Color32 {
    match status {
        NetworkFeedStatus::Streaming => Color32::from_rgb(80, 220, 120),
        NetworkFeedStatus::Connecting
        | NetworkFeedStatus::NoPicture
        | NetworkFeedStatus::VmStopped
        | NetworkFeedStatus::VmActionable { problem: None, .. }
        | NetworkFeedStatus::VmActing(_)
        | NetworkFeedStatus::VmPaused
        | NetworkFeedStatus::ConsoleInUse => STATUS_BLUE,
        NetworkFeedStatus::VmActionable { problem: Some(_), .. } => STATUS_RED,
        NetworkFeedStatus::Reconnecting { .. } => Color32::from_rgb(255, 190, 80),
        NetworkFeedStatus::NotPaired { .. } | NetworkFeedStatus::PasswordNeeded => {
            STATUS_ORANGE
        }
        NetworkFeedStatus::HostUnreachable
        | NetworkFeedStatus::StreamFailed { .. }
        | NetworkFeedStatus::LoginRefused
        | NetworkFeedStatus::PasswordLoginUnavailable { .. }
        | NetworkFeedStatus::CertificateNotTrusted
        | NetworkFeedStatus::EncryptionRequired
        | NetworkFeedStatus::ScreenBusy
        | NetworkFeedStatus::ConsoleKeepsClosing
        | NetworkFeedStatus::VmNotFound
        | NetworkFeedStatus::IncusRefused => STATUS_RED,
        // Story 11.1 task 6: a driver's own words — the tone picks the
        // colour, the same three as the states they mirror.
        NetworkFeedStatus::Message { tone, .. } => match tone {
            StatusTone::Waiting => STATUS_BLUE,
            StatusTone::NeedsUser => STATUS_ORANGE,
            StatusTone::Failed => STATUS_RED,
        },
    }
}

/// Which cat a pill or panel shows for a status: Link while the feed is on
/// its way to a picture, Emma when something went wrong. `None` for the
/// states that ask the user for something, for a healthy stream, and for any
/// driver message that carries a `request` (the centred panel speaks for
/// itself).
fn network_status_cat(status: &NetworkFeedStatus) -> Option<Cat> {
    match status {
        NetworkFeedStatus::Connecting
        | NetworkFeedStatus::Reconnecting { .. }
        | NetworkFeedStatus::VmStopped
        | NetworkFeedStatus::VmActionable { problem: None, .. }
        | NetworkFeedStatus::VmActing(_)
        | NetworkFeedStatus::VmPaused
        | NetworkFeedStatus::ConsoleInUse
        | NetworkFeedStatus::NoPicture => Some(Cat::Link),
        NetworkFeedStatus::VmActionable { problem: Some(_), .. } => Some(Cat::Emma),
        NetworkFeedStatus::HostUnreachable
        | NetworkFeedStatus::StreamFailed { .. }
        | NetworkFeedStatus::ScreenBusy
        | NetworkFeedStatus::ConsoleKeepsClosing
        | NetworkFeedStatus::VmNotFound
        | NetworkFeedStatus::IncusRefused => Some(Cat::Emma),
        NetworkFeedStatus::Message { tone, request, .. } => {
            if request.is_some() {
                None
            } else {
                match tone {
                    StatusTone::Waiting => Some(Cat::Link),
                    StatusTone::Failed => Some(Cat::Emma),
                    StatusTone::NeedsUser => None,
                }
            }
        }
        NetworkFeedStatus::NotPaired { .. }
        | NetworkFeedStatus::PasswordNeeded
        | NetworkFeedStatus::LoginRefused
        | NetworkFeedStatus::PasswordLoginUnavailable { .. }
        | NetworkFeedStatus::CertificateNotTrusted
        | NetworkFeedStatus::EncryptionRequired
        | NetworkFeedStatus::Streaming => None,
    }
}

/// Scales a color's alpha by `factor` (clamped to 0..=1). Color32 stores
/// premultiplied channels, so scale all of them; rebuilding via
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

/// Screen rectangles (in points) of the top bar and its buttons, as
/// drawn by the last [`Overlay::render`]. All `None` while the bar is hidden.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BarHits {
    /// The whole bar.
    pub bar: Option<Rect>,
    /// Feed name + "F2" hint: opens the feeds list.
    pub feeds: Option<Rect>,
    /// "Apps" + "F3" hint: opens the apps list. GameStream feeds only.
    pub apps: Option<Rect>,
    /// "Settings" + key hint: opens the settings panel.
    pub settings: Option<Rect>,
    /// "Control" + gesture hint: starts control. Only while the active
    /// source can be controlled.
    pub control: Option<Rect>,
    /// "Full screen" + key hint: switches full screen on and off.
    pub fullscreen: Option<Rect>,
    /// "Quit" at the far right: closes the app.
    pub quit: Option<Rect>,
    /// "Start VM" or "Resume VM" beside the VM's status: not on the bar, and drawn
    /// whether the bar is or not.
    pub vm_button: Option<Rect>,
}

impl BarHits {
    /// Whether `pos` is on the bar but on none of its buttons nor the feed
    /// name.
    pub fn is_empty_part(&self, pos: Pos2) -> bool {
        let on = |r: Option<Rect>| r.is_some_and(|r| r.contains(pos));
        let buttons = [self.feeds, self.apps, self.settings, self.control, self.fullscreen, self.quit];
        on(self.bar) && !buttons.into_iter().any(on)
    }
}

/// How to start or stop control, in words. With the hold time it is the full
/// instruction ("hold Right Ctrl for 1 s"); without it the short form for a
/// button hint ("hold Right Ctrl"). The hold time does not matter for the
/// triple press.
pub fn gesture_words(gesture: KvmGesture, hold_seconds: Option<f64>) -> String {
    let what = match (gesture, hold_seconds) {
        (KvmGesture::TripleRightCtrl, Some(_)) => return "press Right Ctrl 3 times".to_string(),
        (KvmGesture::TripleRightCtrl, None) => return "3\u{d7} Right Ctrl".to_string(),
        (KvmGesture::HoldRightCtrl, _) => "hold Right Ctrl",
        (KvmGesture::HoldMouseButtons, Some(_)) => "hold both mouse buttons",
        (KvmGesture::HoldMouseButtons, None) => "hold both buttons",
    };
    match hold_seconds {
        // Two decimals at most; `Display` drops a pointless ".0".
        Some(seconds) => format!("{what} for {} s", (seconds * 100.0).round() / 100.0),
        None => what.to_string(),
    }
}

/// Measures the rate of frames received by the window, over windows of one
/// second. Takes `now` explicitly so it can be tested without sleeping.
#[derive(Debug, Default)]
struct FpsMeter {
    window_start: Option<Instant>,
    frames: u32,
    last_frame: Option<Instant>,
    fps: Option<u32>,
}

impl FpsMeter {
    fn record(&mut self, frames: usize, now: Instant) {
        if frames == 0 {
            return;
        }
        self.last_frame = Some(now);
        let Some(start) = self.window_start else {
            // The first batch only opens the window: its frames arrived
            // before there was anything to time them against.
            self.window_start = Some(now);
            return;
        };
        self.frames = self.frames.saturating_add(frames as u32);
        let elapsed = now.saturating_duration_since(start);
        if elapsed >= Duration::from_secs(1) {
            self.fps = Some((self.frames as f64 / elapsed.as_secs_f64()).round() as u32);
            self.frames = 0;
            self.window_start = Some(now);
        }
    }

    /// The measured rate, or `None` before the first full second and after
    /// two seconds without a frame.
    fn fps(&self, now: Instant) -> Option<u32> {
        let last = self.last_frame?;
        if now.saturating_duration_since(last) > Duration::from_secs(2) {
            return None;
        }
        self.fps
    }
}

/// Capture information displayed in the top status bar.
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

/// What holding a key or the mouse buttons will do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldAction {
    Quit,
    StartControl,
    StopControl,
}

/// A hold in progress, for the countdown in the middle of the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoldProgress {
    pub action: HoldAction,
    pub started: Instant,
    /// How long it takes in all.
    pub hold: Duration,
}

impl HoldProgress {
    /// The countdown's text and how full its bar is (0..=1) at `now`; `None`
    /// while the hold is too young to show.
    fn countdown(&self, now: Instant) -> Option<(String, f32)> {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed < COUNTDOWN_DELAY {
            return None;
        }
        if self.action == HoldAction::Quit && elapsed >= self.hold {
            // Quitting waits for the key to come up.
            return Some(("Let go to quit".to_string(), 1.0));
        }
        let what = match self.action {
            HoldAction::Quit => "Quitting",
            HoldAction::StartControl => "Control",
            HoldAction::StopControl => "Stopping control",
        };
        // Rounded up: it says 0.0 only when the time is up.
        let left = self.hold.saturating_sub(elapsed).as_millis().div_ceil(100);
        let full = (elapsed.as_secs_f32() / self.hold.as_secs_f32()).min(1.0);
        Some((format!("{what} in {}.{} s", left / 10, left % 10), full))
    }

    /// The bar's colour, in the family of the notice that follows.
    fn color(&self) -> Color32 {
        match self.action {
            HoldAction::Quit => COLOR_ERROR,
            HoldAction::StartControl => COLOR_OK,
            HoldAction::StopControl => Color32::from_rgb(230, 160, 40),
        }
    }
}

/// The bottom-right notice saying what the new source allows.
#[derive(Debug, Clone, Copy, PartialEq)]
enum SourceNotice {
    /// Wanted, but something more important is on screen (connecting, an
    /// error): its time starts once that is gone.
    Waiting,
    Until(Instant),
}

/// Overlay state for visual feedback.
///
/// Manages feed flash, error overlay, pulse, telemetry, instability indicator,
/// and a persistent OSD (the top status bar) that fades out after inactivity.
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
    /// Frame-rate counter for the telemetry strip; None = switched off.
    frame_rate: Option<FrameRateCounter>,
    /// The rate currently shown in the strip text.
    shown_frame_rate: Option<u32>,
    /// Instability indicator — yellow border when frame drops exceed threshold.
    instability: bool,
    /// When the persistent OSD (feed bar + status dot) should stop being drawn.
    /// None = always hidden; Some(t) = draw until time t passes.
    osd_visible_until: Option<Instant>,
    /// Current capture info shown in the OSD info bar.
    osd_info: OsdInfo,
    /// Frame rate shown in the top bar.
    fps: FpsMeter,
    /// Codec shown in the top bar in place of the pixel format, when the
    /// active feed's config pins one.
    codec: Option<String>,
    /// Whether the active feed has an app list (draws the "Apps" button).
    apps_available: bool,
    /// Title of the app the active GameStream feed is streaming.
    app_title: Option<String>,
    /// Key names shown as hints next to the feed name and "Apps".
    feeds_key_hint: String,
    apps_key_hint: String,
    settings_key_hint: String,
    /// Empty when full screen has no key.
    fullscreen_key_hint: String,
    /// Whether the active source can be controlled (draws "Control").
    can_control: bool,
    /// The control gesture and hold time the texts below were made from.
    gesture: (KvmGesture, f64),
    /// Short gesture hint next to "Control".
    control_hint: String,
    /// The "Control on" notice, with the way out.
    active_text: String,
    /// The notice that control was lost, naming the source.
    lost_text: String,
    /// The source notice's text for a source that can be controlled.
    start_text: String,
    source_notice: Option<SourceNotice>,
    /// True while no sources are configured: a centred, persistent hint is drawn.
    no_sources: bool,
    /// True while a modal screen — the settings panel or the welcome page —
    /// is open (R3). The overlay paints under them (its layers vs the
    /// panel's Foreground area), and a centred request would shine through
    /// the translucent panel: the password request stays hidden while this
    /// is set. Pushed by the window from `sync_top_bar`.
    modal_open: bool,
    /// Centred capture-problem line (ticket 10): why the active source could
    /// not start ("… is in use in another Pouncelot window", "Can't open
    /// …: …"). Set by the capture thread via `WindowCommand::SetCaptureProblem`;
    /// `None` clears it. The capture thread owns the 3 s transient expiry.
    capture_problem: Option<String>,
    /// True while the picture on screen is no longer live (a lost capture
    /// card, or no source): the picture is dimmed until the next picture
    /// arrives. Set by the capture thread via `WindowCommand::PictureStopped`
    /// and cleared by [`WindowManager::handle_frame`] when the next picture
    /// lands. No fade and no timer — the dim is a hard step.
    picture_stopped: bool,
    /// See [`Overlay::set_picture_shown`].
    picture_shown: bool,
    /// Transient centred notice (ticket 11): text, when it was shown and for
    /// how many milliseconds, e.g. "Opening <name>
    /// in a new window" after picking a feeds-list row's new-window button.
    notice: Option<(String, Instant, u64)>,
    /// The hold in progress, if any.
    hold_progress: Option<HoldProgress>,
    /// A list is open: the bar stays fully visible regardless of the timer.
    bar_pinned: bool,
    /// KVM toggle flash — brief labelled pill at top-centre when control
    /// starts (green), stops (amber) or is lost (red).
    kvm_toggle_flash: Option<(FeedbackColor, Instant)>,
    /// KVM connection status displayed in the bottom-left of the screen.

    pub kvm_connection_status: Option<String>,
    /// Network (gamestream) feed status line shown in the bottom-left
    /// (story 5.1). `None` for V4L2 and mock feeds — nothing new is drawn.
    pub network_status: Option<NetworkFeedStatus>,
    /// Running fade of the not-live dim over the picture. Set by
    /// [`Overlay::set_network_status`] on a visible ↔ hidden transition;
    /// see [`not_live_dim_alpha`].
    dim_fade: Option<DimFade>,
    /// When the network status pill (and its spinner) first became visible.
    /// Drives the pill entrance fade/slide ([`pill_entrance_alpha`]) and the
    /// spinner rotation phase; `None` while the pill is hidden. Not reset by
    /// not-live → not-live changes, so the spinner keeps rotating smoothly
    /// across a fresh reconnect countdown.
    network_pill_since: Option<Instant>,
    /// Since when the status offers this action on this VM; `None` while it
    /// offers none. The button takes no click or key before
    /// [`VM_BUTTON_ARM_DELAY`] has passed.
    vm_offer: Option<(String, VmAction, Instant)>,
    /// True while the source is controlled: no button for the VM then.
    control_active: bool,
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
            frame_rate: None,
            shown_frame_rate: None,
            instability: false,
            osd_visible_until: None, // OSD hidden by default
            osd_info: OsdInfo::default(),
            fps: FpsMeter::default(),
            codec: None,
            apps_available: false,
            app_title: None,
            feeds_key_hint: "F2".to_string(),
            apps_key_hint: "F3".to_string(),
            settings_key_hint: "F12".to_string(),
            fullscreen_key_hint: "F".to_string(),
            can_control: false,
            gesture: (KvmGesture::default(), 1.0),
            control_hint: gesture_words(KvmGesture::default(), None),
            active_text: active_text(KvmGesture::default(), 1.0),
            lost_text: String::new(),
            start_text: start_text(KvmGesture::default(), 1.0),
            source_notice: None,
            no_sources: false,
            modal_open: false,
            capture_problem: None,
            picture_stopped: false,
            picture_shown: false,
            notice: None,
            hold_progress: None,
            bar_pinned: false,
            kvm_toggle_flash: None,
            kvm_connection_status: None,
            network_status: None,
            dim_fade: None,
            network_pill_since: None,
            vm_offer: None,
            control_active: false,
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
            let offered = status.as_ref().and_then(NetworkFeedStatus::offered_action);
            // The same VM still offered the same action keeps its time.
            if self.vm_offer.as_ref().map(|(vm, action, _)| (vm.as_str(), *action)) != offered {
                self.vm_offer = offered.map(|(vm, action)| (vm.to_owned(), action, Instant::now()));
            }
            let was_visible = self.visible_network_status().is_some();
            self.network_status = status;
            let now = Instant::now();
            match (was_visible, self.visible_network_status().is_some()) {
                // The pill appears: fade the dim in and animate the pill in.
                (false, true) => {
                    self.dim_fade = Some(DimFade { start: now, fading_in: true });
                    self.network_pill_since = Some(now);
                }
                // The pill disappears: fade the dim out (revealing the new
                // picture) and reset the entrance for a later appearance.
                // The pill itself just stops being drawn.
                (true, false) => {
                    self.dim_fade = Some(DimFade { start: now, fading_in: false });
                    self.network_pill_since = None;
                }
                // Not-live → not-live (e.g. Connecting → Reconnecting): the
                // dim stays where it is and the pill does not re-enter, so
                // the spinner keeps its phase across the countdown tick.
                _ => {}
            }
            self.state_generation += 1;
        }
    }

    /// Whether the window shows a picture, live or frozen. While it shows
    /// none, a status with a cat is a box in the middle; with a picture it
    /// stays a small pill in the corner, so that nothing is covered.
    pub fn set_picture_shown(&mut self, shown: bool) {
        if self.picture_shown != shown {
            self.picture_shown = shown;
            self.state_generation += 1;
        }
    }

    /// Test/verification helper: backdate the network-status animation
    /// timestamps (dim fade and pill entrance) by `d`, so a render right
    /// after [`Overlay::set_network_status`] sees the animations as already
    /// complete. Not part of the stable API — GPU render tests use it to
    /// check the settled picture without sleeping.
    #[doc(hidden)]
    pub fn backdate_network_animations(&mut self, d: Duration) {
        if let Some(fade) = &mut self.dim_fade {
            fade.start = fade.start.checked_sub(d).unwrap_or_else(Instant::now);
        }
        if let Some(since) = &mut self.network_pill_since {
            *since = since.checked_sub(d).unwrap_or_else(Instant::now);
        }
        if let Some((_, _, since)) = &mut self.vm_offer {
            *since = since.checked_sub(d).unwrap_or_else(Instant::now);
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

    /// Set the feed shown in the top bar. A different feed drops the previous
    /// feed's resolution and frame rate until its own frames arrive. Cheap to
    /// call every frame: allocates only when something changed.
    pub fn set_feed(&mut self, name: &str, codec: Option<&str>) {
        if self.osd_info.device_name != name {
            self.osd_info = OsdInfo {
                device_name: name.to_string(),
                ..OsdInfo::default()
            };
            self.fps = FpsMeter::default();
            self.state_generation += 1;
        }
        if self.codec.as_deref() != codec {
            self.codec = codec.map(str::to_string);
            self.state_generation += 1;
        }
    }

    /// Set the active feed's app-list state for the top bar. Cheap to call
    /// every frame: allocates only when something changed.
    pub fn set_app_info(&mut self, available: bool, title: Option<&str>) {
        if self.apps_available != available || self.app_title.as_deref() != title {
            self.apps_available = available;
            self.app_title = title.map(str::to_string);
            self.state_generation += 1;
        }
    }

    /// Set the hotkey names shown in the top bar.
    pub fn set_key_hints(&mut self, feeds: &str, apps: &str) {
        if self.feeds_key_hint != feeds || self.apps_key_hint != apps {
            self.feeds_key_hint = feeds.to_string();
            self.apps_key_hint = apps.to_string();
            self.state_generation += 1;
        }
    }

    /// Set the settings-panel hotkey name shown at the right of the top bar.
    pub fn set_settings_key_hint(&mut self, key: &str) {
        if self.settings_key_hint != key {
            self.settings_key_hint = key.to_string();
            self.state_generation += 1;
        }
    }

    /// Set the full screen hotkey name shown in the top bar; empty for none.
    pub fn set_fullscreen_key_hint(&mut self, key: &str) {
        if self.fullscreen_key_hint != key {
            self.fullscreen_key_hint = key.to_string();
            self.state_generation += 1;
        }
    }

    /// Set whether the active source can be controlled, and with which gesture
    /// and hold time. Cheap to call every frame: allocates only on a change.
    pub fn set_control(&mut self, can_control: bool, gesture: KvmGesture, hold_seconds: f64) {
        if self.can_control != can_control {
            self.can_control = can_control;
            self.state_generation += 1;
        }
        if self.gesture != (gesture, hold_seconds) {
            self.gesture = (gesture, hold_seconds);
            self.control_hint = gesture_words(gesture, None);
            self.active_text = active_text(gesture, hold_seconds);
            self.start_text = start_text(gesture, hold_seconds);
            self.state_generation += 1;
        }
    }

    /// Set whether the source is controlled right now.
    pub fn set_control_active(&mut self, active: bool) {
        if self.control_active != active {
            self.control_active = active;
            if !active {
                self.rearm_vm_button();
            }
            self.state_generation += 1;
        }
    }

    /// A button that comes back into view has only just appeared.
    fn rearm_vm_button(&mut self) {
        if let Some((_, _, since)) = &mut self.vm_offer {
            *since = Instant::now();
        }
    }

    /// Whether the "Start VM" or "Resume VM" button belongs on screen.
    fn vm_button_shown(&self) -> bool {
        // The bar is pinned exactly while a list is open.
        self.vm_offer.is_some() && !self.control_active && !self.modal_open && !self.bar_pinned
    }

    /// The VM and action of a click or key on the button: the one the
    /// status is about, once the button has been there long enough to be
    /// meant.
    pub fn vm_button_armed(&self, now: Instant) -> Option<(&str, VmAction)> {
        let (vm, action, since) = self.vm_offer.as_ref()?;
        (now.saturating_duration_since(*since) >= VM_BUTTON_ARM_DELAY && self.vm_button_shown())
            .then_some((vm.as_str(), *action))
    }

    /// The action of the button, when one belongs on screen.
    fn shown_vm_action(&self) -> Option<VmAction> {
        let (_, action, _) = self.vm_offer.as_ref()?;
        self.vm_button_shown().then_some(*action)
    }

    /// Ask for the notice that says what the source allows, after a switch or
    /// when the first picture appears.
    pub fn show_source_notice(&mut self) {
        self.source_notice = Some(SourceNotice::Waiting);
        self.state_generation += 1;
    }

    /// Drop the source notice, shown or still waiting.
    pub fn cancel_source_notice(&mut self) {
        if self.source_notice.take().is_some() {
            self.state_generation += 1;
        }
    }

    /// Move the source notice along; the window calls it before each render.
    /// Its time runs only while nothing more important is shown, and it does
    /// not survive control starting.
    pub fn update_source_notice(&mut self, control_active: bool, now: Instant) {
        if control_active {
            self.cancel_source_notice();
            return;
        }
        let blocked = self.source_notice_blocked();
        self.source_notice = match self.source_notice {
            Some(_) if blocked => Some(SourceNotice::Waiting),
            Some(SourceNotice::Waiting) => {
                Some(SourceNotice::Until(now + Duration::from_millis(SOURCE_NOTICE_MS)))
            }
            Some(SourceNotice::Until(until)) if now >= until => None,
            other => other,
        };
    }

    /// Whether an error, a password request, a problem pill or a modal screen
    /// has priority over the source notice.
    fn source_notice_blocked(&self) -> bool {
        self.no_sources
            || self.modal_open
            || self.capture_problem.is_some()
            || self.error_visible()
            || self.visible_network_status().is_some()
            || self.kvm_problem().is_some()
    }

    /// Source notice alpha at `now`; 0.0 when it is not to be drawn.
    fn source_notice_alpha(&self, now: Instant) -> f32 {
        match self.source_notice {
            Some(SourceNotice::Until(until)) if !self.source_notice_blocked() => osd_alpha(Some(until), now),
            _ => 0.0,
        }
    }

    /// Show or clear the centred "No sources" hint (runtime device list empty).
    pub fn set_no_sources(&mut self, no_sources: bool) {
        if self.no_sources != no_sources {
            self.no_sources = no_sources;
            self.state_generation += 1;
        }
    }

    /// Whether the "No sources" hint is showing.
    pub fn no_sources(&self) -> bool {
        self.no_sources
    }

    /// R3: whether a modal screen (settings panel or welcome page) is open —
    /// the centred password request must not shine through it.
    pub fn set_modal_open(&mut self, modal_open: bool) {
        if self.modal_open != modal_open {
            self.modal_open = modal_open;
            if !modal_open {
                self.rearm_vm_button();
            }
            self.state_generation += 1;
        }
    }

    /// Whether a modal screen (settings panel or welcome page) is open.
    pub fn modal_open(&self) -> bool {
        self.modal_open
    }

    /// The hint text for the centred "No sources" message.
    pub fn no_sources_text(&self) -> String {
        format!("No sources \u{2014} press {} to add one", self.settings_key_hint)
    }

    /// Show or clear the centred capture-problem line (ticket 10). `Some(text)`
    /// explains why the active source could not start; `None` clears it.
    /// Persistent until replaced or cleared — the capture thread owns the
    /// 3 s transient expiry for switch failures.
    pub fn set_capture_problem(&mut self, problem: Option<String>) {
        if self.capture_problem != problem {
            self.capture_problem = problem;
            self.state_generation += 1;
        }
    }

    /// The capture-problem line currently showing, if any.
    pub fn capture_problem(&self) -> Option<&str> {
        self.capture_problem.as_deref()
    }

    /// Mark the picture on screen as no longer live (a lost capture card, or
    /// no source): it is dimmed until the next picture. Pushed by the capture
    /// thread. No fade and no timer — the dim is a hard step, so this never
    /// drives repaints on its own; the caller repaints once when it sets it.
    pub fn set_picture_stopped(&mut self, stopped: bool) {
        if self.picture_stopped != stopped {
            self.picture_stopped = stopped;
            self.state_generation += 1;
        }
    }

    /// What [`Overlay::set_picture_shown`] was last told.
    #[cfg(test)]
    pub(crate) fn picture_is_shown(&self) -> bool {
        self.picture_shown
    }

    /// Whether the picture on screen is dimmed as no longer live.
    #[cfg(test)]
    pub(crate) fn picture_is_stopped(&self) -> bool {
        self.picture_stopped
    }

    /// Show a short centred notice (ticket 11) that disappears after
    /// [`NOTICE_TIMEOUT_MS`]. A newer notice replaces the current one.
    pub fn show_notice(&mut self, text: &str) {
        self.notice = Some((text.to_string(), Instant::now(), NOTICE_TIMEOUT_MS));
        self.state_generation += 1;
    }

    /// Say how to quit, after a tap of the quit key named `key`.
    pub fn show_quit_hint(&mut self, key: &str) {
        self.notice = Some((format!("Hold {key} to quit"), Instant::now(), QUIT_HINT_MS));
        self.state_generation += 1;
    }

    /// Set the hold the countdown shows; `None` takes it away. Cheap to call
    /// on every tick.
    pub fn set_hold_progress(&mut self, progress: Option<HoldProgress>) {
        if self.hold_progress != progress {
            self.hold_progress = progress;
            self.state_generation += 1;
        }
    }

    /// Whether the transient notice is still on screen at `now`. Pure in
    /// `now` so the expiry boundary can be tested without sleeping.
    fn notice_visible_at(&self, now: Instant) -> bool {
        self.notice
            .as_ref()
            .map(|(_, shown, ms)| now.saturating_duration_since(*shown) < Duration::from_millis(*ms))
            .unwrap_or(false)
    }

    /// The transient notice currently showing, if any (ticket 11).
    pub fn notice(&self) -> Option<&str> {
        if self.notice_visible_at(Instant::now()) {
            self.notice.as_ref().map(|(text, ..)| text.as_str())
        } else {
            None
        }
    }

    /// Keep the top bar up while a list is open. Unpinning (pick or Esc)
    /// starts the usual visibility window, so the bar fades out from there.
    pub fn set_bar_pinned(&mut self, pinned: bool) {
        if self.bar_pinned != pinned {
            self.bar_pinned = pinned;
            self.state_generation += 1;
            if !pinned {
                self.rearm_vm_button();
                self.show_osd();
            }
        }
    }

    /// Count frames received for the frame rate shown in the top bar.
    pub fn record_frames(&mut self, frames: usize) {
        self.fps.record(frames, Instant::now());
        if let Some(counter) = self.frame_rate.as_mut() {
            counter.add(u32::try_from(frames).unwrap_or(u32::MAX));
        }
    }

    /// Turn the "Show frame rate" display on or off.
    pub fn set_show_frame_rate(&mut self, show: bool, now: Instant) {
        if show == self.frame_rate.is_some() {
            return;
        }
        if show {
            // restart_frame_rate only works on an installed counter.
            self.frame_rate = Some(FrameRateCounter::new(now));
            self.restart_frame_rate(now);
        } else {
            self.frame_rate = None;
            self.shown_frame_rate = None;
            self.telemetry.text.clear();
            self.state_generation += 1;
        }
    }

    /// Start a fresh counting window for the frame-rate display (feed
    /// switch or source change): the strip shows a dash until the first
    /// full second of the new source has passed.
    pub(crate) fn restart_frame_rate(&mut self, now: Instant) {
        if self.frame_rate.is_some() {
            self.frame_rate = Some(FrameRateCounter::new(now));
            self.shown_frame_rate = None;
            if self.telemetry.text != "– fps" {
                self.telemetry.text = "– fps".to_string();
                self.state_generation += 1;
            }
        }
    }

    /// Pictures that arrived but were replaced before the window took
    /// them. Counted for the frame-rate display only, not for the top
    /// bar's meter.
    pub(crate) fn add_replaced_frames(&mut self, frames: u64) {
        if let Some(counter) = self.frame_rate.as_mut() {
            counter.add(u32::try_from(frames).unwrap_or(u32::MAX));
        }
    }

    /// Close the counting window if a second has passed; bump the
    /// generation only when the shown rate actually changes.
    pub fn tick_frame_rate(&mut self, now: Instant) {
        let rate = match self.frame_rate.as_mut() {
            Some(counter) => counter.tick(now),
            None => None,
        };
        if let Some(rate) = rate {
            if Some(rate) != self.shown_frame_rate {
                self.shown_frame_rate = Some(rate);
                self.telemetry.text = format!("{} fps", rate);
                self.state_generation += 1;
            }
        }
    }

    /// Test accessor for the telemetry strip text.
    #[cfg(test)]
    pub(crate) fn telemetry_text(&self) -> &str {
        &self.telemetry.text
    }

    /// The network feed status last published for the active feed.
    pub fn network_feed_status(&self) -> Option<&NetworkFeedStatus> {
        self.network_status.as_ref()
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

    /// Whether the telemetry strip has anything to show.
    pub fn has_telemetry(&self) -> bool {
        !self.telemetry.text.is_empty()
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
            || self.network_animation_live()
            || self.notice_visible_at(Instant::now())
            || self.hold_progress.is_some()
            || self.source_notice_alpha(Instant::now()) > 0.0
    }

    /// Whether a network-status animation is still running and needs
    /// repaints while no video frames arrive: a dim fade in progress, the
    /// pill entrance in progress, or the activity spinner visible (it
    /// rotates continuously, so Connecting/Reconnecting keep frames coming;
    /// the static error states do not).
    fn network_animation_live(&self) -> bool {
        let now = Instant::now();
        let dim_running = match self.dim_fade {
            Some(fade) => {
                let budget = if fade.fading_in {
                    DIM_FADE_IN_MS
                } else {
                    DIM_FADE_OUT_MS
                };
                now.saturating_duration_since(fade.start) < Duration::from_millis(budget)
            }
            None => false,
        };
        let entrance_running = self
            .network_pill_since
            .map(|since| {
                now.saturating_duration_since(since) < Duration::from_millis(PILL_ENTRANCE_MS)
            })
            .unwrap_or(false);
        dim_running || entrance_running || self.spinner_visible()
    }

    /// Whether the activity spinner is drawn: the visible status is one that
    /// is still working toward a live stream (Connecting, Reconnecting).
    /// Error states (NotPaired, PasswordNeeded, HostUnreachable,
    /// StreamFailed) and the story 10 states (CertificateNotTrusted,
    /// EncryptionRequired, ScreenBusy, NoPicture) show none — they wait
    /// for the user or the machine, not the network.
    fn spinner_visible(&self) -> bool {
        self.visible_network_status()
            .map(|s| {
                matches!(
                    s,
                    NetworkFeedStatus::Connecting
                        | NetworkFeedStatus::Reconnecting { .. }
                        | NetworkFeedStatus::VmActing(_)
                )
            })
            .unwrap_or(false)
    }

    /// Render the overlay using egui.
    ///
    /// Draws the top status bar, KVM toggle indicator, feed flash, pulse, error
    /// overlay, instability border, KVM status pill, and telemetry strip as
    /// painter-based egui layers on top of the video surface. Returns where
    /// the bar and its list buttons were drawn, for click handling.
    pub fn render(&self, ctx: &egui::Context) -> BarHits {
        let viewport = ctx.content_rect();

        // A layer painter (not an egui::Area): Areas get an invisible sizing
        // pass on first show and a fade-in, which would hide or delay
        // short-lived indicators. `Order::Middle` keeps the whole overlay —
        // the full-screen not-live dim included — under the egui Areas
        // (settings panel, welcome page, lists) in `Order::Foreground`;
        // egui paints non-Area layers after every Area of the same Order, so
        // a `Foreground` layer would cover an open panel.
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::unique("overlay")));
        self.render_not_live_dim(&p, viewport);
        // One text at a time in the middle: the countdown, then the
        // transient notice, then everything that stays.
        let now = Instant::now();
        let countdown = self.hold_progress.and_then(|hold| Some((hold.countdown(now)?, hold.color())));
        let centre_taken = countdown.is_some() || self.notice_visible_at(now);
        // T5e row J: while the capture-problem line owns the middle, the device
        // monitor's text is held back — its dim and red border stay. The capture
        // problem is not drawn while "No sources" wins the middle, so the
        // monitor's text is only held back when the problem is actually shown.
        let capture_problem_shown = self.capture_problem.is_some() && !self.no_sources;
        self.render_error_overlay(&p, viewport, !centre_taken && !capture_problem_shown);
        // One place for the status at a time: the box, or the corner pill.
        let boxed = self.boxed_status(centre_taken);
        let mut vm_button = None;
        // The "Feed N" flash has the middle for its half second: the box
        // comes after it, and the pill stays away meanwhile.
        if let Some((status, cat)) = boxed.filter(|_| !self.has_feed_flash()) {
            vm_button = self.render_status_box(&p, viewport, status, cat);
        }
        if self.no_sources && !centre_taken {
            self.render_no_sources(&p, viewport);
        } else if !centre_taken {
            // Ticket 10: the centred capture-problem line. The "No sources"
            // hint wins when both are set — an empty list is the bigger problem.
            self.render_capture_problem(&p, viewport);
            // Plan E1/E2, story 11.1: the centred request — the password
            // request, or a Message's own. Centre priority: no sources, then
            // the capture problem, then this.
            if self.capture_problem.is_none() {
                self.render_centre_request(&p, viewport);
            }
        }
        // Ticket 11: the transient "Opening … in a new window" notice. Its own
        // layer in `Order::Tooltip` so it stays readable over an open panel.
        if let Some(((text, full), color)) = countdown {
            self.render_countdown(ctx, viewport, &text, full, color);
        } else {
            self.render_notice(ctx, viewport);
        }
        self.render_instability_border(&p, viewport);
        if !centre_taken {
            self.render_feed_flash(&p, viewport);
        }
        self.render_pulse(&p, viewport);
        let mut hits = self.render_top_bar(&p, viewport);
        self.render_toggle_indicator(&p, viewport);
        // The network pill comes first: with its button above it, it is
        // taller, and the KVM pill sits on top of both.
        let mut pill_height = None;
        if boxed.is_none() {
            let (button, height) = self.render_network_status_pill(&p, viewport);
            vm_button = button;
            pill_height = height;
        }
        self.render_kvm_status_pill(&p, viewport, boxed.is_some(), pill_height);
        hits.vm_button = vm_button;
        self.render_source_notice(&p, viewport);
        self.telemetry.render(&p);

        // Note: Edge zone indicators are rendered separately by WindowManager
        // via Overlay::render_active_edges() to avoid borrow conflicts.
        hits
    }

    /// Dims the whole picture while a network feed is not live (connecting,
    /// switching apps, reconnecting, or failed), so the frozen last frame
    /// does not look like a live stream. Painted first, under every other
    /// overlay element.
    fn render_not_live_dim(&self, p: &egui::Painter, viewport: Rect) {
        // Alpha-driven rather than visibility-driven: the fade-out keeps
        // painting over the picture while the (now live) stream is revealed.
        // A stopped picture (lost capture card, or no source) is dimmed to the
        // same single rectangle at full strength, so the network dim and the
        // stopped dim together are never darker than one dim.
        let alpha = if self.picture_stopped {
            1.0
        } else {
            not_live_dim_alpha(self.dim_fade, Instant::now())
        };
        if alpha > 0.0 {
            p.rect_filled(viewport, 0.0, with_alpha(NOT_LIVE_DIM, alpha));
        }
    }

    /// Full-screen dim + red border + centred panel with the error message.
    fn render_error_overlay(&self, p: &egui::Painter, viewport: Rect, with_text: bool) {
        let error = self.get_error_state();
        if error == ErrorState::None {
            return;
        }

        // Dim the whole screen — unless the picture is already stopped:
        // the stopped picture is dimmed to the same single rectangle at
        // full strength (see `render_not_live_dim`), and a second dim over
        // it would make the picture darker than one dim until the message
        // expires. The border and the text are unaffected.
        if !self.picture_stopped {
            p.rect_filled(viewport, 0.0, Color32::from_black_alpha(128));
        }
        // Red border around the window edge.
        p.rect_stroke(
            viewport,
            0.0,
            Stroke::new(4.0, COLOR_ERROR),
            StrokeKind::Inside,
        );
        if !with_text {
            return;
        }

        // Centred panel with the error text: Emma when disconnected, Link
        // while reconnecting.
        let text = error.to_string();
        let s = ui_scale(viewport);
        let galley = layout_text(p.ctx(), &text, FontId::proportional(35.0 * s), COLOR_ERROR);
        let cat = match error {
            ErrorState::Disconnected => Some(Cat::Emma),
            ErrorState::Reconnecting => Some(Cat::Link),
            ErrorState::None => None,
        };
        self.paint_message_box(p, viewport, galley, COLOR_ERROR, cat, BoxExtras::default());
    }

    /// A panel in the middle of the window: the cat, if there is one and
    /// room for it, above the spinner and text. The cat is small while a
    /// picture is behind the panel. Without room the cat is left out and the
    /// text stays. A button goes under the text; its rectangle is returned.
    fn paint_message_box(
        &self,
        p: &egui::Painter,
        viewport: Rect,
        galley: std::sync::Arc<egui::Galley>,
        color: Color32,
        cat: Option<Cat>,
        extras: BoxExtras,
    ) -> Option<Rect> {
        let s = ui_scale(viewport);
        let pad = 26.0 * s;
        let alpha = extras.alpha;
        let spinner_side = 2.0 * (SPINNER_RING_RADIUS + SPINNER_DOT_RADIUS) * s;
        let spinner_room = if extras.spinner_since.is_some() { spinner_room(s) } else { 0.0 };
        let row = Vec2::new(galley.size().x + spinner_room, galley.size().y);
        let side = if self.picture_shown { CAT_SMALL } else { CAT_BIG } * s;
        let gap = 12.0 * s;
        // What the button adds under the text.
        let (button_width, below) = extras
            .button
            .as_ref()
            .map_or((0.0, 0.0), |button| (button.size.x, button.size.y + 1.5 * gap));
        let texture = cat.and_then(|cat| cat.texture(p.ctx())).filter(|_| {
            side + gap + row.y + below + 2.0 * pad <= viewport.height() / 2.0
                && row.x.max(side) + 2.0 * pad <= viewport.width()
        });
        let content = match texture {
            Some(_) => Vec2::new(row.x.max(side).max(button_width), side + gap + row.y + below),
            None => Vec2::new(row.x.max(button_width), row.y + below),
        };
        let panel = Rect::from_center_size(viewport.center(), content + Vec2::splat(2.0 * pad));
        p.rect(panel, OVERLAY_CORNER_RADIUS, with_alpha(OVERLAY_PANEL_FILL, alpha), Stroke::NONE, StrokeKind::Middle);
        if let Some(texture) = texture {
            let cat_center = Pos2::new(panel.center().x, panel.min.y + pad + side / 2.0);
            p.image(
                texture.id(),
                Rect::from_center_size(cat_center, Vec2::splat(side)),
                Rect::from_min_size(Pos2::ZERO, Vec2::splat(1.0)),
                with_alpha(Color32::WHITE, alpha),
            );
        }
        let row_min = Pos2::new(panel.center().x - row.x / 2.0, panel.max.y - pad - below - row.y);
        if let Some(since) = extras.spinner_since {
            let center = row_min + Vec2::new(spinner_side / 2.0, row.y / 2.0);
            paint_spinner(p, center, s, with_alpha(color, alpha), spinner_phase(since));
        }
        // A centred galley's own rect starts left of its draw position.
        let galley_pos = row_min + Vec2::new(spinner_room, 0.0) - galley.rect.min.to_vec2();
        p.galley(galley_pos, galley, with_alpha(color, alpha));
        let button = extras.button?;
        let min = Pos2::new(panel.center().x - button.size.x / 2.0, panel.max.y - pad - button.size.y);
        Some(button.paint(p, min, alpha))
    }

    /// The status that gets the box in the middle, with its cat: only while
    /// no picture is shown and nothing else owns the middle. An open panel
    /// keeps the status in the corner, so that the box never shines through.
    fn boxed_status(&self, centre_taken: bool) -> Option<(&NetworkFeedStatus, Cat)> {
        if self.picture_shown
            || centre_taken
            || self.modal_open
            || self.no_sources
            || self.capture_problem.is_some()
            || self.error_visible()
        {
            return None;
        }
        let status = self.visible_network_status()?;
        Some((status, network_status_cat(status)?))
    }

    /// The box in the middle with the bigger cat, for a source that shows no
    /// picture.
    fn render_status_box(
        &self,
        p: &egui::Painter,
        viewport: Rect,
        status: &NetworkFeedStatus,
        cat: Cat,
    ) -> Option<Rect> {
        let now = Instant::now();
        let alpha = pill_entrance_alpha(self.network_pill_since, now);
        if alpha <= 0.0 {
            return None;
        }
        let s = ui_scale(viewport);
        let color = network_status_color(status);
        // Long reasons wrap, and the box stays within 85% of the window.
        let spinner_room = if self.spinner_visible() { spinner_room(s) } else { 0.0 };
        let wrap_width = (viewport.width() * 0.85 - 2.0 * 26.0 * s - spinner_room).max(0.0);
        let font = FontId::proportional(35.0 * s);
        let mut job = egui::text::LayoutJob::simple(status.display(), font, color, wrap_width);
        job.halign = egui::Align::Center;
        let galley = p.ctx().fonts_mut(|f| f.layout_job(job));
        let extras = BoxExtras {
            alpha,
            spinner_since: self.spinner_visible().then(|| self.network_pill_since.unwrap_or(now)),
            button: self
                .shown_vm_action()
                .map(|action| VmButton::new(p.ctx(), viewport, action, VM_BUTTON_BOX_TEXT_SIZE)),
        };
        self.paint_message_box(p, viewport, galley, color, Some(cat), extras)
    }

    /// Centred panel telling the user how to add a source. Persistent (no
    /// timer), so it needs no repaint scheduling beyond state changes.
    fn render_no_sources(&self, p: &egui::Painter, viewport: Rect) {
        if !self.no_sources {
            return;
        }
        let text = self.no_sources_text();
        let s = ui_scale(viewport);
        let galley = layout_text(p.ctx(), &text, FontId::proportional(35.0 * s), OVERLAY_TEXT);
        let pad = 26.0 * s;
        let center = viewport.center();
        let panel = Rect::from_center_size(center, galley.size() + Vec2::splat(2.0 * pad));
        p.rect(panel, OVERLAY_CORNER_RADIUS, OVERLAY_PANEL_FILL, Stroke::NONE, StrokeKind::Middle);
        p.galley(center - galley.size() / 2.0, galley, OVERLAY_TEXT);
    }

    /// Centred panel with the capture-problem line (ticket 10): why the
    /// active source could not start. Persistent until the capture thread
    /// clears it (a feed started) or its transient expiry fires.
    fn render_capture_problem(&self, p: &egui::Painter, viewport: Rect) {
        let Some(text) = self.capture_problem.as_deref() else {
            return;
        };
        let s = ui_scale(viewport);
        let pad = 26.0 * s;
        // T5e task 4: a long message (a capture card's own name, typed by the
        // user) wraps instead of running off the screen. Wrap at 85% of the
        // viewport width minus twice the padding, so the whole panel stays
        // within 85% of the window; lines are centred.
        let wrap_width = viewport.width() * 0.85 - 2.0 * pad;
        let font = FontId::proportional(35.0 * s);
        let mut job = egui::text::LayoutJob::simple(text.to_string(), font, COLOR_ERROR, wrap_width);
        job.halign = egui::Align::Center;
        let galley = p.ctx().fonts_mut(|f| f.layout_job(job));
        // No cat while the source before still plays behind the line.
        let cat = (!self.picture_shown || self.picture_stopped).then_some(Cat::Emma);
        self.paint_message_box(p, viewport, galley, COLOR_ERROR, cat, BoxExtras::default());
    }

    /// The hint text for the centred password request (plan E1/E2), built
    /// from the settings key hint like [`Overlay::no_sources_text`]: the
    /// pill says "Waiting for a password", and this says how to enter one.
    pub fn password_request_text(&self) -> String {
        format!(
            "This source needs a password \u{2014} press {} to enter it",
            self.settings_key_hint
        )
    }

    /// Whether the network status is the plan's "waiting for a password"
    /// state (E1/E2): the host wants a password this source has none of.
    pub fn waiting_for_password(&self) -> bool {
        self.network_status
            .as_ref()
            .is_some_and(|s| matches!(s, NetworkFeedStatus::PasswordNeeded))
    }

    /// The centred request text for the current status, if it has one:
    /// the password request (plan E1/E2) while the feed waits for a
    /// password, or a [`NetworkFeedStatus::Message`]'s own `request`
    /// (story 11.1) — the driver's words as they are, without the
    /// settings-key hint that belongs to the password text. Drawn FROM the
    /// status, so the request appears and disappears with it.
    fn centre_request_text(&self) -> Option<String> {
        match self.network_status.as_ref()? {
            NetworkFeedStatus::PasswordNeeded => Some(self.password_request_text()),
            NetworkFeedStatus::Message { request: Some(request), .. } => Some(request.clone()),
            _ => None,
        }
    }

    /// Centred panel asking the user for something (plan E1/E2, story
    /// 11.1): the password request while the network status is
    /// [`NetworkFeedStatus::PasswordNeeded`], or a
    /// [`NetworkFeedStatus::Message`]'s `request` — drawn FROM the status,
    /// like the other centred panels, so it disappears on its own when the
    /// feed reconnects or the status changes. The caller applies the centre
    /// priority (no sources, then capture problem).
    fn render_centre_request(&self, p: &egui::Painter, viewport: Rect) {
        let Some(text) = self.centre_request_text() else {
            return;
        };
        // R3: the settings panel and welcome page paint over the overlay —
        // the request would shine through their translucent background. The
        // error overlay has its own centred text; the two must not compete.
        if self.modal_open || self.error_visible() {
            return;
        }
        let s = ui_scale(viewport);
        let galley = layout_text(p.ctx(), &text, FontId::proportional(35.0 * s), OVERLAY_TEXT);
        let pad = 26.0 * s;
        let center = viewport.center();
        let panel = Rect::from_center_size(center, galley.size() + Vec2::splat(2.0 * pad));
        p.rect(panel, OVERLAY_CORNER_RADIUS, OVERLAY_PANEL_FILL, Stroke::NONE, StrokeKind::Middle);
        p.galley(center - galley.size() / 2.0, galley, OVERLAY_TEXT);
    }

    /// Transient centred notice (ticket 11): drawn until its time is over,
    /// then gone without a clear call. Painted on its
    /// own `Order::Tooltip` layer so it stays readable over an open settings
    /// panel or welcome page (the overlay itself paints under them).
    fn render_notice(&self, ctx: &egui::Context, viewport: Rect) {
        if !self.notice_visible_at(Instant::now()) {
            return;
        }
        let Some((text, ..)) = self.notice.as_ref() else {
            return;
        };
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("overlay-notice")));
        let s = ui_scale(viewport);
        let galley = layout_text(p.ctx(), text, FontId::proportional(35.0 * s), OVERLAY_TEXT);
        let pad = 26.0 * s;
        let center = viewport.center();
        let panel = Rect::from_center_size(center, galley.size() + Vec2::splat(2.0 * pad));
        p.rect(panel, OVERLAY_CORNER_RADIUS, OVERLAY_PANEL_FILL, Stroke::NONE, StrokeKind::Middle);
        p.galley(center - galley.size() / 2.0, galley, OVERLAY_TEXT);
    }

    /// Centred countdown of the hold in progress, with a bar that fills. On
    /// the notice's layer, and nearly opaque to be readable on any picture.
    fn render_countdown(&self, ctx: &egui::Context, viewport: Rect, text: &str, full: f32, color: Color32) {
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("overlay-notice")));
        let s = ui_scale(viewport);
        let galley = layout_text(p.ctx(), text, FontId::proportional(35.0 * s), OVERLAY_TEXT);
        let (pad, gap, bar_height) = (26.0 * s, 16.0 * s, 10.0 * s);
        let size = galley.size() + Vec2::new(0.0, gap + bar_height);
        let inner = Rect::from_center_size(viewport.center(), size);
        p.rect_filled(inner.expand(pad), OVERLAY_CORNER_RADIUS, LIST_PANEL_FILL);
        p.galley(inner.min, galley, OVERLAY_TEXT);
        let track = Rect::from_min_max(Pos2::new(inner.min.x, inner.max.y - bar_height), inner.max);
        p.rect_filled(track, bar_height / 2.0, Color32::from_white_alpha(45));
        let filled = track.with_max_x(track.min.x + (track.width() * full).max(bar_height));
        p.rect_filled(filled, bar_height / 2.0, color);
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
        let s = ui_scale(viewport);
        let galley = layout_text(p.ctx(), &text, FontId::proportional(64.0 * s), OVERLAY_TEXT);
        let pad = 32.0 * s;
        let center = viewport.center();
        let panel = Rect::from_center_size(center, galley.size() + Vec2::splat(2.0 * pad));
        p.rect(panel, OVERLAY_CORNER_RADIUS, OVERLAY_PANEL_FILL, Stroke::NONE, StrokeKind::Middle);
        p.galley(center - galley.size() / 2.0, galley, OVERLAY_TEXT);
    }

    /// Pulse confirmation dot in the bottom-right corner.
    fn render_pulse(&self, p: &egui::Painter, viewport: Rect) {
        let pulse = match &self.pulse {
            Some(p) if p.start.elapsed() < Duration::from_millis(300) => p,
            _ => return,
        };
        let s = ui_scale(viewport);
        let corner = viewport.max - Vec2::splat(PULSE_INSET * s);
        p.circle_filled(corner, PULSE_RADIUS * s, pulse.color.egui_color());
    }

    /// Whether the top bar is drawn: a list is open, or the OSD visibility
    /// window has not run out.
    fn bar_visible(&self) -> bool {
        self.bar_pinned || self.is_osd_visible()
    }

    /// Full-width top status bar: status dot, feed name with the feeds-list
    /// hint, app title, resolution · fps · format/codec, KVM status, and the
    /// right-aligned buttons. Fades out over the last `OSD_FADE_MS` of
    /// the visibility window; stays opaque while a list is open.
    fn render_top_bar(&self, p: &egui::Painter, viewport: Rect) -> BarHits {
        let now = Instant::now();
        let fade = if self.bar_pinned {
            1.0
        } else {
            osd_alpha(self.osd_visible_until, now)
        };
        if fade <= 0.0 {
            return BarHits::default();
        }

        let name = self.osd_info.device_name.as_str();
        let has_resolution = self.osd_info.width > 0 && self.osd_info.height > 0;
        // "Connected" only means that the source can be controlled: left out
        // while the picture itself is still connecting, or has failed.
        let kvm_status = self
            .kvm_connection_status
            .as_deref()
            .filter(|status| *status != "Connected" || self.visible_network_status().is_none());
        if name.is_empty() && !has_resolution && kvm_status.is_none() && !self.bar_pinned {
            return BarHits::default();
        }

        let s = ui_scale(viewport);
        let height = bar_height(viewport);
        let bar = Rect::from_min_size(viewport.min, Vec2::new(viewport.width(), height));
        p.rect_filled(bar, 0.0, with_alpha(TOP_BAR_FILL, fade));

        let mid = bar.center().y;
        let font = FontId::proportional(BAR_TEXT_SIZE * s);
        let small = FontId::proportional(BAR_SECONDARY_SIZE * s);
        let text_color = with_alpha(OVERLAY_TEXT, fade);
        let dim_color = with_alpha(OVERLAY_TEXT_DIM, fade);
        let ctx = p.ctx();
        let place = |x: f32, galley: std::sync::Arc<egui::Galley>, color: Color32| -> f32 {
            let width = galley.size().x;
            p.galley(Pos2::new(x, mid - galley.size().y / 2.0), galley, color);
            x + width
        };

        let edge = 20.0 * s;
        let caret_size = 16.0 * s;
        let caret_gap = 10.0 * s;

        // Left end sizes first: the buttons must leave room for the feed name.
        let dot_radius = 8.0 * s;
        let name_x = bar.left() + edge + 2.0 * dot_radius + 14.0 * s;
        let feeds_key = layout_text(ctx, &self.feeds_key_hint, small.clone(), dim_color);
        let feeds_hint_width = 2.0 * caret_gap + caret_size + feeds_key.size().x;
        let name_natural = layout_text(ctx, name, font.clone(), text_color).size().x;
        let name_room = name_natural.min(NAME_MIN_WIDTH * s);
        let button_gap = 32.0 * s;

        // Right end, from the right. Each button: its text, whether it opens
        // something (caret), its key hint, and when a narrow bar drops it
        // (higher goes first, 0 stays).
        let mut hits = BarHits { bar: Some(bar), ..BarHits::default() };
        struct Button<'a> {
            hit: &'a mut Option<Rect>,
            label: &'static str,
            caret: bool,
            hint: &'a str,
            drop: u8,
            shown: bool,
        }
        let mut buttons = [
            Button { hit: &mut hits.quit, label: "Quit", caret: false, hint: "", drop: 0, shown: true },
            Button { hit: &mut hits.fullscreen, label: "Full screen", caret: false, hint: &self.fullscreen_key_hint, drop: 3, shown: true },
            Button { hit: &mut hits.settings, label: "Settings", caret: true, hint: &self.settings_key_hint, drop: 1, shown: true },
            Button { hit: &mut hits.apps, label: "Apps", caret: true, hint: &self.apps_key_hint, drop: 2, shown: self.apps_available },
            Button { hit: &mut hits.control, label: "Control", caret: false, hint: &self.control_hint, drop: 0, shown: self.can_control },
        ];
        let text_width = |text: &str, font: &FontId| layout_text(ctx, text, font.clone(), text_color).size().x;
        let hint_width = |b: &Button| {
            if b.hint.is_empty() { 0.0 } else { caret_gap + text_width(b.hint, &small) }
        };
        let plain_width = |b: &Button| {
            text_width(b.label, &font) + if b.caret { caret_gap + caret_size } else { 0.0 }
        };
        // A narrow bar loses the hints first, then whole buttons.
        let room = bar.right() - edge - button_gap - (name_x + name_room + feeds_hint_width);
        let shown_width = |buttons: &[Button], hints: bool| -> f32 {
            let widths = buttons.iter().filter(|b| b.shown);
            widths.map(|b| plain_width(b) + if hints { hint_width(b) } else { 0.0 } + button_gap).sum::<f32>()
                - button_gap
        };
        let hints = shown_width(&buttons, true) <= room;
        if !hints {
            for level in [3, 2, 1] {
                if shown_width(&buttons, false) <= room {
                    break;
                }
                buttons.iter_mut().filter(|b| b.drop == level).for_each(|b| b.shown = false);
            }
        }
        let mut right = bar.right() - edge;
        let mut hit_right = bar.right();
        for b in buttons.iter_mut().filter(|b| b.shown) {
            let left = right - plain_width(b) - if hints { hint_width(b) } else { 0.0 };
            let mut x = place(left, layout_text(ctx, b.label, font.clone(), text_color), text_color);
            if b.caret {
                paint_caret(p, Pos2::new(x + caret_gap + caret_size / 2.0, mid), caret_size, dim_color);
                x += caret_gap + caret_size;
            }
            if hints && !b.hint.is_empty() {
                place(x + caret_gap, layout_text(ctx, b.hint, small.clone(), dim_color), dim_color);
            }
            let hit_left = left - edge / 2.0;
            *b.hit = Some(Rect::from_min_max(
                Pos2::new(hit_left, bar.top()),
                Pos2::new(hit_right, bar.bottom()),
            ));
            right = left - button_gap;
            // The next button's area ends short of this one's.
            hit_right = (right + 16.0 * s).min(hit_left);
        }

        // Status dot: the network status colour while a network feed is not
        // streaming, otherwise green once a capture resolution is known.
        let dot_color = match self.visible_network_status() {
            Some(status) => network_status_color(status),
            None if has_resolution => COLOR_OK,
            None => COLOR_ERROR,
        };
        let dot_center = Pos2::new(bar.left() + edge + dot_radius, mid);
        p.circle_filled(dot_center, dot_radius, with_alpha(dot_color, fade));
        let mut x = name_x;

        let name_max = (bar.width() * 0.32).min(right - x - feeds_hint_width).max(0.0);
        let name_galley = layout_truncated(ctx, name, font.clone(), text_color, name_max);
        x = place(x, name_galley, text_color);
        paint_caret(p, Pos2::new(x + caret_gap + caret_size / 2.0, mid), caret_size, dim_color);
        x = place(x + 2.0 * caret_gap + caret_size, feeds_key, dim_color);
        hits.feeds = Some(Rect::from_min_max(
            bar.min,
            Pos2::new(x + edge / 2.0, bar.bottom()),
        ));

        // Remaining segments, each behind a thin separator. A segment that
        // does not fit is truncated; one with no useful room left is dropped.
        let gap = 24.0 * s;
        let mut segment = |text: &str, font: &FontId, color: Color32| {
            let start = x + 2.0 * gap;
            let room = right - start;
            if text.is_empty() || room < 60.0 * s {
                return;
            }
            p.vline(
                x + gap,
                egui::Rangef::new(mid - height * 0.25, mid + height * 0.25),
                Stroke::new(1.0, with_alpha(Color32::from_white_alpha(50), fade)),
            );
            let galley = layout_truncated(ctx, text, font.clone(), color, room);
            x = place(start, galley, color);
        };

        if self.apps_available {
            if let Some(title) = &self.app_title {
                segment(title, &font, text_color);
            }
        }
        if has_resolution {
            let fps = self.fps.fps(now).map(|f| format!(" · {f} fps")).unwrap_or_default();
            let format = self.codec.as_deref().unwrap_or(&self.osd_info.format);
            let info = format!(
                "{}×{}{} · {}",
                self.osd_info.width, self.osd_info.height, fps, format
            );
            segment(&info, &small, dim_color);
        }
        if let Some(status) = kvm_status {
            segment(status, &small, with_alpha(kvm_status_color(status), fade));
        }

        hits
    }

    /// Top-centre pill, below the top bar, saying that control started
    /// (green), stopped (amber) or was lost (red), with a fade-in/hold/fade-out
    /// alpha envelope.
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
            FeedbackColor::Green => (self.active_text.as_str(), Color32::from_rgb(30, 140, 60)),
            FeedbackColor::Red => (self.lost_text.as_str(), Color32::from_rgb(180, 35, 35)),
            _ => ("Control off", Color32::from_rgb(180, 120, 20)),
        };

        let s = ui_scale(viewport);
        let pad = Vec2::new(18.0, 9.0) * s;
        let max_width = (viewport.width() - 2.0 * (OVERLAY_MARGIN + pad.x)).max(0.0);
        let font = FontId::proportional(PILL_TEXT_SIZE * s);
        let galley = layout_truncated(p.ctx(), label, font, with_alpha(Color32::WHITE, alpha), max_width);
        let size = galley.size() + pad * 2.0;
        // Below the top bar, whether or not the bar is showing right now.
        let top = viewport.min.y + bar_height(viewport) + OVERLAY_MARGIN;
        let center = Pos2::new(viewport.center().x, top + size.y / 2.0);
        let pill = Rect::from_center_size(center, size);
        p.rect(pill, size.y / 2.0, with_alpha(tint, alpha), Stroke::NONE, StrokeKind::Middle);
        p.galley(center - galley.size() / 2.0, galley, Color32::WHITE);
    }

    /// Bottom-right pill after switching source: how to control it, or that
    /// it is view only. Sits above the pulse dot in the same corner.
    fn render_source_notice(&self, p: &egui::Painter, viewport: Rect) {
        let alpha = self.source_notice_alpha(Instant::now());
        if alpha <= 0.0 {
            return;
        }
        let text = if self.can_control { self.start_text.as_str() } else { "View only" };
        let s = ui_scale(viewport);
        let pad = pill_padding(viewport, PILL_TEXT_SIZE);
        let color = with_alpha(OVERLAY_TEXT, alpha);
        let max_width = (viewport.width() - 2.0 * (OVERLAY_MARGIN + pad.x)).max(0.0);
        let galley = layout_truncated(p.ctx(), text, FontId::proportional(PILL_TEXT_SIZE * s), color, max_width);
        let bottom = viewport.max.y - (PULSE_INSET + PULSE_RADIUS) * s - OVERLAY_MARGIN;
        let max = Pos2::new(viewport.max.x - OVERLAY_MARGIN, bottom);
        let pill = Rect::from_min_max(max - galley.size() - pad * 2.0, max);
        p.rect_filled(pill, pill.height() / 2.0, with_alpha(LIST_PANEL_FILL, alpha));
        p.galley(pill.min + pad, galley, color);
    }

    /// The KVM status when it reports a problem ("Disconnected" or "Err...").
    fn kvm_problem(&self) -> Option<&str> {
        self.kvm_connection_status
            .as_deref()
            .filter(|s| *s == "Disconnected" || s.starts_with("Err"))
    }

    /// Bottom-left pill with the KVM connection status, shown only when the
    /// top bar is hidden and the status reports a problem ("Disconnected"
    /// or an "Err..." message from window.rs), so problems stay visible. Other
    /// statuses ("Connected", "See-only") are not problems — drawing them here
    /// would leave the pill on screen permanently on see-only targets.
    fn render_kvm_status_pill(
        &self,
        p: &egui::Painter,
        viewport: Rect,
        status_is_boxed: bool,
        network_height: Option<f32>,
    ) {
        if self.bar_visible() {
            return;
        }
        let Some(status) = self.kvm_problem() else {
            return;
        };
        // Sit above the telemetry strip when it is visible, and above the
        // network status pill when it is showing (story 5.1).
        let mut bottom_offset = self.telemetry_offset(p.ctx(), viewport);
        if let Some(net_status) = self.visible_network_status().filter(|_| !status_is_boxed) {
            let height = network_height.unwrap_or_else(|| {
                pill_size(p.ctx(), viewport, &net_status.display(), NETWORK_PILL_TEXT_SIZE).y
            });
            bottom_offset += height + PILL_GAP * ui_scale(viewport);
        }
        paint_status_pill(p, viewport, status, kvm_status_color(status), bottom_offset, PILL_TEXT_SIZE);
    }

    /// Bottom-left pill with the active network feed's status
    /// (story 5.1): "Connecting…", a reconnect countdown, or a
    /// pairing / reachability error. `None` (V4L2 and mock feeds) renders
    /// nothing, and so does a healthy "Streaming" state (see `visible_network_status`).
    ///
    /// A stopped VM's pill has its button beside it, or above it when the
    /// window is too narrow. Returns the button's rectangle, and the height
    /// of both when it differs from the plain pill's.
    fn render_network_status_pill(&self, p: &egui::Painter, viewport: Rect) -> (Option<Rect>, Option<f32>) {
        let Some(status) = self.visible_network_status() else {
            return (None, None);
        };
        let now = Instant::now();
        let entrance = pill_entrance_alpha(self.network_pill_since, now);
        if entrance <= 0.0 {
            return (None, None);
        }
        let offset = self.telemetry_offset(p.ctx(), viewport);
        let button = self
            .shown_vm_action()
            .map(|action| VmButton::new(p.ctx(), viewport, action, VM_BUTTON_PILL_TEXT_SIZE));
        // Only a failed start's or resume's reason is long enough to need wrapping.
        let wrap_width = if matches!(status, NetworkFeedStatus::VmActionable { .. }) {
            viewport.width() - 2.0 * (OVERLAY_MARGIN + pill_padding(viewport, NETWORK_PILL_TEXT_SIZE).x)
        } else {
            f32::INFINITY
        };
        let pill = paint_network_pill(
            p,
            viewport,
            &status.display(),
            network_status_color(status),
            offset,
            NETWORK_PILL_TEXT_SIZE,
            self.spinner_visible(),
            entrance,
            self.network_pill_since.unwrap_or(now),
            network_status_cat(status),
            wrap_width,
        );
        let Some(button) = button else {
            let height = matches!(status, NetworkFeedStatus::VmActionable { .. }).then(|| pill.height());
            return (None, height);
        };
        let gap = PILL_GAP * ui_scale(viewport);
        let beside = Pos2::new(pill.max.x + gap, pill.center().y - button.size.y / 2.0);
        let (min, height) = if beside.x + button.size.x <= viewport.max.x - OVERLAY_MARGIN {
            // The button is centred on the pill and may stand above it.
            (beside, pill.height().max((pill.height() + button.size.y) / 2.0))
        } else {
            let above = Pos2::new(pill.min.x, pill.min.y - gap - button.size.y);
            (above, pill.height() + gap + button.size.y)
        };
        (Some(button.paint(p, min, entrance)), Some(height))
    }

    /// How far the bottom-left pills move up to clear the telemetry strip.
    fn telemetry_offset(&self, ctx: &egui::Context, viewport: Rect) -> f32 {
        if !self.has_telemetry() {
            return 0.0;
        }
        let s = ui_scale(viewport);
        let line = layout_text(ctx, "0", FontId::proportional(TELEMETRY_TEXT_SIZE * s), Color32::WHITE);
        line.size().y + 2.0 * TELEMETRY_PAD_Y * s + PILL_GAP * s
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

        // `Order::Middle` with the overlay: under the egui Areas in
        // `Order::Foreground` (settings panel, welcome page, lists), so an
        // open panel is not covered by the edge zone lines.
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::unique("edge-indicators")));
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
    /// Renders "Control on" (green tint) or "Control off" (amber tint) with an
    /// alpha envelope over `TOGGLE_INDICATOR_DURATION_MS`: fade in over
    /// `TOGGLE_FADE_IN_MS`, hold, then fade out over `TOGGLE_FADE_OUT_MS`.
    pub fn show_toggle_indicator(&mut self, active: bool) {
        let color = if active { FeedbackColor::Green } else { FeedbackColor::Yellow };
        self.kvm_toggle_flash = Some((color, Instant::now()));
        self.state_generation += 1;
    }

    /// Say that the source called `name` stopped taking input during control.
    pub fn show_control_lost(&mut self, name: &str) {
        let name = if name.is_empty() { "the source" } else { name };
        self.lost_text = format!("Control lost \u{2014} the connection to {name} was interrupted");
        self.kvm_toggle_flash = Some((FeedbackColor::Red, Instant::now()));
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

/// The "Control on" notice: control has the keyboard and mouse, so it names
/// the way out.
fn active_text(gesture: KvmGesture, hold_seconds: f64) -> String {
    format!("Control on \u{2014} {} to stop", gesture_words(gesture, Some(hold_seconds)))
}

/// The source notice for a source that can be controlled.
fn start_text(gesture: KvmGesture, hold_seconds: f64) -> String {
    let words = gesture_words(gesture, Some(hold_seconds));
    let (first, rest) = words.split_at(1);
    format!("{}{rest} to control", first.to_uppercase())
}

/// The pulse dot's distance from the bottom-right corner and its radius, at
/// scale 1.0.
const PULSE_INSET: f32 = 32.0;
const PULSE_RADIUS: f32 = 13.0;

/// Vertical gap between stacked bottom-left elements, at scale 1.0.
const PILL_GAP: f32 = 6.0;
/// The cat's side in a middle box, at UI scale 1: with no picture behind it,
/// and with one.
const CAT_BIG: f32 = 96.0;
const CAT_SMALL: f32 = 48.0;
/// Telemetry strip text size and vertical padding, at scale 1.0.
const TELEMETRY_TEXT_SIZE: f32 = 19.0;
const TELEMETRY_PAD_Y: f32 = 8.0;

/// Text size of the network status pill ("Connecting…", reconnect
/// countdown) at scale 1.0 — larger than the other pills, since it is the
/// main thing on screen while a stream is not live.
const NETWORK_PILL_TEXT_SIZE: f32 = 30.0;
/// Dim laid over the last video frame while a network feed is not live.
const NOT_LIVE_DIM: Color32 = Color32::from_black_alpha(140);

/// Dim fade-in (feed stops being live) and fade-out (feed goes live again),
/// in milliseconds — the new picture is revealed by the fade-out.
const DIM_FADE_IN_MS: u64 = 250;
const DIM_FADE_OUT_MS: u64 = 400;

/// Network pill entrance: fade-in duration and upward slide distance at
/// scale 1.0, in milliseconds and points.
const PILL_ENTRANCE_MS: u64 = 200;
const PILL_SLIDE_PX: f32 = 12.0;

/// Activity spinner: dot count, ring and dot radii at scale 1.0, and the
/// rotation period.
const SPINNER_DOTS: usize = 8;
const SPINNER_RING_RADIUS: f32 = 9.0;
const SPINNER_DOT_RADIUS: f32 = 3.0;
const SPINNER_PERIOD_MS: u64 = 1000;

/// Pill padding, proportional to its text size.
fn pill_padding(viewport: Rect, text_size: f32) -> Vec2 {
    Vec2::new(16.0, 8.0) * ui_scale(viewport) * (text_size / PILL_TEXT_SIZE)
}

/// Size of a bottom-left status pill holding `text` at `text_size`.
fn pill_size(ctx: &egui::Context, viewport: Rect, text: &str, text_size: f32) -> Vec2 {
    let font = FontId::proportional(text_size * ui_scale(viewport));
    layout_text(ctx, text, font, Color32::WHITE).size() + pill_padding(viewport, text_size) * 2.0
}

/// Paints a bottom-left status pill, raised `bottom_offset` above the margin.
fn paint_status_pill(
    p: &egui::Painter,
    viewport: Rect,
    text: &str,
    color: Color32,
    bottom_offset: f32,
    text_size: f32,
) {
    let font = FontId::proportional(text_size * ui_scale(viewport));
    let galley = layout_text(p.ctx(), text, font, color);
    let pad = pill_padding(viewport, text_size);
    let size = galley.size() + pad * 2.0;
    let bottom = viewport.max.y - OVERLAY_MARGIN - bottom_offset;
    let pill = Rect::from_min_size(Pos2::new(viewport.min.x + OVERLAY_MARGIN, bottom - size.y), size);
    p.rect(pill, size.y / 2.0, OVERLAY_PANEL_FILL, Stroke::NONE, StrokeKind::Middle);
    p.galley(pill.min + pad, galley, color);
}

/// Paints the bottom-left network status pill with its entrance animation:
/// fades in over `PILL_ENTRANCE_MS` (`entrance` 0..=1) while sliding up
/// `PILL_SLIDE_PX` (at scale 1) into place. When `spinner` is set, the pill
/// leaves room on the left for the activity spinner ([`paint_spinner`]),
/// whose phase is derived from `pill_since` (one rotation per second). When
/// `cat` is set and its picture loaded, the cat sits left of the spinner and
/// text: a square of 0.75 of the pill height, inset 0.15 of the height, then
/// 0.18 of the height before the spinner or text. The pill's height never changes
/// (the KVM pill is stacked above it); only its width grows, and only when
/// the wider pill still fits in the window.
#[allow(clippy::too_many_arguments)]
fn paint_network_pill(
    p: &egui::Painter,
    viewport: Rect,
    text: &str,
    color: Color32,
    bottom_offset: f32,
    text_size: f32,
    spinner: bool,
    entrance: f32,
    pill_since: Instant,
    cat: Option<Cat>,
    wrap_width: f32,
) -> Rect {
    let s = ui_scale(viewport);
    let font = FontId::proportional(text_size * s);
    let job = egui::text::LayoutJob::simple(text.to_owned(), font, with_alpha(color, entrance), wrap_width.max(0.0));
    let galley = p.ctx().fonts_mut(|f| f.layout_job(job));
    // A wrapped text takes no cat and gets corners, not round ends.
    let wrapped = wrap_width.is_finite() && galley.rows.len() > 1;
    let pad = pill_padding(viewport, text_size);
    let spinner_room = if spinner {
        2.0 * (SPINNER_RING_RADIUS + SPINNER_DOT_RADIUS) * s + PILL_GAP * s
    } else {
        0.0
    };
    // The cat replaces the left padding: inset + side + gap. It only grows
    // the pill when the picture loaded AND the wider pill fits (the pill
    // starts at the left margin, so it must not reach the right margin).
    let height = galley.size().y + 2.0 * pad.y;
    let cat_texture = cat.filter(|_| !wrapped).and_then(|cat| cat.texture(p.ctx()));
    let cat_room = (0.15 + 0.75 + 0.18) * height;
    let with_cat = cat_texture.is_some()
        && cat_room + spinner_room + galley.size().x + pad.x <= viewport.width() - 2.0 * OVERLAY_MARGIN;
    let left = if with_cat { cat_room } else { pad.x };
    let size = Vec2::new(galley.size().x + left + pad.x + spinner_room, height);
    let bottom = viewport.max.y - OVERLAY_MARGIN - bottom_offset;
    // Entrance slide: start `PILL_SLIDE_PX` (scaled) below the final spot.
    let slide = (1.0 - entrance) * PILL_SLIDE_PX * s;
    let pill = Rect::from_min_size(
        Pos2::new(viewport.min.x + OVERLAY_MARGIN, bottom - size.y + slide),
        size,
    );
    if wrapped {
        p.rect(pill, OVERLAY_CORNER_RADIUS, with_alpha(OVERLAY_PANEL_FILL, entrance), Stroke::NONE, StrokeKind::Middle);
    } else {
        p.rect(pill, size.y / 2.0, with_alpha(OVERLAY_PANEL_FILL, entrance), Stroke::NONE, StrokeKind::Middle);
    }
    if let Some(texture) = cat_texture.filter(|_| with_cat) {
        let side = 0.75 * size.y;
        let cat_rect = Rect::from_min_size(
            pill.min + Vec2::new(0.15 * size.y, (size.y - side) / 2.0),
            Vec2::splat(side),
        );
        p.image(
            texture.id(),
            cat_rect,
            Rect::from_min_size(Pos2::ZERO, Vec2::ONE),
            with_alpha(Color32::WHITE, entrance),
        );
    }
    p.galley(pill.min + Vec2::new(left + spinner_room, pad.y), galley, with_alpha(color, entrance));
    if spinner {
        // After the cat when it is drawn, else at the left padding.
        let center = Pos2::new(pill.min.x + left + (SPINNER_RING_RADIUS + SPINNER_DOT_RADIUS) * s, pill.center().y);
        paint_spinner(p, center, s, with_alpha(color, entrance), spinner_phase(pill_since));
    }
    pill
}

/// How long a "Start VM" or "Resume VM" button is on screen before it takes a click or key,
/// so that a click meant for what was there before starts nothing.
const VM_BUTTON_ARM_DELAY: Duration = Duration::from_millis(500);

/// The key that presses the button, as written on the button.
const VM_BUTTON_KEY_HINT: &str = "Ctrl+Enter";

/// Text sizes of the "Start VM" or "Resume VM" button, at scale 1.0: in the middle box and
/// beside the corner pill.
const VM_BUTTON_BOX_TEXT_SIZE: f32 = 30.0;
const VM_BUTTON_PILL_TEXT_SIZE: f32 = 24.0;

/// The "Start VM" or "Resume VM" button, laid out: its label and its key hint.
struct VmButton {
    label: std::sync::Arc<egui::Galley>,
    hint: std::sync::Arc<egui::Galley>,
    pad: Vec2,
    gap: f32,
    size: Vec2,
}

impl VmButton {
    fn new(ctx: &egui::Context, viewport: Rect, action: VmAction, text_size: f32) -> Self {
        let s = ui_scale(viewport);
        let label = layout_text(ctx, action.button_label(), FontId::proportional(text_size * s), Color32::WHITE);
        let hint = layout_text(
            ctx,
            VM_BUTTON_KEY_HINT,
            FontId::proportional(PILL_TEXT_SIZE * s),
            Color32::from_white_alpha(190),
        );
        let pad = Vec2::new(16.0, 6.0) * s;
        let gap = 12.0 * s;
        let size = Vec2::new(
            label.size().x + gap + hint.size().x + 2.0 * pad.x,
            label.size().y.max(hint.size().y) + 2.0 * pad.y,
        );
        Self { label, hint, pad, gap, size }
    }

    /// Paints the button with its top left corner at `min`.
    fn paint(self, p: &egui::Painter, min: Pos2, alpha: f32) -> Rect {
        let rect = Rect::from_min_size(min, self.size);
        p.rect(
            rect,
            OVERLAY_CORNER_RADIUS,
            with_alpha(VM_BUTTON_FILL, alpha),
            Stroke::new(1.0, with_alpha(STATUS_BLUE, alpha)),
            StrokeKind::Inside,
        );
        let y = |galley: &egui::Galley| rect.center().y - galley.size().y / 2.0;
        let label_at = Pos2::new(rect.min.x + self.pad.x, y(&self.label));
        let hint_at = Pos2::new(label_at.x + self.label.size().x + self.gap, y(&self.hint));
        p.galley(label_at, self.label, with_alpha(Color32::WHITE, alpha));
        p.galley(hint_at, self.hint, with_alpha(Color32::WHITE, alpha));
        rect
    }
}

/// What the spinner takes left of the text in a middle box.
fn spinner_room(scale: f32) -> f32 {
    2.0 * (SPINNER_RING_RADIUS + SPINNER_DOT_RADIUS + PILL_GAP) * scale
}

/// Where the spinner that started at `since` is now, in radians.
fn spinner_phase(since: Instant) -> f32 {
    (since.elapsed().as_millis() as f32 % SPINNER_PERIOD_MS as f32) / SPINNER_PERIOD_MS as f32 * std::f32::consts::TAU
}

/// What a message box has beside its cat and text.
struct BoxExtras {
    /// Entrance fade, 0..=1.
    alpha: f32,
    /// When the spinner left of the text started; `None` draws none.
    spinner_since: Option<Instant>,
    /// The button under the text.
    button: Option<VmButton>,
}

impl Default for BoxExtras {
    fn default() -> Self {
        Self { alpha: 1.0, spinner_since: None, button: None }
    }
}

/// The activity spinner: a ring of [`SPINNER_DOTS`] small dots inside the
/// pill, the head dot bright and the trailing ones fading, rotating once per
/// second (`phase` in radians, 0..=TAU). Painted dot by dot with
/// `circle_filled` — no `Vec`/`Shape` allocation of its own.
fn paint_spinner(p: &egui::Painter, center: Pos2, scale: f32, color: Color32, phase: f32) {
    let ring = SPINNER_RING_RADIUS * scale;
    let dot = SPINNER_DOT_RADIUS * scale;
    let step = std::f32::consts::TAU / SPINNER_DOTS as f32;
    for i in 0..SPINNER_DOTS {
        let angle = phase - i as f32 * step;
        let pos = center + Vec2::new(angle.cos(), angle.sin()) * ring;
        // Head (i = 0) fully bright, trailing dots fading around the ring.
        let fade = 1.0 - i as f32 / SPINNER_DOTS as f32;
        p.circle_filled(pos, dot, with_alpha(color, fade));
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
#[derive(Default)]
struct TelemetryStrip {
    /// Empty = not shown.
    text: String,
}

impl TelemetryStrip {
    /// Render the telemetry strip using egui.
    fn render(&self, p: &egui::Painter) {
        if self.text.is_empty() {
            return;
        }

        let viewport = p.ctx().content_rect();
        let s = ui_scale(viewport);
        let galley = layout_text(p.ctx(), &self.text, FontId::proportional(TELEMETRY_TEXT_SIZE * s), OVERLAY_TEXT_DIM);
        let pad = Vec2::new(16.0, TELEMETRY_PAD_Y) * s;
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
        let ctx = crate::egui_look::new_context();
        let raw_input = |time: f64| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
            time: Some(time),
            ..Default::default()
        };
        let output = crate::egui_look::run_frame(&ctx, raw_input(0.0), |ctx| {
            overlay.render(ctx.ctx());
        });
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_shape(&clipped.shape, &mut texts);
        }
        texts
    }

    /// Walks the shape tree collecting text galleys.
    ///
    /// The position recorded is the galley's real top-left on screen, not the
    /// draw origin: a centred galley (`LayoutJob::halign = Align::Center`, as
    /// the wrapped capture-problem line uses) has its rect centred around
    /// x = 0, so `pos` is the horizontal centre, not the left edge. Adding the
    /// galley rect's min makes `pos + size / 2` the true centre for both left
    /// and centred galleys.
    fn collect_shape(shape: &Shape, out: &mut Vec<(String, Pos2, Vec2)>) {
        match shape {
            Shape::Text(t) => {
                out.push((t.galley.text().to_string(), t.pos + t.galley.rect.min.to_vec2(), t.galley.size()))
            }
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
    fn toggle_indicator_shows_label_for_state() {
        // active=true shows "Control on" with the way out, active=false "Control off"
        for (active, expected) in [(true, "Control on — hold Right Ctrl for 1 s to stop"), (false, "Control off")] {
            let mut overlay = Overlay::default();
            overlay.show_toggle_indicator(active);
            let texts = rendered_texts(&overlay);
            assert_eq!(joined(&texts), expected, "toggle_indicator({active}): shapes {texts:?}");
        }
    }

    #[test]
    fn lost_control_names_the_source_and_stays_inside_the_window() {
        let mut overlay = Overlay::default();
        overlay.show_control_lost("Mac mini");
        let text = joined(&rendered_texts(&overlay));
        assert_eq!(text, "Control lost \u{2014} the connection to Mac mini was interrupted");
        overlay.show_control_lost(&"long ".repeat(80));
        std::thread::sleep(Duration::from_millis(40)); // past the fade-in
        let texts = rendered_texts(&overlay);
        assert!(texts[0].1.x >= 0.0 && texts[0].1.x + texts[0].2.x <= 1280.0, "{texts:?}");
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

    /// Renders `overlay` headlessly at 1920x1080 and returns the bar geometry
    /// together with the text shapes.
    fn rendered_bar(overlay: &Overlay) -> (BarHits, Vec<(String, Pos2, Vec2)>) {
        let ctx = crate::egui_look::new_context();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0))),
            time: Some(0.0),
            ..Default::default()
        };
        let mut hits = BarHits::default();
        let output = crate::egui_look::run_frame(&ctx, raw, |ui| hits = overlay.render(ui.ctx()));
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_shape(&clipped.shape, &mut texts);
        }
        (hits, texts)
    }

    fn gamestream_bar() -> Overlay {
        let mut overlay = Overlay::default();
        overlay.set_feed("my-server", Some("HEVC"));
        overlay.update_osd_info("my-server", 1920, 1080, true);
        overlay.set_app_info(true, Some("Steam Big Picture"));
        overlay.set_kvm_connection_status("Connected".to_string());
        overlay
    }

    #[test]
    fn top_bar_is_full_width_and_64_px_at_1080p() {
        let mut overlay = gamestream_bar();
        overlay.show_osd();
        let (hits, _) = rendered_bar(&overlay);
        assert_eq!(hits.bar, Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 64.0))));
    }

    #[test]
    fn top_bar_says_connected_only_while_the_picture_streams() {
        let shown = |status, kvm: &str| {
            let mut overlay = gamestream_bar();
            overlay.set_kvm_connection_status(kvm.to_string());
            overlay.set_network_status(status);
            overlay.show_osd();
            rendered_bar(&overlay).1.iter().any(|(text, _, _)| text == kvm)
        };
        let retrying = NetworkFeedStatus::Reconnecting { attempt: 2, retry_in_secs: 1 };
        assert!(shown(None, "Connected"), "a capture card has no network status");
        assert!(shown(Some(NetworkFeedStatus::Streaming), "Connected"));
        assert!(!shown(Some(retrying.clone()), "Connected"));
        assert!(!shown(Some(NetworkFeedStatus::PasswordNeeded), "Connected"));
        assert!(shown(Some(retrying), "See-only"), "other texts stay");
    }

    #[test]
    fn top_bar_shows_its_segments_left_to_right() {
        let mut overlay = gamestream_bar();
        overlay.show_osd();
        let (hits, texts) = rendered_bar(&overlay);
        let x_of = |needle: &str| {
            texts
                .iter()
                .find(|(t, _, _)| t.contains(needle))
                .unwrap_or_else(|| panic!("missing {needle:?}: {texts:?}"))
                .1
                .x
        };
        let order = ["my-server", "F2", "Steam Big Picture", "1920×1080", "Connected", "Apps", "F3", "Settings", "F12", "Full screen", "Quit"];
        for pair in order.windows(2) {
            assert!(x_of(pair[0]) < x_of(pair[1]), "{} must be left of {}", pair[0], pair[1]);
        }
        assert!(joined(&texts).contains("HEVC"), "pinned codec replaces the pixel format");
        assert!(!joined(&texts).contains("YUYV"));

        let feeds = hits.feeds.expect("feeds button");
        let apps = hits.apps.expect("apps button");
        assert!(feeds.min.x == 0.0 && feeds.max.x < 960.0, "{feeds:?}");
        let settings = hits.settings.expect("settings button");
        let quit = hits.quit.expect("quit button");
        assert!(quit.max.x == 1920.0 && settings.max.x <= quit.min.x && settings.min.x > 960.0, "{settings:?}");
        assert!(apps.min.x > 960.0 && apps.max.x <= settings.min.x + 16.0 + 1.0, "{apps:?} vs {settings:?}");
    }

    #[test]
    fn top_bar_settings_hint_is_always_present_and_follows_the_key() {
        let mut overlay = Overlay::default();
        overlay.set_feed("Cam Link", None);
        overlay.update_osd_info("Cam Link", 1920, 1080, true);
        overlay.set_settings_key_hint("Shift+F11");
        overlay.show_osd();
        let (hits, texts) = rendered_bar(&overlay);
        assert!(hits.apps.is_none());
        assert!(hits.settings.is_some());
        assert!(joined(&texts).contains("Settings"));
        assert!(joined(&texts).contains("Shift+F11"));
    }

    #[test]
    fn no_sources_hint_is_centred_and_uses_the_settings_key() {
        let mut overlay = Overlay::default();
        overlay.set_settings_key_hint("Shift+F11");
        let (_, texts) = rendered_bar(&overlay);
        assert!(!joined(&texts).contains("No sources"));
        let generation = overlay.state_generation;
        overlay.set_no_sources(true);
        assert!(overlay.state_generation > generation);
        let (_, texts) = rendered_bar(&overlay);
        let hint = texts
            .iter()
            .find(|(t, _, _)| t.contains("No sources"))
            .expect("hint drawn");
        assert!(hint.0.contains("press Shift+F11 to add one"), "{}", hint.0);
        let cx = hint.1.x + hint.2.x / 2.0;
        let cy = hint.1.y + hint.2.y / 2.0;
        assert!((cx - 960.0).abs() < 2.0 && (cy - 540.0).abs() < 2.0, "({cx}, {cy})");
        overlay.set_no_sources(false);
        let (_, texts) = rendered_bar(&overlay);
        assert!(!joined(&texts).contains("No sources"));
    }

    // Ticket 10: the capture-problem line is drawn centred, bumps the
    // generation only on change, and clears.
    #[test]
    fn capture_problem_is_centred_and_cleared() {
        let mut overlay = Overlay::default();
        let problem = "Cam Link is in use in another Pouncelot window".to_string();
        let generation = overlay.state_generation;
        overlay.set_capture_problem(Some(problem.clone()));
        assert!(overlay.state_generation > generation);
        assert_eq!(overlay.capture_problem(), Some(problem.as_str()));
        let (_, texts) = rendered_bar(&overlay);
        let drawn = texts
            .iter()
            .find(|(t, _, _)| t.contains("in use in another Pouncelot window"))
            .expect("problem line drawn");
        let cx = drawn.1.x + drawn.2.x / 2.0;
        let cy = drawn.1.y + drawn.2.y / 2.0;
        // The cat (96 + 12 = 108 scaled px at s = 1) sits above the text, and
        // the cat + gap + text block is centred, so the text centre is
        // (cat_side + cat_gap) / 2 below the viewport centre.
        let expected_cy = 540.0 + (96.0 + 12.0) / 2.0;
        assert!((cx - 960.0).abs() < 2.0 && (cy - expected_cy).abs() < 2.0, "({cx}, {cy})");
        // Setting the same value again does not bump the generation.
        let generation = overlay.state_generation;
        overlay.set_capture_problem(Some(problem.clone()));
        assert_eq!(overlay.state_generation, generation);
        overlay.set_capture_problem(None);
        assert_eq!(overlay.capture_problem(), None);
        let (_, texts) = rendered_bar(&overlay);
        assert!(!joined(&texts).contains("in use in another"));
    }

    // T5e row J: while the capture-problem line owns the middle, the device
    // monitor's "DEVICE DISCONNECTED" text is held back — its dim and red
    // border stay. The capture problem is not drawn while "No sources" wins
    // the middle, so there the monitor's text is still shown.
    #[test]
    fn capture_problem_holds_back_the_device_monitor_text() {
        let mut overlay = Overlay::default();
        overlay.set_error_state(ErrorState::Disconnected);
        overlay.set_capture_problem(Some("Cam Link 4K is not connected — plug it in, then choose it again".to_string()));
        let texts = joined(&rendered_texts(&overlay));
        assert!(texts.contains("is not connected"), "the capture problem is drawn: {texts}");
        assert!(!texts.contains("DEVICE DISCONNECTED"), "the monitor text is held back: {texts}");

        // Problem cleared: the monitor's text is drawn again.
        overlay.set_capture_problem(None);
        let texts = joined(&rendered_texts(&overlay));
        assert!(texts.contains("DEVICE DISCONNECTED"), "the monitor text returns: {texts}");
    }

    #[test]
    fn device_monitor_text_stays_when_no_sources_wins_the_middle() {
        let mut overlay = Overlay::default();
        overlay.set_no_sources(true);
        overlay.set_error_state(ErrorState::Disconnected);
        // A capture problem is set but "No sources" is drawn instead, so the
        // monitor's text must not be held back.
        overlay.set_capture_problem(Some("Cam Link 4K is not connected — plug it in, then choose it again".to_string()));
        let texts = joined(&rendered_texts(&overlay));
        assert!(texts.contains("No sources"), "the no-sources hint is drawn: {texts}");
        assert!(texts.contains("DEVICE DISCONNECTED"), "the monitor text is not held back: {texts}");
    }

    // T5e task 4: a long capture-problem message wraps so the whole panel
    // stays within 85% of the window, and the text stays readable.
    #[test]
    fn capture_problem_message_wraps_inside_the_viewport() {
        let message =
            "A capture card with a really long name that somebody typed in is not connected — plug it in, then choose it again";
        for (w, h) in [(1280.0, 720.0), (640.0, 360.0)] {
            let mut overlay = Overlay::default();
            overlay.set_capture_problem(Some(message.to_string()));
            let ctx = crate::egui_look::new_context();
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h))),
                time: Some(0.0),
                ..Default::default()
            };
            let out = crate::egui_look::run_frame(&ctx, raw, |ui| {
                overlay.render(ui.ctx());
            });
            let mut panels: Vec<Rect> = Vec::new();
            let mut galley: Option<std::sync::Arc<egui::Galley>> = None;
            fn collect(shape: &Shape, panels: &mut Vec<Rect>, galley: &mut Option<std::sync::Arc<egui::Galley>>) {
                match shape {
                    Shape::Vec(list) => list.iter().for_each(|s| collect(s, panels, galley)),
                    Shape::Rect(r) if r.fill == OVERLAY_PANEL_FILL => panels.push(r.rect),
                    Shape::Text(t) if t.galley.text().contains("is not connected") => {
                        *galley = Some(t.galley.clone());
                    }
                    _ => {}
                }
            }
            for clipped in &out.shapes {
                collect(&clipped.shape, &mut panels, &mut galley);
            }
            let panel = panels.first().copied().expect("the problem panel is drawn");
            assert!(panel.width() <= 0.85 * w + 1.0, "panel {panel:?} is wider than 85% of {w}");
            assert!(panel.min.x >= 0.0 && panel.max.x <= w, "panel {panel:?} leaves the viewport");
            let galley = galley.expect("the message is drawn");
            let s = ui_scale(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h)));
            let font_size = galley.job.sections[0].format.font_id.size;
            assert!(font_size >= 15.0 * s, "font {font_size} is smaller than 15 * {s}");
        }
    }

    // Ticket 11: the transient notice is drawn centred, shows until its
    // timeout, and drives repaints while visible.
    #[test]
    fn notice_is_centred_and_expires() {
        let mut overlay = Overlay::default();
        overlay.show_notice("Opening Cam Link in a new window");
        assert_eq!(overlay.notice(), Some("Opening Cam Link in a new window"));
        assert!(overlay.needs_repaint(), "a visible notice keeps frames coming");
        let (_, texts) = rendered_bar(&overlay);
        let drawn = texts
            .iter()
            .find(|(t, _, _)| t.contains("Opening Cam Link in a new window"))
            .expect("notice drawn");
        let cx = drawn.1.x + drawn.2.x / 2.0;
        let cy = drawn.1.y + drawn.2.y / 2.0;
        assert!((cx - 960.0).abs() < 2.0 && (cy - 540.0).abs() < 2.0, "({cx}, {cy})");

        // Expiry is pure in `now`: past the timeout the notice is gone and
        // stops forcing repaints (no clear call needed).
        let shown = Instant::now();
        overlay.notice.as_mut().expect("notice set").1 = shown;
        let before_timeout = shown + Duration::from_millis(NOTICE_TIMEOUT_MS - 1);
        assert!(overlay.notice_visible_at(before_timeout));
        let after_timeout = shown + Duration::from_millis(NOTICE_TIMEOUT_MS + 1);
        assert!(!overlay.notice_visible_at(after_timeout));
        assert!(overlay.notice().is_some(), "still visible right now");

        // A newer notice replaces the current one.
        overlay.show_notice("Second notice");
        assert_eq!(overlay.notice(), Some("Second notice"));
    }

    #[test]
    fn countdown_appears_after_a_moment_and_counts_down() {
        let started = Instant::now();
        let at = |action, ms| {
            let hold = HoldProgress { action, started, hold: Duration::from_secs(1) };
            hold.countdown(started + Duration::from_millis(ms))
        };
        assert_eq!(at(HoldAction::Quit, 199), None);
        assert_eq!(at(HoldAction::Quit, 400), Some(("Quitting in 0.6 s".to_string(), 0.4)));
        assert_eq!(at(HoldAction::StartControl, 401).map(|c| c.0).as_deref(), Some("Control in 0.6 s"));
        assert_eq!(at(HoldAction::StopControl, 999).map(|c| c.0).as_deref(), Some("Stopping control in 0.1 s"));
        assert_eq!(at(HoldAction::Quit, 1016), Some(("Let go to quit".to_string(), 1.0)));
        assert_eq!(at(HoldAction::StartControl, 1016).map(|c| c.0).as_deref(), Some("Control in 0.0 s"));
    }

    #[test]
    fn countdown_has_the_middle_to_itself_and_repaints_until_cancelled() {
        let mut overlay = Overlay::default();
        overlay.set_no_sources(true);
        assert!(!overlay.needs_repaint());
        overlay.show_quit_hint("Esc");
        assert_eq!(joined(&rendered_texts(&overlay)), "Hold Esc to quit");
        let hold = HoldProgress {
            action: HoldAction::Quit,
            started: Instant::now() - Duration::from_millis(500),
            hold: Duration::from_secs(5),
        };
        overlay.set_hold_progress(Some(hold));
        assert!(joined(&rendered_texts(&overlay)).starts_with("Quitting in 4."));
        assert_eq!(rendered_texts(&overlay).len(), 1);

        overlay.notice = None;
        assert!(overlay.needs_repaint());
        let generation = overlay.state_generation;
        overlay.set_hold_progress(Some(hold));
        assert_eq!(overlay.state_generation, generation, "the same hold is no change");
        overlay.set_hold_progress(None);
        assert!(overlay.state_generation > generation, "one more frame takes it away");
        assert!(!overlay.needs_repaint());
        assert!(joined(&rendered_texts(&overlay)).starts_with("No sources"));
    }

    /// Task 1 (A1, A3): the not-live dim must land under an open settings
    /// panel, and the transient notice must land over it. egui drains the
    /// non-Area layers of an Order after every Area of that Order
    /// (`layers.rs`, `GraphicLayers::drain`), so while the overlay painted
    /// in `Order::Foreground` the whole overlay — dim included — covered
    /// the panel. The shape order in the frame output must be: dim, then
    /// panel fill, then notice. Fails on the old layering.
    #[test]
    fn overlay_dims_under_the_panel_and_notices_over_it() {
        let mut overlay = Overlay::default();
        overlay.set_network_status(Some(NetworkFeedStatus::Connecting));
        // Settle the dim fade so the frame is measured at the full dim.
        overlay.backdate_network_animations(Duration::from_secs(1));
        overlay.show_notice("Settings updated from another window");
        let mut panel = crate::settings_panel::SettingsPanel::default();
        panel.open(
            &pouncelot_config::AppConfig::default(),
            crate::settings_panel::Section::Display,
        );

        let ctx = crate::egui_look::new_context();
        let mut shapes = Vec::new();
        for pass in 0..3 {
            // An egui Area spends its first frame measuring itself; take the
            // last pass, like the GPU render tests.
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0))),
                time: Some(pass as f64),
                ..Default::default()
            };
            let out = crate::egui_look::run_frame(&ctx, raw, |ui| {
                overlay.render(ui.ctx());
                let _ = panel.render(ui.ctx());
            });
            shapes = out.shapes;
        }

        // Identify the three layers by what they paint. Every alpha in the
        // scene is distinct: backdrop 90, dim 140, overlay panels 170, top
        // bar 215, panel fill 235.
        fn contains(shape: &Shape, pred: &dyn Fn(&Shape) -> bool) -> bool {
            match shape {
                Shape::Vec(list) => list.iter().any(|s| contains(s, pred)),
                s => pred(s),
            }
        }
        let is_dim = |s: &Shape| matches!(s, Shape::Rect(r) if r.fill == NOT_LIVE_DIM);
        let is_panel_fill =
            |s: &Shape| matches!(s, Shape::Rect(r) if r.fill == Color32::from_black_alpha(235));
        let is_notice = |s: &Shape| {
            matches!(s, Shape::Text(t) if t.galley.text().contains("Settings updated from another window"))
        };
        let dim_at = shapes
            .iter()
            .position(|c| contains(&c.shape, &is_dim))
            .expect("dim drawn");
        let panel_at = shapes
            .iter()
            .position(|c| contains(&c.shape, &is_panel_fill))
            .expect("panel fill drawn");
        let notice_at = shapes
            .iter()
            .position(|c| contains(&c.shape, &is_notice))
            .expect("notice drawn");
        assert!(
            dim_at < panel_at && panel_at < notice_at,
            "shape order must be dim ({dim_at}), panel fill ({panel_at}), notice ({notice_at})"
        );
    }

    #[test]
    fn top_bar_has_no_apps_button_without_an_app_list() {
        let mut overlay = Overlay::default();
        overlay.set_feed("Cam Link", None);
        overlay.update_osd_info("Cam Link", 1920, 1080, true);
        overlay.show_osd();
        let (hits, texts) = rendered_bar(&overlay);
        assert!(hits.apps.is_none());
        assert!(!joined(&texts).contains("Apps"));
        assert!(joined(&texts).contains("YUYV"), "no pinned codec: pixel format is shown");
    }

    #[test]
    fn top_bar_text_is_24_and_20_points_at_1080p() {
        let mut overlay = gamestream_bar();
        overlay.show_osd();
        let (_, texts) = rendered_bar(&overlay);
        let ctx = crate::egui_look::new_context();
        let mut heights = (0.0, 0.0);
        let _ = crate::egui_look::run_frame(&ctx, egui::RawInput::default(), |ui| {
            let h = |size| layout_text(ui.ctx(), "A", FontId::proportional(size), Color32::WHITE).size().y;
            heights = (h(24.0), h(20.0));
        });
        let height_of = |needle: &str| {
            texts.iter().find(|(t, _, _)| t.contains(needle)).expect("text drawn").2.y
        };
        assert_eq!(height_of("my-server"), heights.0);
        assert_eq!(height_of("Connected"), heights.1);
    }

    #[test]
    fn hidden_bar_draws_nothing_and_has_no_buttons() {
        let overlay = gamestream_bar();
        let (hits, texts) = rendered_bar(&overlay);
        assert_eq!(hits, BarHits::default());
        assert!(!joined(&texts).contains("my-server"), "{texts:?}");
    }

    // R6-11: an open list keeps the bar up past the timer; closing it starts
    // the normal visibility window.
    #[test]
    fn pinned_bar_stays_up_and_fades_after_unpin() {
        let mut overlay = gamestream_bar();
        overlay.set_bar_pinned(true);
        overlay.osd_visible_until = Some(Instant::now() - Duration::from_secs(10));
        let (hits, texts) = rendered_bar(&overlay);
        assert!(hits.bar.is_some());
        assert!(joined(&texts).contains("my-server"));

        overlay.set_bar_pinned(false);
        assert!(overlay.is_osd_visible(), "unpin re-arms the 3 s window");
        overlay.osd_visible_until = Some(Instant::now() - Duration::from_millis(1));
        let (hits, _) = rendered_bar(&overlay);
        assert_eq!(hits, BarHits::default());
    }

    #[test]
    fn pinned_bar_suppresses_the_kvm_problem_pill() {
        let mut overlay = Overlay::default();
        overlay.set_kvm_connection_status("Disconnected".to_string());
        overlay.set_bar_pinned(true);
        let (_, texts) = rendered_bar(&overlay);
        let drawn = texts.iter().filter(|(t, _, _)| t == "Disconnected").count();
        assert!(drawn <= 1, "status must not be drawn in both the bar and the pill: {texts:?}");
        assert!(texts.iter().all(|(t, pos, _)| t != "Disconnected" || pos.y < 64.0), "{texts:?}");
    }

    #[test]
    fn toggle_pill_sits_below_the_bar() {
        let mut overlay = gamestream_bar();
        overlay.show_osd();
        overlay.show_toggle_indicator(true);
        // Past the 30 ms fade-in so the label is drawn.
        overlay.kvm_toggle_flash = Some((FeedbackColor::Green, Instant::now() - Duration::from_millis(200)));
        let (hits, texts) = rendered_bar(&overlay);
        let bar = hits.bar.expect("bar");
        let pill = texts.iter().find(|(t, _, _)| t.starts_with("Control on")).expect("pill text");
        assert!(pill.1.y > bar.max.y, "pill text at {:?} overlaps the bar {bar:?}", pill.1);
    }

    #[test]
    fn set_feed_drops_the_previous_feeds_resolution() {
        let mut overlay = gamestream_bar();
        overlay.set_feed("Cam Link", None);
        overlay.show_osd();
        let (_, texts) = rendered_bar(&overlay);
        assert!(joined(&texts).contains("Cam Link"));
        assert!(!joined(&texts).contains("1920×1080"), "{texts:?}");
    }

    #[test]
    fn bar_setters_bump_generation_only_on_change() {
        let mut overlay = Overlay::default();
        overlay.set_feed("A", Some("HEVC"));
        overlay.set_app_info(true, Some("Desktop"));
        let gen = overlay.state_generation();
        overlay.set_feed("A", Some("HEVC"));
        overlay.set_app_info(true, Some("Desktop"));
        overlay.set_key_hints("F2", "F3");
        overlay.set_bar_pinned(false);
        assert_eq!(overlay.state_generation(), gen);
        overlay.set_app_info(true, Some("Steam"));
        assert_eq!(overlay.state_generation(), gen + 1);
    }

    #[test]
    fn fps_meter_measures_over_one_second() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut meter = FpsMeter::default();
        assert_eq!(meter.fps(t0), None);
        meter.record(1, t0);
        meter.record(30, t0 + ms(500));
        assert_eq!(meter.fps(t0 + ms(500)), None, "no rate before a full second");
        meter.record(30, t0 + ms(1000));
        assert_eq!(meter.fps(t0 + ms(1000)), Some(60));
        assert_eq!(meter.fps(t0 + ms(3100)), None, "stale after 2 s without frames");
    }

    #[test]
    fn overlay_scale_follows_window_height() {
        let at = |h: f32| ui_scale(Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, h)));
        assert_eq!(at(1080.0), 1.0);
        assert_eq!(at(2160.0), 2.0);
        assert_eq!(at(480.0), 0.75);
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
        assert!((half_out - 0.5).abs() < 1e-3, "half-way out alpha {half_out}");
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
    fn kvm_status_pill_shows_problems_and_hides_healthy_states() {
        // "See-only" is not a problem: showing it would leave the pill on
        // screen permanently on see-only targets. Only "Disconnected" and
        // "Err..." strings qualify.
        for (status, expected_visible) in [
            ("Disconnected", true),
            ("Connected", false),
            ("See-only", false),
            ("Err(serial): timeout", true),
        ] {
            let mut overlay = Overlay::default();
            overlay.set_kvm_connection_status(status.to_string());
            let texts = rendered_texts(&overlay);
            let contains = joined(&texts).contains(status);
            assert_eq!(contains, expected_visible, "kvm_status_pill({status}): expected visible={expected_visible}, shapes {texts:?}");
        }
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
    fn the_frame_rate_is_drawn_without_steady_repaints() {
        let mut overlay = Overlay::default();
        overlay.set_show_frame_rate(true, Instant::now());
        assert!(overlay.has_telemetry());
        assert!(!overlay.needs_repaint(), "the strip redraws only when the rate changes");
        let texts = rendered_texts(&overlay);
        assert!(joined(&texts).contains("fps"), "frame rate not drawn: {texts:?}");
    }

    #[test]
    fn without_the_frame_rate_nothing_is_drawn() {
        let overlay = Overlay::default();
        assert!(!overlay.has_telemetry());
        let texts = rendered_texts(&overlay);
        assert!(!joined(&texts).contains("fps"), "default overlay draws no fps: {texts:?}");

        let mut overlay = Overlay::default();
        overlay.set_show_frame_rate(true, Instant::now());
        overlay.set_show_frame_rate(false, Instant::now());
        assert!(!overlay.has_telemetry());
        let texts = rendered_texts(&overlay);
        assert!(!joined(&texts).contains("fps"), "switched off: no fps: {texts:?}");
    }

    #[test]
    fn the_status_pills_sit_above_the_frame_rate() {
        let mut overlay = Overlay::default();
        let now = Instant::now();
        overlay.set_show_frame_rate(true, now);
        overlay.record_frames(60);
        overlay.tick_frame_rate(now + Duration::from_secs(1));
        overlay.set_picture_shown(true); // the pills: a picture is behind
        let status = NetworkFeedStatus::Reconnecting { attempt: 2, retry_in_secs: 2 };
        let net_text = status.display();
        overlay.set_network_status(Some(status));
        overlay.backdate_network_animations(Duration::from_secs(1));
        overlay.set_kvm_connection_status("Disconnected".to_string());
        // The pills live in the bottom-left corner only while the top bar
        // is hidden — the bar must not be visible in this scene.
        assert!(!overlay.bar_visible(), "the top bar must not be visible");

        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0));
        let s = ui_scale(viewport);
        let texts = rendered_texts(&overlay);
        let find = |needle: &str| {
            texts
                .iter()
                .find(|(t, _, _)| t == needle)
                .unwrap_or_else(|| panic!("{needle:?} not drawn: {texts:?}"))
        };
        let (_, strip_pos, strip_size) = find("60 fps");
        let (_, net_pos, net_size) = find(&net_text);
        let (_, kvm_pos, kvm_size) = find("Disconnected");
        let bottom = |pos: &Pos2, size: &Vec2| pos.y + size.y;

        // Lowest element first: the frame-rate strip, then the network
        // pill, then the KVM pill.
        assert!(strip_pos.y > net_pos.y, "the strip must be below the network pill: {texts:?}");
        assert!(net_pos.y > kvm_pos.y, "the network pill must be below the KVM pill: {texts:?}");
        // The boxes must not overlap, so each text counts with its padding.
        let net_pad = pill_padding(viewport, NETWORK_PILL_TEXT_SIZE).y;
        let kvm_pad = pill_padding(viewport, PILL_TEXT_SIZE).y;
        assert!(
            bottom(net_pos, net_size) + net_pad < strip_pos.y - TELEMETRY_PAD_Y * s,
            "the network pill overlaps the frame-rate strip: {texts:?}"
        );
        assert!(
            bottom(kvm_pos, kvm_size) + kvm_pad < net_pos.y - net_pad,
            "the network pill overlaps the KVM pill: {texts:?}"
        );
        assert!(strip_size.y > 0.0 && net_size.y > 0.0 && kvm_size.y > 0.0, "empty text shape: {texts:?}");
    }

    #[test]
    fn network_status_streaming_and_none_render_nothing() {
        // None status: no network status set.
        let overlay = Overlay::default();
        assert_eq!(overlay.network_status, None, "network_status_none");
        let texts = rendered_texts(&overlay);
        assert!(!joined(&texts).contains("Streaming"), "network_status_none: shapes {texts:?}");

        // Streaming status: a healthy stream must not cover the remote desktop
        // (live test, 2026-12-17): the pill only shows for transient and error states.
        let mut overlay = Overlay::default();
        overlay.set_network_status(Some(NetworkFeedStatus::Streaming));
        let texts = rendered_texts(&overlay);
        assert!(!joined(&texts).contains("Streaming"), "network_status_streaming: Streaming pill drawn: {texts:?}");
    }

    #[test]
    fn network_status_renders_each_state() {
        let states: [(NetworkFeedStatus, &str); 7] = [
            (NetworkFeedStatus::Connecting, "Connecting…"),
            (
                NetworkFeedStatus::NotPaired { host: "10.0.0.9".to_string() },
                "Not paired — run pouncelot pair 10.0.0.9",
            ),
            (NetworkFeedStatus::HostUnreachable, "Host unreachable"),
            (
                NetworkFeedStatus::Reconnecting { attempt: 2, retry_in_secs: 2 },
                "Reconnecting in 2s (attempt 2)",
            ),
            // Plan E1/E2: the pill asks for the password — not "check the
            // password", which would send the user looking for a credential
            // that does not exist.
            (NetworkFeedStatus::PasswordNeeded, "Waiting for a password"),
            // Plan L4: the wrong-login-type states name the fix instead of
            // "check the password".
            (
                NetworkFeedStatus::PasswordLoginUnavailable { apple: false },
                "This host has no VNC password login",
            ),
            (
                NetworkFeedStatus::PasswordLoginUnavailable { apple: true },
                "This Mac needs the Apple login",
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
    fn password_needed_uses_the_not_paired_orange() {
        // Plan E1/E2: the host wants a password this source has none of —
        // not a hard failure (nothing was refused), so the pill shares the
        // NotPaired "user must act" orange, not the red of a refusal.
        assert_eq!(
            network_status_color(&NetworkFeedStatus::PasswordNeeded),
            network_status_color(&NetworkFeedStatus::NotPaired {
                host: "10.0.0.9".to_string()
            })
        );
        assert_eq!(
            network_status_color(&NetworkFeedStatus::PasswordNeeded),
            Color32::from_rgb(255, 140, 60)
        );
        assert_ne!(
            network_status_color(&NetworkFeedStatus::PasswordNeeded),
            network_status_color(&NetworkFeedStatus::LoginRefused)
        );
    }

    #[test]
    fn password_request_text_uses_the_settings_key_hint() {
        // Plan E1/E2: the centred request says how to enter the password,
        // built from the settings key hint like `no_sources_text`.
        let overlay = Overlay::default();
        assert_eq!(
            overlay.password_request_text(),
            "This source needs a password \u{2014} press F12 to enter it"
        );
        let mut overlay = Overlay::default();
        overlay.set_settings_key_hint("Shift+F11");
        assert_eq!(
            overlay.password_request_text(),
            "This source needs a password \u{2014} press Shift+F11 to enter it"
        );
    }

    #[test]
    fn waiting_for_password_tracks_the_status() {
        // Plan E1/E2: the flag the window's E4 routing reads. Only the
        // PasswordNeeded status sets it — Streaming, a refusal or no
        // status at all leave it off.
        let mut overlay = Overlay::default();
        assert!(!overlay.waiting_for_password());
        overlay.set_network_status(Some(NetworkFeedStatus::PasswordNeeded));
        assert!(overlay.waiting_for_password());
        overlay.set_network_status(Some(NetworkFeedStatus::LoginRefused));
        assert!(!overlay.waiting_for_password());
        // Plan L4: the wrong-login-type states behave like a refusal here —
        // no password is going to fix them, so the request never shows.
        overlay.set_network_status(Some(NetworkFeedStatus::PasswordLoginUnavailable {
            apple: false,
        }));
        assert!(!overlay.waiting_for_password());
        overlay.set_network_status(Some(NetworkFeedStatus::Streaming));
        assert!(!overlay.waiting_for_password());
        overlay.set_network_status(None);
        assert!(!overlay.waiting_for_password());
    }

    // --- R3: the centred request must not shine through a modal ---------

    /// The control: with the password status and nothing else, the request
    /// IS drawn — so the hidden-below tests can't pass vacuously.
    #[test]
    fn password_request_drawn_while_waiting() {
        let mut overlay = Overlay::default();
        overlay.set_network_status(Some(NetworkFeedStatus::PasswordNeeded));
        assert!(
            joined(&rendered_texts(&overlay)).contains("This source needs a password"),
            "the centred request must show while the feed waits"
        );
    }

    #[test]
    fn password_request_hidden_while_blocked_by_higher_priority_ui() {
        // R3: the settings panel and welcome page paint over the overlay;
        // a centred request would shine through the translucent panel.
        // R5: the render output, not just the text. The centring priority
        // (no sources, then the capture problem, then the request) and the
        // status gate live in `render`; these assert the drawn output so a
        // change there cannot pass unnoticed.
        let blockers: [(&str, fn(&mut Overlay)); 4] = [
            ("modal_open", |o| o.set_modal_open(true)),
            ("error_overlay", |o| o.set_error_state(ErrorState::Disconnected)),
            ("capture_problem", |o| o.set_capture_problem(Some("No signal".to_string()))),
            ("no_sources", |o| o.set_no_sources(true)),
        ];
        for (msg, block) in blockers {
            let mut overlay = Overlay::default();
            overlay.set_network_status(Some(NetworkFeedStatus::PasswordNeeded));
            block(&mut overlay);
            let texts = rendered_texts(&overlay);
            assert!(
                !joined(&texts).contains("This source needs a password"),
                "{msg}: the request must not be drawn"
            );
        }
    }

    #[test]
    fn password_request_not_drawn_after_the_status_changes() {
        // Drawn while the feed waits …
        let mut overlay = Overlay::default();
        overlay.set_network_status(Some(NetworkFeedStatus::PasswordNeeded));
        assert!(joined(&rendered_texts(&overlay)).contains("This source needs a password"));
        // … gone once the status moves on — in either direction.
        overlay.set_network_status(Some(NetworkFeedStatus::Streaming));
        assert!(
            !joined(&rendered_texts(&overlay)).contains("This source needs a password"),
            "a streaming feed has nothing to ask for"
        );
        overlay.set_network_status(None);
        assert!(
            !joined(&rendered_texts(&overlay)).contains("This source needs a password"),
            "no status, no request"
        );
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
    fn message_status_table_display_and_colour() {
        // Story 11.1 task 6: a Message shows the driver's own text in the
        // corner, and its tone picks the pill colour — Waiting is the blue
        // of Connecting, NeedsUser the orange of PasswordNeeded, Failed
        // the red of LoginRefused.
        let text = "The machine needs a gateway login";
        let table: [(StatusTone, NetworkFeedStatus); 3] = [
            (StatusTone::Waiting, NetworkFeedStatus::Connecting),
            (StatusTone::NeedsUser, NetworkFeedStatus::PasswordNeeded),
            (StatusTone::Failed, NetworkFeedStatus::LoginRefused),
        ];
        for (tone, reference) in table {
            let message = NetworkFeedStatus::Message {
                text: text.to_string(),
                tone,
                request: None,
            };
            assert_eq!(message.display(), text, "{tone:?}");
            assert_eq!(
                network_status_color(&message),
                network_status_color(&reference),
                "{tone:?} must take the reference status's colour"
            );
        }
        // The three references are three different colours, so the table
        // above is not vacuous.
        assert_ne!(
            network_status_color(&NetworkFeedStatus::Connecting),
            network_status_color(&NetworkFeedStatus::PasswordNeeded)
        );
        assert_ne!(
            network_status_color(&NetworkFeedStatus::PasswordNeeded),
            network_status_color(&NetworkFeedStatus::LoginRefused)
        );
    }

    #[test]
    fn message_request_drawn_when_it_has_one() {
        // Story 11.1: a Message's `request` is drawn large in the middle,
        // like the password request — same position, font and rules — and
        // the corner line shows the driver's text as the pill.
        let mut overlay = Overlay::default();
        overlay.set_network_status(Some(NetworkFeedStatus::Message {
            text: "Gateway login needed".to_string(),
            tone: StatusTone::NeedsUser,
            request: Some("Enter your gateway login".to_string()),
        }));
        let texts = rendered_texts(&overlay);
        assert!(
            joined(&texts).contains("Enter your gateway login"),
            "the request must show in the middle: {texts:?}"
        );
        assert!(
            joined(&texts).contains("Gateway login needed"),
            "the corner pill must show the driver's text: {texts:?}"
        );
    }

    #[test]
    fn message_without_a_request_draws_none() {
        // Story 11.1: the centred panel belongs to the `request` — a
        // Message without one shows only its corner line, and a request
        // disappears with the status, like the password request does.
        let status = |request: Option<&str>| NetworkFeedStatus::Message {
            text: "Gateway login needed".to_string(),
            tone: StatusTone::NeedsUser,
            request: request.map(str::to_string),
        };
        let mut overlay = Overlay::default();
        // With a request the centre shows it …
        overlay.set_network_status(Some(status(Some("Enter your gateway login"))));
        assert!(joined(&rendered_texts(&overlay)).contains("Enter your gateway login"));
        // … without one the centre is empty again, and the corner line
        // stays.
        overlay.set_network_status(Some(status(None)));
        let texts = rendered_texts(&overlay);
        assert!(
            !joined(&texts).contains("Enter your gateway login"),
            "the old request must be gone with the status: {texts:?}"
        );
        assert!(
            joined(&texts).contains("Gateway login needed"),
            "the corner line stays: {texts:?}"
        );
    }

    #[test]
    fn kvm_and_network_pills_stack_without_overlap() {
        let mut overlay = Overlay::default();
        overlay.set_picture_shown(true); // the pills: a picture is behind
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

    /// Runs `overlay.render` headlessly on a 1280x720 screen and collects
    /// every circle shape (center, radius) — used to check the spinner dots.
    fn rendered_circles(overlay: &Overlay) -> Vec<(Pos2, f32)> {
        let ctx = crate::egui_look::new_context();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
            time: Some(0.0),
            ..Default::default()
        };
        let output = crate::egui_look::run_frame(&ctx, raw_input, |ctx| {
            overlay.render(ctx.ctx());
        });
        let mut circles = Vec::new();
        for clipped in &output.shapes {
            collect_circles(&clipped.shape, &mut circles);
        }
        circles
    }

    /// Walks the shape tree collecting circle shapes.
    fn collect_circles(shape: &Shape, out: &mut Vec<(Pos2, f32)>) {
        match shape {
            Shape::Circle(c) => out.push((c.center, c.radius)),
            Shape::Vec(shapes) => {
                for s in shapes {
                    collect_circles(s, out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn not_live_dim_alpha_boundaries() {
        let t0 = Instant::now();
        // No fade recorded: no dim.
        assert_eq!(not_live_dim_alpha(None, t0), 0.0);

        // Fade-in: 0 at the start, 0.5 at the midpoint, 1.0 at the end and
        // held afterwards (a not-live → not-live change keeps it at full).
        let fade_in = DimFade { start: t0, fading_in: true };
        assert_eq!(not_live_dim_alpha(Some(fade_in), t0), 0.0);
        let mid = not_live_dim_alpha(Some(fade_in), t0 + Duration::from_millis(DIM_FADE_IN_MS / 2));
        assert!((mid - 0.5).abs() < 1e-6, "mid fade-in {mid}");
        assert_eq!(
            not_live_dim_alpha(Some(fade_in), t0 + Duration::from_millis(DIM_FADE_IN_MS)),
            1.0
        );
        assert_eq!(
            not_live_dim_alpha(Some(fade_in), t0 + Duration::from_millis(DIM_FADE_IN_MS * 4)),
            1.0
        );

        // Fade-out: 1.0 at the start, 0.5 at the midpoint, 0.0 at the end
        // and held afterwards.
        let fade_out = DimFade { start: t0, fading_in: false };
        assert_eq!(not_live_dim_alpha(Some(fade_out), t0), 1.0);
        let mid = not_live_dim_alpha(Some(fade_out), t0 + Duration::from_millis(DIM_FADE_OUT_MS / 2));
        assert!((mid - 0.5).abs() < 1e-6, "mid fade-out {mid}");
        assert_eq!(
            not_live_dim_alpha(Some(fade_out), t0 + Duration::from_millis(DIM_FADE_OUT_MS)),
            0.0
        );
        assert_eq!(
            not_live_dim_alpha(Some(fade_out), t0 + Duration::from_millis(DIM_FADE_OUT_MS * 4)),
            0.0
        );
    }

    #[test]
    fn pill_entrance_alpha_boundaries() {
        let t0 = Instant::now();
        // Pill hidden: no entrance.
        assert_eq!(pill_entrance_alpha(None, t0), 0.0);
        let since = Some(t0);
        assert_eq!(pill_entrance_alpha(since, t0), 0.0);
        let mid = pill_entrance_alpha(since, t0 + Duration::from_millis(PILL_ENTRANCE_MS / 2));
        assert!((mid - 0.5).abs() < 1e-6, "mid entrance {mid}");
        assert_eq!(pill_entrance_alpha(since, t0 + Duration::from_millis(PILL_ENTRANCE_MS)), 1.0);
        assert_eq!(
            pill_entrance_alpha(since, t0 + Duration::from_millis(PILL_ENTRANCE_MS * 3)),
            1.0
        );
    }

    #[test]
    fn set_network_status_drives_dim_fade() {
        let mut overlay = Overlay::default();
        assert!(!overlay.needs_repaint(), "a default overlay must not force repaints");

        // Live → not live: the dim fade-in and the pill entrance start.
        overlay.set_network_status(Some(NetworkFeedStatus::Connecting));
        assert!(overlay.needs_repaint(), "dim fade-in + pill entrance + spinner must drive repaints");

        // Not-live → not-live: no re-entry; the spinner keeps frames coming.
        overlay.set_network_status(Some(NetworkFeedStatus::Reconnecting { attempt: 1, retry_in_secs: 3 }));
        assert!(overlay.needs_repaint(), "the spinner must keep repaints coming");

        // Backdated: dim and entrance are settled, but the spinner still
        // rotates, so repaints continue.
        overlay.backdate_network_animations(Duration::from_secs(2));
        assert!(overlay.needs_repaint(), "spinner visible → still repainting");
        assert_eq!(not_live_dim_alpha(overlay.dim_fade, Instant::now()), 1.0);

        // Live again: the dim fades out (repaints while running), then the
        // overlay goes completely static.
        overlay.set_network_status(Some(NetworkFeedStatus::Streaming));
        assert!(overlay.needs_repaint(), "the dim fade-out must drive repaints");
        overlay.backdate_network_animations(Duration::from_millis(DIM_FADE_OUT_MS + 100));
        assert!(!overlay.needs_repaint(), "a settled live state must not burn frames");
        assert_eq!(not_live_dim_alpha(overlay.dim_fade, Instant::now()), 0.0);
    }

    // --- T5e: a lost picture is dimmed until the next picture ---

    /// Renders `overlay` at 1920x1080 and counts the full-screen not-live dim
    /// rectangles. The dim is the only shape painted with [`NOT_LIVE_DIM`].
    fn dim_rect_count(overlay: &Overlay) -> usize {
        let ctx = crate::egui_look::new_context();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0))),
            time: Some(0.0),
            ..Default::default()
        };
        let out = crate::egui_look::run_frame(&ctx, raw, |ui| {
            overlay.render(ui.ctx());
        });
        fn count(shape: &Shape) -> usize {
            match shape {
                Shape::Vec(list) => list.iter().map(count).sum(),
                s => usize::from(matches!(s, Shape::Rect(r) if r.fill == NOT_LIVE_DIM)),
            }
        }
        out.shapes.iter().map(|c| count(&c.shape)).sum()
    }

    #[test]
    fn picture_stopped_dims_exactly_once() {
        let mut overlay = Overlay::default();
        assert_eq!(dim_rect_count(&overlay), 0, "no dim before the picture stops");
        overlay.set_picture_stopped(true);
        assert_eq!(dim_rect_count(&overlay), 1, "a stopped picture is dimmed exactly once");
    }

    #[test]
    fn picture_stopped_dim_is_not_doubled_by_the_network_dim() {
        let mut overlay = Overlay::default();
        overlay.set_network_status(Some(NetworkFeedStatus::Connecting));
        // Settle the network dim so both dims would be at full strength.
        overlay.backdate_network_animations(Duration::from_secs(1));
        overlay.set_picture_stopped(true);
        assert_eq!(
            dim_rect_count(&overlay),
            1,
            "the stopped dim and the network dim must be one rectangle, never darker than one dim"
        );
    }

    /// Renders `overlay` at 1920x1080 and returns how many full-screen dim
    /// rectangles of any strength it paints, and whether the red error border
    /// is drawn. A dim is a filled rectangle covering the whole viewport; the
    /// red border is the only stroke painted with [`COLOR_ERROR`].
    fn error_dims_and_border(overlay: &Overlay) -> (usize, bool) {
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0));
        let ctx = crate::egui_look::new_context();
        let raw = egui::RawInput {
            screen_rect: Some(viewport),
            time: Some(0.0),
            ..Default::default()
        };
        let out = crate::egui_look::run_frame(&ctx, raw, |ui| {
            overlay.render(ui.ctx());
        });
        fn covers(rect: Rect, viewport: Rect) -> bool {
            let d_min = rect.min - viewport.min;
            let d_max = rect.max - viewport.max;
            d_min.x.abs() < 0.5
                && d_min.y.abs() < 0.5
                && d_max.x.abs() < 0.5
                && d_max.y.abs() < 0.5
        }
        fn scan(shape: &Shape, viewport: Rect) -> (usize, bool) {
            match shape {
                Shape::Vec(list) => {
                    list.iter().fold((0, false), |acc, s| {
                        let (dims, border) = scan(s, viewport);
                        (acc.0 + dims, acc.1 || border)
                    })
                }
                Shape::Rect(r) => (
                    usize::from(r.fill.a() > 0 && covers(r.rect, viewport)),
                    r.stroke.color == COLOR_ERROR,
                ),
                _ => (0, false),
            }
        }
        out.shapes
            .iter()
            .map(|c| scan(&c.shape, viewport))
            .fold((0, false), |acc, s| (acc.0 + s.0, acc.1 || s.1))
    }

    /// A11: the error's own dim is not painted over a stopped picture — the
    /// stopped picture is already dimmed. The red border stays. Without the
    /// stopped picture the error paints its own dim.
    #[test]
    fn the_error_dim_is_not_painted_over_a_stopped_picture() {
        let mut overlay = Overlay::default();
        overlay.set_error_state(ErrorState::Disconnected);
        overlay.set_picture_stopped(true);
        let (dims, border) = error_dims_and_border(&overlay);
        assert_eq!(
            dims, 1,
            "a stopped picture is already dimmed: exactly one full-screen dim of any strength"
        );
        assert!(border, "the red border is still there");

        let mut overlay = Overlay::default();
        overlay.set_error_state(ErrorState::Disconnected);
        let (dims, border) = error_dims_and_border(&overlay);
        assert_eq!(dims, 1, "without a stopped picture the error's own dim is painted");
        assert!(border);
    }

    #[test]
    fn picture_stopped_clears_the_dim() {
        let mut overlay = Overlay::default();
        overlay.set_picture_stopped(true);
        assert_eq!(dim_rect_count(&overlay), 1);
        overlay.set_picture_stopped(false);
        assert_eq!(dim_rect_count(&overlay), 0, "the next picture removes the dim");
    }

    #[test]
    fn picture_stopped_does_not_force_repaints_or_redundant_generations() {
        let mut overlay = Overlay::default();
        assert!(!overlay.needs_repaint());
        let generation = overlay.state_generation;
        overlay.set_picture_stopped(true);
        assert!(!overlay.needs_repaint(), "the dim has no fade: it must not drive repaints");
        assert!(overlay.state_generation > generation, "a change must bump the generation");
        let generation = overlay.state_generation;
        overlay.set_picture_stopped(true);
        assert_eq!(overlay.state_generation, generation, "the same value must not bump it");
    }

    #[test]
    fn static_error_state_settles_without_repaints() {
        let mut overlay = Overlay::default();
        overlay.set_network_status(Some(NetworkFeedStatus::HostUnreachable));
        assert!(overlay.needs_repaint(), "dim fade-in + pill entrance drive repaints");
        // Error states show no spinner: once the entrance and the dim fade
        // are done, nothing animates and no frames are requested.
        overlay.backdate_network_animations(Duration::from_secs(2));
        assert!(!overlay.spinner_visible());
        assert!(!overlay.needs_repaint(), "a settled error state must not burn frames");
        assert_eq!(not_live_dim_alpha(overlay.dim_fade, Instant::now()), 1.0);
    }

    #[test]
    fn pill_entrance_restarts_after_going_live() {
        let mut overlay = Overlay::default();
        overlay.set_network_status(Some(NetworkFeedStatus::Connecting));
        let first = overlay.network_pill_since;
        assert!(first.is_some());
        overlay.set_network_status(Some(NetworkFeedStatus::Streaming));
        assert_eq!(overlay.network_pill_since, None, "a hidden pill has no entrance timestamp");
        overlay.set_network_status(Some(NetworkFeedStatus::Connecting));
        let second = overlay.network_pill_since;
        assert!(second.is_some());
        assert!(second > first, "a new appearance must animate in again");
    }

    #[test]
    fn spice_statuses_colour_and_spinner() {
        // Story 10: the three park states read the LoginRefused red — the
        // user must act; NoPicture shares the Connecting blue, because the
        // session is kept. None of the four shows a spinner.
        for status in [
            NetworkFeedStatus::CertificateNotTrusted,
            NetworkFeedStatus::EncryptionRequired,
            NetworkFeedStatus::ScreenBusy,
        ] {
            assert_eq!(
                network_status_color(&status),
                network_status_color(&NetworkFeedStatus::LoginRefused),
                "{status:?} must be the LoginRefused red"
            );
        }
        assert_eq!(
            network_status_color(&NetworkFeedStatus::NoPicture),
            network_status_color(&NetworkFeedStatus::Connecting),
            "NoPicture must be the Connecting blue"
        );

        for status in [
            NetworkFeedStatus::CertificateNotTrusted,
            NetworkFeedStatus::EncryptionRequired,
            NetworkFeedStatus::ScreenBusy,
            NetworkFeedStatus::NoPicture,
        ] {
            let label = format!("{status:?}");
            let mut overlay = Overlay::default();
            overlay.set_network_status(Some(status));
            overlay.backdate_network_animations(Duration::from_millis(PILL_ENTRANCE_MS + 10));
            assert!(!overlay.spinner_visible(), "{label} must not spin");
            assert!(
                rendered_circles(&overlay).is_empty(),
                "{label} must not draw a spinner"
            );
        }
    }

    #[test]
    fn incus_statuses_colour() {
        for (status, like) in [
            (NetworkFeedStatus::VmStopped, NetworkFeedStatus::NoPicture),
            (NetworkFeedStatus::VmPaused, NetworkFeedStatus::NoPicture),
            (NetworkFeedStatus::ConsoleInUse, NetworkFeedStatus::NoPicture),
            (NetworkFeedStatus::ConsoleKeepsClosing, NetworkFeedStatus::ScreenBusy),
            (NetworkFeedStatus::VmNotFound, NetworkFeedStatus::ScreenBusy),
            (NetworkFeedStatus::IncusRefused, NetworkFeedStatus::ScreenBusy),
        ] {
            assert_eq!(
                network_status_color(&status),
                network_status_color(&like),
                "{status:?}"
            );
        }
    }

    #[test]
    fn connecting_renders_spinner_circles_but_errors_do_not() {
        let mut connecting = Overlay::default();
        connecting.set_network_status(Some(NetworkFeedStatus::Connecting));
        connecting.backdate_network_animations(Duration::from_millis(PILL_ENTRANCE_MS + 10));
        let circles = rendered_circles(&connecting);
        assert_eq!(circles.len(), SPINNER_DOTS, "the spinner ring dots are missing: {circles:?}");

        let mut error = Overlay::default();
        error.set_network_status(Some(NetworkFeedStatus::HostUnreachable));
        error.backdate_network_animations(Duration::from_millis(PILL_ENTRANCE_MS + 10));
        assert!(
            rendered_circles(&error).is_empty(),
            "error states must not draw a spinner"
        );
    }

    /// Like [`rendered_bar`] at any size.
    fn rendered_bar_at(overlay: &Overlay, w: f32, h: f32) -> (BarHits, Vec<(String, Pos2, Vec2)>) {
        let ctx = crate::egui_look::new_context();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h))),
            time: Some(0.0),
            ..Default::default()
        };
        let mut hits = BarHits::default();
        let output = crate::egui_look::run_frame(&ctx, raw, |ui| hits = overlay.render(ui.ctx()));
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_shape(&clipped.shape, &mut texts);
        }
        (hits, texts)
    }

    fn controllable_bar() -> Overlay {
        let mut overlay = gamestream_bar();
        overlay.set_control(true, KvmGesture::HoldRightCtrl, 1.0);
        overlay.show_osd();
        overlay
    }

    /// The drawn text's rectangle must lie inside the button's area.
    fn assert_label_in(texts: &[(String, Pos2, Vec2)], label: &str, hit: Option<Rect>) {
        let (_, pos, size) = texts.iter().find(|(t, _, _)| t == label).unwrap_or_else(|| panic!("no {label}"));
        let hit = hit.unwrap_or_else(|| panic!("no area for {label}"));
        assert!(hit.contains_rect(Rect::from_min_size(*pos, *size)), "{label}: {hit:?}");
    }

    #[test]
    fn gesture_words_name_every_gesture_and_time() {
        use KvmGesture::*;
        assert_eq!(gesture_words(HoldRightCtrl, Some(1.0)), "hold Right Ctrl for 1 s");
        assert_eq!(gesture_words(HoldRightCtrl, Some(1.5)), "hold Right Ctrl for 1.5 s");
        assert_eq!(gesture_words(HoldMouseButtons, Some(0.3)), "hold both mouse buttons for 0.3 s");
        assert_eq!(gesture_words(TripleRightCtrl, Some(2.0)), "press Right Ctrl 3 times");
        assert_eq!(gesture_words(HoldRightCtrl, None), "hold Right Ctrl");
        assert_eq!(gesture_words(HoldMouseButtons, None), "hold both buttons");
        assert_eq!(gesture_words(TripleRightCtrl, None), "3× Right Ctrl");
    }

    #[test]
    fn bar_buttons_keep_their_order_and_areas_when_wide_and_narrow() {
        let overlay = controllable_bar();
        for (w, h) in [(1920.0, 1080.0), (800.0, 600.0), (650.0, 600.0)] {
            let (hits, texts) = rendered_bar_at(&overlay, w, h);
            let areas = [hits.feeds, hits.control, hits.apps, hits.settings, hits.fullscreen, hits.quit];
            for pair in areas.windows(2) {
                let (a, b) = (pair[0].expect("left area"), pair[1].expect("right area"));
                assert!(a.max.x <= b.min.x, "{w}: {a:?} overlaps {b:?}");
            }
            assert_eq!(hits.quit.map(|r| r.max.x), Some(w));
            assert_label_in(&texts, "my-server", hits.feeds);
            assert_label_in(&texts, "Control", hits.control);
            assert_label_in(&texts, "Apps", hits.apps);
            assert_label_in(&texts, "Settings", hits.settings);
            assert_label_in(&texts, "Full screen", hits.fullscreen);
            assert_label_in(&texts, "Quit", hits.quit);
            let hint = texts.iter().any(|(t, _, _)| t == "hold Right Ctrl");
            if w != 800.0 {
                assert_eq!(hint, w > 800.0, "{w}: the hints go first in a narrow bar");
            }
        }
    }

    #[test]
    fn a_very_narrow_bar_keeps_quit_control_and_the_feed_name() {
        let (hits, texts) = rendered_bar_at(&controllable_bar(), 400.0, 600.0);
        assert!(hits.settings.is_none() && hits.apps.is_none() && hits.fullscreen.is_none(), "{hits:?}");
        assert_label_in(&texts, "Control", hits.control);
        assert_label_in(&texts, "Quit", hits.quit);
        assert_label_in(&texts, "my-server", hits.feeds);
    }

    #[test]
    fn view_only_source_has_no_control_button() {
        let mut overlay = controllable_bar();
        overlay.set_control(false, KvmGesture::HoldRightCtrl, 1.0);
        let (hits, texts) = rendered_bar(&overlay);
        assert!(hits.control.is_none() && hits.quit.is_some());
        assert!(!texts.iter().any(|(t, _, _)| t == "Control"));
    }

    #[test]
    fn control_texts_follow_the_gesture() {
        let mut overlay = controllable_bar();
        overlay.show_toggle_indicator(true);
        let (_, texts) = rendered_bar(&overlay);
        assert!(joined(&texts).contains("Control on — hold Right Ctrl for 1 s to stop"));
        let generation = overlay.state_generation;
        overlay.set_control(true, KvmGesture::HoldRightCtrl, 1.0);
        assert_eq!(overlay.state_generation, generation, "no change, no redraw");
        overlay.set_control(true, KvmGesture::TripleRightCtrl, 1.0);
        assert!(overlay.state_generation > generation);
        let (_, texts) = rendered_bar(&overlay);
        assert!(joined(&texts).contains("Control on — press Right Ctrl 3 times to stop"));
        assert!(joined(&texts).contains("3× Right Ctrl"));
    }

    #[test]
    fn empty_part_of_the_bar_excludes_buttons_and_the_feed_name() {
        let (hits, _) = rendered_bar(&controllable_bar());
        let feeds = hits.feeds.expect("feeds");
        let control = hits.control.expect("control");
        assert!(hits.is_empty_part(Pos2::new((feeds.max.x + control.min.x) / 2.0, 30.0)));
        for r in [hits.feeds, hits.apps, hits.settings, hits.control, hits.fullscreen, hits.quit] {
            assert!(!hits.is_empty_part(r.expect("drawn").center()));
        }
        assert!(!hits.is_empty_part(Pos2::new(900.0, 100.0)), "below the bar");
        assert!(!BarHits::default().is_empty_part(Pos2::new(900.0, 30.0)), "hidden bar");
    }

    #[test]
    fn fullscreen_hint_follows_the_key_and_can_be_empty() {
        let mut overlay = controllable_bar();
        overlay.set_fullscreen_key_hint("Shift+F11");
        let (_, texts) = rendered_bar(&overlay);
        assert!(joined(&texts).contains("Shift+F11"));
        overlay.set_fullscreen_key_hint("");
        let (hits, texts) = rendered_bar(&overlay);
        assert!(hits.fullscreen.is_some() && !joined(&texts).contains("Shift+F11"));
    }

    fn source_notice_text(overlay: &Overlay) -> Option<(String, Pos2, Vec2)> {
        let (_, texts) = rendered_bar(overlay);
        texts.into_iter().find(|(t, _, _)| t == "View only" || t.ends_with("to control"))
    }

    #[test]
    fn source_notice_says_what_the_source_allows() {
        assert_eq!(start_text(KvmGesture::HoldRightCtrl, 1.0), "Hold Right Ctrl for 1 s to control");
        assert_eq!(start_text(KvmGesture::HoldMouseButtons, 0.5), "Hold both mouse buttons for 0.5 s to control");
        assert_eq!(start_text(KvmGesture::TripleRightCtrl, 1.0), "Press Right Ctrl 3 times to control");

        let mut overlay = Overlay::default();
        overlay.set_control(true, KvmGesture::HoldRightCtrl, 1.0);
        overlay.show_source_notice();
        overlay.update_source_notice(false, Instant::now());
        let (text, pos, size) = source_notice_text(&overlay).expect("drawn");
        assert_eq!(text, "Hold Right Ctrl for 1 s to control");
        // Bottom right, clear of the pulse dot.
        assert!(pos.x > 960.0 && pos.x + size.x < 1920.0);
        assert!(pos.y + size.y < 1080.0 - PULSE_INSET - PULSE_RADIUS && pos.y > 900.0, "{pos:?}");

        overlay.set_control(false, KvmGesture::HoldRightCtrl, 1.0);
        assert_eq!(source_notice_text(&overlay).expect("drawn").0, "View only");
    }

    #[test]
    fn source_notice_expires_after_two_seconds_without_video() {
        let mut overlay = Overlay::default();
        let generation = overlay.state_generation;
        overlay.show_source_notice();
        assert!(overlay.state_generation > generation, "asks for a redraw");
        let start = Instant::now();
        overlay.update_source_notice(false, start);
        assert!(overlay.needs_repaint());
        assert_eq!(overlay.source_notice_alpha(start + Duration::from_millis(1000)), 1.0);
        assert!(overlay.source_notice_alpha(start + Duration::from_millis(1990)) > 0.0);
        let end = start + Duration::from_millis(SOURCE_NOTICE_MS);
        assert_eq!(overlay.source_notice_alpha(end), 0.0);
        overlay.update_source_notice(false, end);
        assert_eq!(overlay.source_notice, None);
        assert!(!overlay.needs_repaint());
    }

    #[test]
    fn source_notice_waits_for_messages_and_ends_with_control() {
        type Set = fn(&mut Overlay, bool);
        let blockers: [(&str, Set); 6] = [
            ("connecting", |o, on| o.set_network_status(on.then_some(NetworkFeedStatus::Connecting))),
            ("password", |o, on| o.set_network_status(on.then_some(NetworkFeedStatus::PasswordNeeded))),
            ("problem", |o, on| o.set_capture_problem(on.then(|| "Can't open".to_string()))),
            ("error", |o, on| o.set_error_state(if on { ErrorState::Disconnected } else { ErrorState::None })),
            ("kvm pill", |o, on| o.set_kvm_connection_status(if on { "Disconnected" } else { "Connected" }.to_string())),
            ("panel", |o, on| o.set_modal_open(on)),
        ];
        for (name, set) in blockers {
            let mut overlay = Overlay::default();
            overlay.show_source_notice();
            overlay.update_source_notice(false, Instant::now());
            set(&mut overlay, true);
            assert!(source_notice_text(&overlay).is_none(), "{name}: gives way at once");
            overlay.update_source_notice(false, Instant::now());
            set(&mut overlay, false);
            overlay.update_source_notice(false, Instant::now() + Duration::from_secs(60));
            assert!(source_notice_text(&overlay).is_some(), "{name}: has its full time afterwards");
        }

        let mut overlay = Overlay::default();
        overlay.show_source_notice();
        overlay.update_source_notice(true, Instant::now());
        assert!(source_notice_text(&overlay).is_none());
        overlay.update_source_notice(false, Instant::now());
        assert!(source_notice_text(&overlay).is_none(), "does not come back after control");
    }
}

#[cfg(test)]
#[path = "cat_overlay_tests.rs"]
mod cat_tests;
