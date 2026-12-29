use super::{BarPress, WindowManager};
use crate::kvm_gesture::KvmState;
use std::time::{Duration, Instant};

/// How long a picked source may take to show its picture before the wish is
/// dropped (task D).
pub(crate) const AUTO_CONTROL_WAIT: Duration = Duration::from_secs(15);

/// A pick of a source that may take control: the wish waits for that source's
/// picture and an input path, until `deadline`.
pub(crate) struct AutoWish {
    pub(crate) deadline: Instant,
    /// Whether the window has had focus since the wish was armed. Task D's
    /// cancel half uses it; this half only records it.
    pub(crate) had_focus: bool,
    /// Whether the picked source is a local device, captured at arm time so
    /// the poll does not rebuild the source list (and allocate) every tick.
    pub(crate) local_device: bool,
}

/// Whether a key event cancels the auto-control wish (task D2): a real key
/// press does; a repeat (the picking key still held) and a synthetic event
/// (not the user's hand) do not. winit's `KeyEvent` cannot be built in a
/// test, so the decision takes plain values.
pub(crate) fn key_cancels_wish(pressed: bool, repeat: bool, synthetic: bool) -> bool {
    pressed && !repeat && !synthetic
}

impl WindowManager {
    /// A user pick of feed `number` (1-based, like [`WindowManager::switch_feed`]):
    /// switch to it and, when its config asks for control, wait for its picture.
    /// A number out of range changes nothing and arms nothing.
    pub(crate) fn pick_feed(&mut self, number: usize, now: Instant) {
        if number == 0 || number > self.device_count {
            return;
        }
        self.switch_feed(number);
        self.arm_auto_control(now);
    }

    /// Arm the wish for the active source when its config asks for control and
    /// it can take it. Anything else — control already on, a modal open, an
    /// unmarked or watch-only source — leaves no wish (task D).
    pub(crate) fn arm_auto_control(&mut self, now: Instant) {
        self.auto_wish = None;
        if self.kvm_active_state() || self.modal_open() {
            return;
        }
        let sources = crate::live_apply::runtime_devices(&self.running_config);
        let Some(source) = sources.get(self.active_feed) else {
            return;
        };
        if !source.auto_control || !source.can_take_control() {
            return;
        }
        self.auto_wish = Some(AutoWish {
            deadline: now + AUTO_CONTROL_WAIT,
            had_focus: self.focused,
            local_device: source.caps().local_device,
        });
    }

    /// Cancel the wish (task D2): the user did something else, so control
    /// must not start by itself any more. Every cancel path ends here; a
    /// new pick arms a fresh wish.
    pub(crate) fn cancel_auto_wish(&mut self) {
        self.auto_wish = None;
    }

    /// Called from `about_to_wait` right after [`Self::poll_control_connection`]:
    /// start control once the picked source's picture is on screen and it
    /// accepts input, and drop the wish when it can no longer be honoured
    /// (task D). The wish never survives the moment the user does something
    /// else with the window.
    pub(crate) fn poll_auto_control(&mut self, now: Instant) {
        let Some(deadline) = self.auto_wish.as_ref().map(|wish| wish.deadline) else {
            return;
        };
        // Control is already on, the user is elsewhere, the wish ran out, or
        // the overlay waits for a password: nothing to start, drop it.
        if self.kvm_active_state()
            || self.list_open()
            || self.settings_panel_open()
            || self.welcome.is_open()
            || self.bar_press == BarPress::Dragging
            || now > deadline
            || self.overlay_waiting_for_password()
        {
            self.auto_wish = None;
            return;
        }
        // Without focus the user is doing something else: keep waiting for
        // them to come back, until the deadline.
        if !self.focused {
            return;
        }
        let local_device = self
            .auto_wish
            .as_ref()
            .map_or(true, |wish| wish.local_device);
        if let Some(wish) = self.auto_wish.as_mut() {
            wish.had_focus = true;
        }
        // The picture of the picked switch, and nothing older.
        if !self.picture_live || self.picture_seq < self.feed_seq {
            return;
        }
        // The source takes input.
        if !self.source_connected() || !self.can_control() {
            return;
        }
        // A network source only once its stream is really up (the flag was
        // captured at arm time; no allocation on this hot path).
        if !local_device && self.network_streaming != Some(true) {
            return;
        }
        self.auto_wish = None;
        self.set_kvm_state(KvmState::Active);
    }
}