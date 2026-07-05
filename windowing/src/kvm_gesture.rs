//! Triple-Ctrl gesture detection for KVM toggle control.
//!
//! Detects three separate Ctrl key-down events within a configurable time window,
//! then toggles the KVM forwarding state (passive ↔ active).
//!
//! Both LeftCtrl and RightCtrl count toward the gesture. Auto-repeat events
//! are ignored — only distinct key-down presses advance the counter.

use std::time::{Duration, Instant};

use log::debug;

/// The current KVM toggle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvmState {
    /// CH9329 connected but no input forwarded (default).
    Passive,
    /// Input forwarding is active — keystrokes/mouse are sent to the target.
    Active,
}

impl Default for KvmState {
    fn default() -> Self { KvmState::Passive }
}

/// Triple-Ctrl gesture detector.
///
/// Tracks a sequence of Ctrl key-presses and toggles KVM state when
/// three presses occur within the configured time window.
pub struct CtrlGestureDetector {
    /// When the first Ctrl press of the current sequence started.
    sequence_start: Option<Instant>,
    /// Number of Ctrl presses so far in the current sequence (0-2).
    /// 0 means no active sequence.
    press_count: u8,
    /// Maximum time window for the gesture (default: 1.0 seconds).
    window_duration: Duration,
}

impl CtrlGestureDetector {
    /// Create a new gesture detector with the given time window.
    pub fn new(window_duration: Duration) -> Self {
        Self {
            sequence_start: None,
            press_count: 0,
            window_duration,
        }
    }

    /// Update the time window for gesture detection.
    pub fn set_window_duration(&mut self, duration: Duration) {
        self.window_duration = duration;
    }

    /// Process a Ctrl key-press event. Returns the new KVM state if the gesture
    /// completed (three presses within the time window), or `None` otherwise.
    ///
    /// - Returns `Some(KvmState::Active)` when toggled from passive to active.
    /// - Returns `Some(KvmState::Passive)` when toggled from active to passive.
    /// - Returns `None` when continuing to wait for more Ctrl presses or after
    ///   a window expiry reset.
    pub fn on_ctrl_press(&mut self, current_state: KvmState) -> Option<KvmState> {
        let now = Instant::now();

        match self.sequence_start {
            None => {
                // First press of a new sequence
                self.sequence_start = Some(now);
                self.press_count = 1;
                debug!("KVM gesture: Ctrl press 1/3");
                None
            }
            Some(start) => {
                if now.duration_since(start) > self.window_duration {
                    // Time window expired — restart sequence with this press
                    self.sequence_start = Some(now);
                    self.press_count = 1;
                    debug!("KVM gesture: window expired, resetting to 1/3");
                    None
                } else if self.press_count == 1 {
                    // Second press within window
                    self.press_count = 2;
                    debug!("KVM gesture: Ctrl press 2/3");
                    None
                } else if self.press_count == 2 {
                    // Third press — gesture complete! Toggle state
                    let new_state = match current_state {
                        KvmState::Passive => {
                            debug!("KVM gesture: toggling PASSIVE → ACTIVE");
                            KvmState::Active
                        }
                        KvmState::Active => {
                            debug!("KVM gesture: toggling ACTIVE → PASSIVE");
                            KvmState::Passive
                        }
                    };
                    // Reset sequence for next toggle
                    self.sequence_start = None;
                    self.press_count = 0;
                    Some(new_state)
                } else {
                    // Shouldn't happen, but safety reset
                    self.sequence_start = Some(now);
                    self.press_count = 1;
                    None
                }
            }
        }
    }

    /// Get the current KVM state.
    pub fn kvm_state(&self) -> KvmState {
        // This is a convenience — real state tracking happens in WindowManager.
        // This returns Passive as default since the detector doesn't own the full state.
        KvmState::Passive
    }

