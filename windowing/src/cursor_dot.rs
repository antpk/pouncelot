//! Fading dot drawn at the pointer position while the system cursor is hidden.
//!
//! Pouncelot hides the OS cursor 500 ms after the pointer leaves an edge zone
//! (see `WindowManager::update_cursor_visibility`), which leaves the user with
//! no pointer feedback while moving across the video picture. When the cursor
//! is hidden, the window paints a small white dot with a dark outline at the
//! last known pointer position: fully opaque while the mouse moves and for a
//! short hold afterwards, then a linear fade out. No allocation on the paint
//! path — a single `Painter::circle` shape per frame.

use std::time::{Duration, Instant};

/// How long the dot stays fully opaque after the last mouse motion.
pub const HOLD: Duration = Duration::from_millis(700);
/// Length of the linear fade from fully opaque to invisible after [`HOLD`].
pub const FADE: Duration = Duration::from_millis(300);

/// Dot radius in physical pixels at 1× scale; divided by the window scale
/// factor when painting so the dot keeps the same on-screen size on HiDPI.
const RADIUS_PX: f32 = 3.0;
/// Radius multiplier while KVM forwarding is active: the target draws its own
/// cursor there, so the dot only marks where the pointer is.
const KVM_RADIUS_FACTOR: f32 = 0.5;
/// Outline width in physical pixels at 1× scale (same scale conversion).
const STROKE_PX: f32 = 1.0;
/// Outline base opacity (dark ring), scaled by the fade alpha when painting.
const OUTLINE_ALPHA: f32 = 200.0;

/// Whether the dot should be shown right now — pure decision, unit-testable.
///
/// The dot is a stand-in for the system cursor: it only shows while the system
/// cursor is hidden, so it never doubles the real pointer. `enabled` is the
/// master config switch (`input.cursor_dot`); while KVM input forwarding is
/// active the `cursor_dot_in_kvm` switch decides instead, because there the
/// real cursor drives the target desktop and hiding it is expected.
pub fn should_show(
    enabled: bool,
    enabled_in_kvm: bool,
    kvm_active: bool,
    system_cursor_visible: bool,
) -> bool {
    if !enabled {
        return false;
    }
    if kvm_active && !enabled_in_kvm {
        return false;
    }
    // Only while the system cursor is hidden, in both modes: where the real
    // cursor shows (edge zones, top bar, open lists) a dot would double it.
    !system_cursor_visible
}

/// Dot radius in physical pixels at 1× scale: half size while KVM is active.
pub fn radius_px(in_kvm: bool) -> f32 {
    if in_kvm {
        RADIUS_PX * KVM_RADIUS_FACTOR
    } else {
        RADIUS_PX
    }
}

/// Animation state of the pointer dot.
///
/// `on_motion` is called from the `CursorMoved` event; `alpha`/`is_animating`
/// drive the redraw scheduler and `paint` draws the dot. Pure timing logic —
/// unit-testable without a window.
#[derive(Debug, Clone)]
pub struct CursorDot {
    /// Timestamp of the most recent mouse motion, if any yet.
    last_motion: Option<Instant>,
    /// Master switch from the config (`input.cursor_dot`). When false the dot
    /// never animates or paints, regardless of motion.
    pub enabled: bool,
    /// Config switch `input.cursor_dot_in_kvm`: show the dot while KVM input
    /// forwarding is active (the real cursor then drives the target desktop).
    pub enabled_in_kvm: bool,
}

impl Default for CursorDot {
    fn default() -> Self {
        Self { last_motion: None, enabled: true, enabled_in_kvm: true }
    }
}

impl CursorDot {
    pub fn new(enabled: bool, enabled_in_kvm: bool) -> Self {
        Self { last_motion: None, enabled, enabled_in_kvm }
    }

    /// Record a mouse motion at `now` (restarts the hold-then-fade timeline).
    pub fn on_motion(&mut self, now: Instant) {
        self.last_motion = Some(now);
    }

