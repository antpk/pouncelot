use super::{BarPress, WindowCommand, WindowManager};
use crate::kvm_gesture::KvmState;
use crate::network_status::NetworkFeedStatus;
use log::{debug, warn};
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

/// Whether a source's status asks the user to do something before it can
/// connect. Such a question ends the auto-control wish.
pub(crate) fn needs_the_user(status: &NetworkFeedStatus) -> bool {
    matches!(
        status,
        NetworkFeedStatus::NotPaired { .. }
            | NetworkFeedStatus::LoginRefused
            | NetworkFeedStatus::PasswordLoginUnavailable { .. }
            | NetworkFeedStatus::PasswordNeeded
            | NetworkFeedStatus::CertificateNotTrusted
            | NetworkFeedStatus::EncryptionRequired
            | NetworkFeedStatus::Message { request: Some(_), .. }
    )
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

    /// Task G: arm the wish for a start-up that is a pick — a new window
    /// opened with `--picked --source <name>` whose source resolved (the
    /// caller decides that; see `cli_interface`'s `choose_feed`). The same
    /// rules as [`Self::arm_auto_control`] — only a marked source that can
    /// take control, the 15 s limit, the cancel paths — but the wish starts
    /// with `had_focus: false` (the window may not be in front yet, and the
    /// wish waits for it) and `feed_seq` 0, so the first picture of the
    /// start-up counts. A modal open at start-up (the welcome page) leaves
    /// no wish, like any other arm.
    pub fn arm_picked_start(&mut self, now: Instant) {
        // The start-up has no switch of its own: every picture counts.
        self.feed_seq = 0;
        self.arm_auto_control(now);
        if let Some(wish) = self.auto_wish.as_mut() {
            wish.had_focus = false;
        }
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

    /// Task E: flip the `auto_control` setting of source `number` (the
    /// 1-based feed number of the running list) in the window's in-memory
    /// config — the feeds list's button and the `C` key are the only way
    /// in.
    ///
    /// The flip lands in both configs: `running_config`, so the next pick
    /// sees it, and `full_config`, so a later save writes it. Both lists
    /// are matched by source name, never by index: the running list holds
    /// only the enabled sources, so its feed numbers are not indices into
    /// `full_config`, which also holds the disabled ones.
    ///
    /// The list rows are marked dirty so an open list redraws the button.
    /// Nothing else happens here: no source-list apply, no restart, no
    /// armed wish, no source switch — the setting takes effect on the next
    /// pick. Saving to disk is a later task; it hangs off the single call
    /// to [`Self::persist_auto_control_change`] below.
    pub(crate) fn toggle_auto_control(&mut self, number: usize) {
        if number == 0 || number > self.device_count {
            return;
        }
        // The running list's feed number, as a source name: the match key
        // for both configs below.
        let Some(name) = self
            .feed_table
            .feeds()
            .get(number - 1)
            .map(|feed| feed.name.clone())
        else {
            return;
        };
        for devices in [&mut self.running_config.devices, &mut self.full_config.devices] {
            if let Some(device) = devices.iter_mut().find(|device| device.name == name) {
                device.auto_control = !device.auto_control;
            }
        }
        // One place for the later save task (F): persisting the flip to
        // disk hangs off here, once, after both configs carry it.
        let on = self
            .running_config
            .devices
            .iter()
            .find(|device| device.name == name)
            .map_or(false, |device| device.auto_control);
        self.persist_auto_control_change(&name, on);
        // An open list redraws its buttons from the config.
        self.list_sections_dirty = true;
    }

    /// Task F: hand the flipped setting to the writer thread. The channel
    /// send is the only thing the event loop does here — no disk I/O, no
    /// blocking. With no config path the flip stays in memory only; a save
    /// failure is reported through [`WindowCommand::AutoControlSaveFailed`].
    /// `name` is the source whose flag changed, `on` its new value.
    fn persist_auto_control_change(&mut self, name: &str, on: bool) {
        let Some(path) = self.config_path.clone() else {
            debug!("Auto-control toggle: no config path; the flip stays in memory");
            return;
        };
        let job = crate::window::auto_control_save::AutoControlJob {
            path,
            source: name.to_string(),
            on,
        };
        if !self.auto_control_saver.submit(job) {
            // The thread could not start or died: report it like a failed
            // save (the value that failed to save is `on`) so the flag goes
            // back and the user hears about it.
            self.send_auto_control_save_failed(
                name,
                on,
                "the auto-control writer thread could not be started or reached",
            );
        }
    }

    /// Task F: pick up the writer thread's outcomes, one per tick, from the
    /// event loop. A success needs nothing here — the writer thread already
    /// recorded the new fingerprint in the shared slot (only when it was
    /// still the one the edit observed — Design Note 1), before the outcome
    /// travelled — so it is only logged. A failure is sent to the event loop
    /// through the proxy, which rolls the flag back and shows the notice.
    /// Returns whether an outcome was handled (the caller marks the frame
    /// dirty).
    pub(crate) fn poll_auto_control_saves(&mut self) -> bool {
        let outcomes = self.auto_control_saver.drain();
        if outcomes.is_empty() {
            return false;
        }
        for outcome in outcomes {
            match outcome {
                crate::window::auto_control_save::AutoControlOutcome::Saved => {
                    debug!("Auto-control toggle: saved");
                }
                crate::window::auto_control_save::AutoControlOutcome::Failed {
                    source,
                    wanted,
                    message,
                } => {
                    self.send_auto_control_save_failed(&source, wanted, &message);
                }
            }
        }
        true
    }

    /// Tell the event loop that a save failed (task F). Used by both the
    /// writer's failure report and the "thread unavailable" case. The
    /// event-loop handler (`on_auto_control_save_failed`) rolls the flag
    /// back and shows the notice; the warning here records why.
    fn send_auto_control_save_failed(&self, source: &str, wanted: bool, message: &str) {
        warn!("Auto-control save failed for {source} (wanted {wanted}): {message}");
        let Some(proxy) = self.event_loop_proxy.as_ref() else {
            // No event loop (tests, headless): the flag stays as it is;
            // the warning above is the record.
            return;
        };
        let cmd = WindowCommand::AutoControlSaveFailed {
            name: source.to_string(),
            wanted,
            message: message.to_string(),
        };
        if let Err(e) = proxy.send_event(cmd) {
            warn!("Auto-control save failure could not be reported to the event loop: {e}");
        }
    }
}