    /// Check if a sequence is currently being tracked.
    pub fn is_tracking(&self) -> bool {
        self.press_count > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_single_press_does_not_toggle() {
        let mut detector = CtrlGestureDetector::new(Duration::from_secs(1));
        assert!(detector.on_ctrl_press(KvmState::Passive).is_none());
        assert!(detector.on_ctrl_press(KvmState::Active).is_none());
    }

    #[test]
    fn test_two_presses_do_not_toggle() {
        let mut detector = CtrlGestureDetector::new(Duration::from_secs(1));
        // First press — starts sequence
        assert!(detector.on_ctrl_press(KvmState::Passive).is_none());
        // Second press — increments but no toggle yet
        assert!(detector.on_ctrl_press(KvmState::Passive).is_none());
        // After two presses, no toggle has occurred.
    }

    #[test]
    fn test_three_presses_toggle_passive_to_active() {
        let mut detector = CtrlGestureDetector::new(Duration::from_secs(1));
        detector.on_ctrl_press(KvmState::Passive);
        detector.on_ctrl_press(KvmState::Passive);
        let result = detector.on_ctrl_press(KvmState::Passive);
        assert_eq!(result, Some(KvmState::Active));
    }

    #[test]
    fn test_three_presses_toggle_active_to_passive() {
        let mut detector = CtrlGestureDetector::new(Duration::from_secs(1));
        detector.on_ctrl_press(KvmState::Active);
        detector.on_ctrl_press(KvmState::Active);
        let result = detector.on_ctrl_press(KvmState::Active);
        assert_eq!(result, Some(KvmState::Passive));
    }

    #[test]
    fn test_window_expiry_resets_sequence() {
        let mut detector = CtrlGestureDetector::new(Duration::from_millis(10));
        detector.on_ctrl_press(KvmState::Passive);
        detector.on_ctrl_press(KvmState::Passive);
        // Wait for window to expire
        std::thread::sleep(Duration::from_millis(20));
        // This press should restart the sequence, not complete it
        assert!(detector.on_ctrl_press(KvmState::Passive).is_none());
    }

    #[test]
    fn test_rapid_toggle_support() {
        let mut detector = CtrlGestureDetector::new(Duration::from_secs(1));
        // First toggle: passive → active
        detector.on_ctrl_press(KvmState::Passive);
        detector.on_ctrl_press(KvmState::Passive);
        let r1 = detector.on_ctrl_press(KvmState::Passive);
        assert_eq!(r1, Some(KvmState::Active));

        // Second toggle: active → passive (KVM is now Active after first toggle)
        let detector_state = KvmState::Active;
        detector.on_ctrl_press(detector_state);
        detector.on_ctrl_press(detector_state);
        let r2 = detector.on_ctrl_press(detector_state);
        assert_eq!(r2, Some(KvmState::Passive));
    }

    #[test]
    fn test_configurable_window_duration() {
        let mut detector = CtrlGestureDetector::new(Duration::from_secs(5));
        detector.on_ctrl_press(KvmState::Passive);
        detector.on_ctrl_press(KvmState::Passive);
        // With 5-second window, these should still be valid
        let result = detector.on_ctrl_press(KvmState::Passive);
        assert_eq!(result, Some(KvmState::Active));
    }

    #[test]
    fn test_set_window_duration() {
        let mut detector = CtrlGestureDetector::new(Duration::from_secs(1));
        detector.set_window_duration(Duration::from_millis(5));
        detector.on_ctrl_press(KvmState::Passive);
        detector.on_ctrl_press(KvmState::Passive);
        std::thread::sleep(Duration::from_millis(10));
        // Window should have expired with 5ms duration
        assert!(detector.on_ctrl_press(KvmState::Passive).is_none());
    }

    #[test]
    fn test_is_tracking() {
        let mut detector = CtrlGestureDetector::new(Duration::from_secs(1));
        assert!(!detector.is_tracking());
        detector.on_ctrl_press(KvmState::Passive);
        assert!(detector.is_tracking());
    }
}