    /// Opacity in `0.0..=1.0` at `now`: 1.0 while moving and for [`HOLD`]
    /// after the last motion, then a linear fade to 0.0 over [`FADE`].
    /// Always 0.0 when disabled or when no motion has been seen yet.
    /// `in_kvm` selects the KVM gate via [`should_show`] so the alpha always
    /// agrees with the visibility decision (a gated-off dot must not fade).
    pub fn alpha_at(&self, now: Instant, in_kvm: bool) -> f32 {
        if !should_show(self.enabled, self.enabled_in_kvm, in_kvm, false) {
            return 0.0;
        }
        let Some(last) = self.last_motion else {
            return 0.0;
        };
        // saturating: a `now` before the recorded motion (should not happen on
        // the monotonic clock) must not panic — treat it as zero elapsed.
        let elapsed = now.saturating_duration_since(last);
        if elapsed <= HOLD {
            1.0
        } else if elapsed <= HOLD + FADE {
            let fade_progress = (elapsed - HOLD).as_secs_f32() / FADE.as_secs_f32();
            (1.0 - fade_progress).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// Whether the dot is currently visible or fading — the redraw scheduler
    /// keeps frames coming while this is true (and needs one final frame
    /// after the last true to clear the dot). `in_kvm` applies the same KVM
    /// gate as [`alpha_at`].
    pub fn is_animating(&self, now: Instant, in_kvm: bool) -> bool {
        self.alpha_at(now, in_kvm) > 0.0
    }

    /// Paint the dot: filled white circle of [`radius_px`] (at 1× scale) with a
    /// 1 px dark outline, both multiplied by the fade alpha. `pos_points` is
    /// the pointer position in egui points; `scale` is the window scale factor
    /// (physical pixels per point) used to keep the on-screen size constant.
    /// Allocation-free: one `Painter::circle` shape.
    pub fn paint(
        &self,
        painter: &egui::Painter,
        pos_points: egui::Pos2,
        scale: f32,
        now: Instant,
        in_kvm: bool,
    ) {
        let alpha = self.alpha_at(now, in_kvm);
        if alpha <= 0.0 {
            return;
        }
        // Guard against a nonsense scale factor rather than dividing by zero.
        let scale = if scale > 0.0 { scale } else { 1.0 };
        let fill = egui::Color32::from_white_alpha((255.0 * alpha).round() as u8);
        let outline = egui::Color32::from_black_alpha((OUTLINE_ALPHA * alpha).round() as u8);
        painter.circle(
            pos_points,
            radius_px(in_kvm) / scale,
            fill,
            egui::Stroke::new(STROKE_PX / scale, outline),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_show_master_switch_off_never_shows() {
        for kvm in [false, true] {
            for cursor_visible in [false, true] {
                assert!(!should_show(false, true, kvm, cursor_visible));
                assert!(!should_show(false, false, kvm, cursor_visible));
            }
        }
    }

    #[test]
    fn should_show_non_kvm_only_when_cursor_hidden() {
        assert!(should_show(true, true, false, false));
        assert!(!should_show(true, true, false, true));
        // The KVM switch is irrelevant while KVM is off.
        assert!(should_show(true, false, false, false));
        assert!(!should_show(true, false, false, true));
    }

    #[test]
    fn kvm_dot_is_half_size() {
        assert_eq!(radius_px(false), RADIUS_PX);
        assert_eq!(radius_px(true), RADIUS_PX / 2.0);
    }

    #[test]
    fn should_show_kvm_uses_kvm_switch() {
        // With KVM active the dot needs cursor_dot_in_kvm, and still never
        // doubles a visible system cursor (e.g. in an edge zone).
        assert!(should_show(true, true, true, false));
        assert!(!should_show(true, true, true, true));
        assert!(!should_show(true, false, true, false));
        assert!(!should_show(true, false, true, true));
    }

    /// Deterministic dot whose last motion was at `t0`.
    fn dot_moved_at(t0: Instant, enabled: bool) -> CursorDot {
        let mut dot = CursorDot::new(enabled, true);
        dot.on_motion(t0);
        dot
    }

    #[test]
    fn alpha_is_one_at_zero_ms() {
        let t0 = Instant::now();
        let dot = dot_moved_at(t0, true);
        // in_kvm=false, cursor hidden: should_show → true, so alpha follows the fade.
        assert_eq!(dot.alpha_at(t0, false), 1.0);
        assert!(dot.is_animating(t0, false));
    }

    #[test]
    fn alpha_is_one_at_hold_boundary() {
        let t0 = Instant::now();
        let dot = dot_moved_at(t0, true);
        // Exactly at the end of the hold: still fully opaque.
        let hold_end = t0.checked_add(HOLD).expect("t0 + 700 ms must not overflow");
        assert_eq!(dot.alpha_at(hold_end, false), 1.0);
        assert!(dot.is_animating(hold_end, false));
    }

    #[test]
    fn alpha_fades_linearly_during_fade() {
        let t0 = Instant::now();
        let dot = dot_moved_at(t0, true);
        // 850 ms = 150 ms into the 300 ms fade → exactly half.
        let mid = t0.checked_add(Duration::from_millis(850)).expect("no overflow");
        let alpha = dot.alpha_at(mid, false);
        assert!((alpha - 0.5).abs() < 1e-6, "expected ~0.5 at 850 ms, got {alpha}");
        assert!(dot.is_animating(mid, false));
    }

    #[test]
    fn alpha_is_zero_at_and_after_fade_end() {
        let t0 = Instant::now();
        let dot = dot_moved_at(t0, true);
        let end = t0.checked_add(HOLD + FADE).expect("no overflow");
        assert_eq!(dot.alpha_at(end, false), 0.0);
        assert!(!dot.is_animating(end, false));
        let way_past = t0.checked_add(Duration::from_secs(5)).expect("no overflow");
        assert_eq!(dot.alpha_at(way_past, false), 0.0);
        assert!(!dot.is_animating(way_past, false));
    }

    #[test]
    fn disabled_dot_never_shows() {
        let t0 = Instant::now();
        let dot = dot_moved_at(t0, false);
        assert_eq!(dot.alpha_at(t0, false), 0.0);
        assert!(!dot.is_animating(t0, false));
        // Even long after motion it stays at zero.
        let later = t0.checked_add(Duration::from_millis(100)).expect("no overflow");
        assert_eq!(dot.alpha_at(later, false), 0.0);
    }

    #[test]
    fn kvm_gate_zeroes_alpha_even_while_moving() {
        let t0 = Instant::now();
        let mut dot = CursorDot::new(true, false);
        dot.on_motion(t0);
        // Master switch on, but KVM is active with cursor_dot_in_kvm off.
        assert_eq!(dot.alpha_at(t0, true), 0.0);
        assert!(!dot.is_animating(t0, true));
        // Same dot with the KVM switch on: full opacity, fade as usual.
        let mut kvm_dot = CursorDot::new(true, true);
        kvm_dot.on_motion(t0);
        assert_eq!(kvm_dot.alpha_at(t0, true), 1.0);
    }

    #[test]
    fn no_motion_means_no_dot() {
        let dot = CursorDot::new(true, true);
        let now = Instant::now();
        assert_eq!(dot.alpha_at(now, false), 0.0);
        assert!(!dot.is_animating(now, false));
    }

    #[test]
    fn on_motion_restarts_the_timeline() {
        let t0 = Instant::now();
        let mut dot = dot_moved_at(t0, true);
        // Well into the fade...
        let fading = t0.checked_add(Duration::from_millis(900)).expect("no overflow");
        assert!(dot.alpha_at(fading, false) < 1.0);
        // ...a fresh motion restores full opacity.
        dot.on_motion(fading);
        assert_eq!(dot.alpha_at(fading, false), 1.0);
    }
}