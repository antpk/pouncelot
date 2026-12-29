use super::WindowManager;
use super::{
    PIXELS_PER_LINE, PENDING_BUTTON_MASK_CAPACITY, WheelSteps, apply_key_press_supersede,
    mouse_send_allowed, next_mouse_report,
};
use crate::input_sink::{KeyText, SinkError};
use crate::video_rect::map_to_video_rect;
use log::{debug, warn};

impl WindowManager {
    /// Flush accumulated mouse deltas to the KVM target in clamped i8 steps.
    ///
    /// Called from CursorMoved (after accumulating) and from AboutToWait (to
    /// drain remainders and motion deferred while the channel was full).
    /// Sends only when the channel has headroom for must-deliver commands
    /// (key releases, ReleaseAll) — mouse motion is best-effort and must
    /// never crowd out critical input.
    ///
    /// With `force = true` the headroom gate is bypassed — used before a
    /// mouse button report so the target sees motion in the right order.
    ///
    /// While button reports are queued (pending button queue non-empty),
    /// no motion is sent here at all: post-click motion must not overtake
    /// the queued reports. It accumulates in the normal bucket until the
    /// retry drains the queue; pre-click motion is delivered separately
    /// from the `pre_click_motion` snapshot (see `flush_pre_click_motion`).
    ///
    /// - Ok: pending is replaced by the clamped remainders. The report
    ///   carries the LAST DELIVERED button mask.
    /// - Full: pending is left UNCHANGED (full original totals), retried later.
    /// - Disconnected: the target is marked unavailable and pending is cleared.
    pub(super) fn flush_kvm_mouse(&mut self, force: bool) {
        if !self.kvm_active_state() {
            return;
        }
        // Target is gone: stop trying to push motion at a dead channel.
        if self.kvm_target_unavailable {
            return;
        }
        // A ReleaseAll is pending (e.g. after a feed switch onto a shared
        // channel, until about_to_wait delivers it): motion must not precede
        // it — it accumulates in the bucket and the retry flushes it once
        // the ReleaseAll is out.
        if self.pending_release_all {
            return;
        }
        // While button reports are queued for retry, normal motion must
        // not overtake them: the target would read post-click motion as a
        // drag with the button state not yet accepted. Pre-click motion is
        // delivered from the pre_click_motion snapshot instead (see
        // flush_pre_click_motion); post-click motion accumulates in the
        // normal bucket until the queued reports are delivered.
        if self.pending_button_len > 0 {
            return;
        }
        let pending_dx = self.kvm_pending_mouse_dx;
        let pending_dy = self.kvm_pending_mouse_dy;
        if pending_dx == 0 && pending_dy == 0 {
            return;
        }
        // Motion must carry the mask the TARGET already holds: if a button
        // report is pending retry, the newer kvm_mouse_buttons has not been
        // accepted yet and must not ride along on motion (the target would
        // see a drag with a press it has not registered).
        let buttons = self.kvm_delivered_buttons;
        let Some(sink) = self.get_kvm_sink_mut() else {
            return;
        };
        // Keep headroom for must-deliver commands (key releases, ReleaseAll):
        // only send while the channel is less than half full — unless forced.
        if let Some((len, capacity)) = sink.queue_load() {
            if !force && !mouse_send_allowed(len, capacity) {
                debug!("KVM mouse channel {} nearly full — deferring mouse flush", len);
                return;
            }
        }
        let Some((dx, dy, remainder_dx, remainder_dy)) = next_mouse_report(pending_dx, pending_dy) else {
            return;
        };
        let send_result = sink.send_mouse_report(buttons, dx, dy, 0);
        // Apply the outcome after the sink borrow ends.
        match send_result {
            Ok(_) => {
                debug!("KVM mouse sent");
                self.kvm_pending_mouse_dx = remainder_dx;
                self.kvm_pending_mouse_dy = remainder_dy;
                // NOTE: the report carried the last-delivered mask, so a
                // pending button report is still undelivered and stays armed;
                // the about_to_wait retry is its only delivery path.
            }
            Err(SinkError::Full) => {
                // Channel filled between the headroom check and the send:
                // leave pending untouched so nothing is lost; retried later.
                debug!("KVM mouse channel FULL — will retry");
            }
            Err(SinkError::Disconnected) => {
                warn!("KVM mouse channel DISCONNECTED — target unavailable");
                self.mark_target_unavailable();
                self.kvm_pending_mouse_dx = 0;
                self.kvm_pending_mouse_dy = 0;
            }
        }
    }

    /// Drain the pre-click motion snapshot: the coalesced motion that
    /// existed when a button report was latched pending. Unlike
    /// flush_kvm_mouse this has NO headroom gate and is NOT gated by the
    /// pending button queue — the retry loop calls it to deliver pre-click
    /// motion (with the OLD delivered mask) right before retrying the
    /// button report. Steps the ±127 clamp; remainders stay in the
    /// snapshot. Fixed-size — no allocation.
    fn flush_pre_click_motion(&mut self) {
        let (dx, dy) = self.pre_click_motion;
        if dx == 0 && dy == 0 {
            return;
        }
        if !self.kvm_active_state() || self.kvm_target_unavailable {
            return;
        }
        let buttons = self.kvm_delivered_buttons;
        let Some(sink) = self.get_kvm_sink_mut() else {
            return;
        };
        let Some((dx_rep, dy_rep, remainder_dx, remainder_dy)) = next_mouse_report(dx, dy) else {
            return;
        };
        let send_result = sink.send_mouse_report(buttons, dx_rep, dy_rep, 0);
        // The sink borrow ends with the send; the match arms may mutate self.
        match send_result {
            Ok(_) => {
                debug!("KVM: pre-click motion sent");
                self.pre_click_motion = (remainder_dx, remainder_dy);
            }
            Err(SinkError::Full) => {
                debug!("KVM: pre-click motion channel FULL — will retry");
            }
            Err(SinkError::Disconnected) => {
                warn!("KVM: pre-click motion channel DISCONNECTED — target unavailable");
                self.mark_target_unavailable();
                self.pre_click_motion = (0, 0);
            }
        }
    }

    /// Reset all tracked KVM mouse state. Called when forwarding goes away
    /// (toggle to passive, focus loss) so no stale button mask or delta
    /// leaks into the next active session.
    pub(super) fn reset_kvm_mouse_state(&mut self) {
        self.kvm_mouse_buttons = 0;
        self.kvm_delivered_buttons = 0;
        self.kvm_pending_mouse_dx = 0;
        self.kvm_pending_mouse_dy = 0;
        self.kvm_last_mouse_pos = None;
        self.clear_pending_button_queue();
        self.pre_click_motion = (0, 0);
        self.pending_wheel = 0;
        self.wheel_steps = WheelSteps::default();
    }

    /// Force-flush ALL pending coalesced mouse motion (past the headroom
    /// gate), stepping the ±127 clamp until nothing is pending or the
    /// channel refuses. Used before a mouse button report so the target sees
    /// the motion that preceded the click with the OLD button mask, in the
    /// right order — press first, then the drag would teleport the cursor.
    fn force_flush_kvm_mouse(&mut self) {
        loop {
            if self.kvm_pending_mouse_dx == 0 && self.kvm_pending_mouse_dy == 0 {
                return;
            }
            if !self.kvm_active_state() || self.kvm_target_unavailable {
                return;
            }
            let before = (self.kvm_pending_mouse_dx, self.kvm_pending_mouse_dy);
            self.flush_kvm_mouse(true);
            let after = (self.kvm_pending_mouse_dx, self.kvm_pending_mouse_dy);
            if before == after {
                // Channel refused (Full) or no sender: nothing more this pass.
                return;
            }
        }
    }

    /// Forward the cursor's absolute position to the KVM target.
    ///
    /// GameStream sinks map the window point through the last frame's
    /// letterboxed video rect and send an absolute position event; CH9329
    /// sinks ignore it (their `mouse_move_absolute` is a no-op), so this
    /// adds semantic routing with zero behaviour change for serial targets.
    /// Best-effort: outside the video rect or on delivery failure the move
    /// is skipped/logged, never retried.
    pub(super) fn forward_absolute_mouse(&mut self, x: f64, y: f64) {
        if !self.kvm_active_state()
            || self.kvm_target_unavailable
            || self.pending_release_all
        {
            return;
        }
        let (video_w, video_h) = match self.last_frame {
            Some((w, h, _, _)) => (w, h),
            None => return,
        };
        let win_size = match self.window {
            Some(ref window) => window.inner_size(),
            None => return,
        };
        // Points outside the letterboxed video rect map to None and are
        // skipped — the host must not receive coords beyond the frame.
        let Some((vx, vy, rw, rh)) =
            map_to_video_rect(win_size.width, win_size.height, video_w, video_h, x, y)
        else {
            return;
        };
        let Some(sink) = self.get_kvm_sink_mut() else {
            return;
        };
        if let Err(err) = sink.mouse_move_absolute(vx as u16, vy as u16, rw as u16, rh as u16) {
            debug!("Absolute mouse move to KVM target failed: {:?}", err);
        }
    }

    /// Wheel value for the KVM branch of a MouseWheel event. A driver
    /// target (VNC or SPICE) turns every 4 wheel units into a guest
    /// notch, so touchpad pixel deltas are accumulated into whole wheel
    /// lines first; capture cards and GameStream keep the legacy
    /// per-event scaling. `scale` is the window scale factor for turning
    /// physical pixels into logical ones.
    pub(super) fn kvm_wheel_value(&mut self, delta: &winit::event::MouseScrollDelta, scale: f64) -> i8 {
        let lines = match delta {
            winit::event::MouseScrollDelta::LineDelta(_, dy) => *dy as f64,
            winit::event::MouseScrollDelta::PixelDelta(pos) => pos.y / scale / PIXELS_PER_LINE,
        };
        let is_driver = self
            .kvm_manager
            .as_ref()
            .is_some_and(|manager| manager.active_target_is_driver());
        if is_driver {
            return self.wheel_steps.units(lines);
        }
        match delta {
            winit::event::MouseScrollDelta::LineDelta(_, dy) => {
                // Scale line delta to CH9329 mouse report units
                (*dy as i32 * 4).max(-127_i32).min(127) as i8
            }
            winit::event::MouseScrollDelta::PixelDelta(pos) => {
                // Pixel delta: scale by factor to approximate scroll magnitude
                (pos.y as i32 * 4).max(-127_i32).min(127) as i8
            }
        }
    }

    /// Send a KVM scroll-wheel report. While a mouse button report is
    /// pending, the wheel is deferred into `pending_wheel` instead: a wheel
    /// report sent now would overtake the button report on the wire. The
    /// deferred value is delivered by retry_pending_kvm_must_deliver once
    /// the button report is out. Otherwise flushes coalesced motion first
    /// (same order as forward_mouse_button) so the target sees the motion
    /// that preceded the scroll, then delivers the accumulated wheel with
    /// the delivered button mask (what the target actually holds), not the
    /// newer local mask which may be ahead on a pending button retry.
    pub(super) fn send_kvm_wheel(&mut self, wheel_val: i8) {
        if wheel_val == 0 || !self.kvm_active_state() {
            return;
        }
        // Target is gone: drop the wheel instead of accumulating it in a
        // queue that will never be delivered.
        if self.kvm_target_unavailable {
            return;
        }
        if self.pending_button_len > 0 || self.pending_release_all {
            // A queued button report — or a pending ReleaseAll (e.g. after a
            // feed switch onto a shared channel) — must not be overtaken:
            // defer the wheel until the queue drains / the ReleaseAll is
            // delivered (the retry loop flushes it afterwards).
            self.pending_wheel = self.pending_wheel.saturating_add(wheel_val);
            return;
        }
        self.force_flush_kvm_mouse();
        // The force flush may have found the channel Disconnected; don't
        // park a wheel value against a target that is gone.
        if self.kvm_target_unavailable {
            return;
        }
        self.pending_wheel = self.pending_wheel.saturating_add(wheel_val);
        self.flush_pending_kvm_wheel();
    }

    /// Deliver the wheel accumulated in `pending_wheel` (see send_kvm_wheel).
    /// Best-effort: a full channel or a still-pending button report / a
    /// pending ReleaseAll (a SendMouse report carries the button mask and
    /// must never precede the release that clears it) keeps the value armed
    /// for a later tick; a disconnected channel clears it and marks the
    /// target unavailable, like every other KVM send.
    fn flush_pending_kvm_wheel(&mut self) {
        if self.pending_wheel == 0 || self.pending_button_len > 0 {
            return;
        }
        if self.pending_release_all || !self.kvm_active_state() || self.kvm_target_unavailable {
            return;
        }
        let (buttons, wheel) = (self.kvm_delivered_buttons, self.pending_wheel);
        let Some(sink) = self.get_kvm_sink_mut() else {
            return;
        };
        let send_result = sink.send_mouse_report(buttons, 0, 0, wheel);
        // The sink borrow ends with the send; the match arms may mutate self.
        match send_result {
            Ok(_) => {
                debug!("KVM: deferred wheel delivered");
                self.pending_wheel = 0;
            }
            Err(SinkError::Full) => {
                debug!("KVM: deferred wheel channel FULL — will retry");
            }
            Err(SinkError::Disconnected) => {
                warn!("KVM: deferred wheel channel DISCONNECTED — target unavailable");
                self.mark_target_unavailable();
                self.pending_wheel = 0;
            }
        }
    }

    /// Forward a mouse button press/release to the target, in the correct
    /// order: (a) update the tracked mask, (b) force-flush ALL pending
    /// motion with the OLD (delivered) button mask, (c) send the
    /// zero-motion button report with the NEW mask. A report that cannot be
    /// sent now (channel Full, or another report still queued) is enqueued in
    /// the pending button queue for retry in about_to_wait — every distinct
    /// state change keeps its own report, so a quick press→release over a
    /// saturated channel is never collapsed into one report. The first
    /// failure also snapshots the coalesced motion into pre_click_motion so
    /// the retry delivers it BEFORE the queued button reports.
    pub(super) fn forward_mouse_button(&mut self, bit: u8, pressed: bool) {
        if pressed {
            self.kvm_mouse_buttons |= bit;
        } else {
            self.kvm_mouse_buttons &= !bit;
        }
        // Target gone (disconnected / unavailable): track the local state
        // only — nothing is queued or sent against a dead channel. Leaving
        // the unavailable state goes through toggle_to_active or a feed
        // switch, and both reset the local and delivered button masks.
        if self.kvm_target_unavailable {
            return;
        }
        // Reports are already queued (channel Full, an earlier report still
        // waiting) or a ReleaseAll is pending (it must go out first, e.g.
        // after a feed switch onto a shared channel): enqueue this state
        // change instead of trying to send it — sending now would overtake
        // the queued reports and break press/release order. The enqueue skips consecutive
        // duplicates and, when the ring is full, overwrites the newest
        // entry (the oldest press is never dropped before its release).
        // The pre-click snapshot taken when the first report failed is
        // preserved. (The KeyDown supersede path can enqueue without a
        // snapshot; snapshot (0,0) then just means the retry re-sends the
        // queued button reports.)
        if self.pending_button_len > 0 || self.pending_release_all || self.pre_click_motion != (0, 0) {
            debug!("KVM: button report queued — mask 0x{:02X} enqueued behind the pending queue", self.kvm_mouse_buttons);
            self.enqueue_pending_button_mask();
            return;
        }
        // Flush pending motion with the OLD delivered mask first so the
        // target sees motion-then-press, never press-then-drag.
        self.force_flush_kvm_mouse();
        // The force flush can stop early when the channel is Full, leaving
        // leftover motion in the bucket. If we tried the button now and the
        // worker had freed a slot in the meantime, the button would OVERTAKE
        // that leftover pre-click motion (the target would register the
        // press before the drag that caused it). Snapshot the leftover and
        // enqueue the button instead: the retry path delivers the snapshot
        // (old mask) BEFORE the queued masks, preserving motion-then-press.
        if self.kvm_pending_mouse_dx != 0 || self.kvm_pending_mouse_dy != 0 {
            debug!("KVM: force flush stopped early (channel full) — snapshotting leftover motion, queueing button 0x{:02X}", self.kvm_mouse_buttons);
            self.pre_click_motion = (self.kvm_pending_mouse_dx, self.kvm_pending_mouse_dy);
            self.kvm_pending_mouse_dx = 0;
            self.kvm_pending_mouse_dy = 0;
            self.enqueue_pending_button_mask();
            return;
        }
        let buttons = self.kvm_mouse_buttons;
        if let Some(result) = self
            .get_kvm_sink_mut()
            .map(|sink| sink.send_mouse_report(buttons, 0, 0, 0))
        {
            match result {
                Ok(_) => {
                    // The target now holds this mask. (The queue was empty
                    // on this path — the guard above enqueued instead.)
                    self.kvm_delivered_buttons = buttons;
                }
                Err(SinkError::Full) => {
                    debug!("KVM: mouse button report channel FULL — will retry");
                    self.enqueue_pending_button_mask();
                    // Snapshot the pre-click motion: the retry delivers it
                    // (OLD mask) BEFORE the queued button reports, so it
                    // cannot be starved by post-click motion accumulating
                    // in the normal bucket. Motion that arrives after the
                    // click stays in the normal bucket, held by the queue
                    // gate in flush_kvm_mouse.
                    self.pre_click_motion = (self.kvm_pending_mouse_dx, self.kvm_pending_mouse_dy);
                    self.kvm_pending_mouse_dx = 0;
                    self.kvm_pending_mouse_dy = 0;
                }
                Err(SinkError::Disconnected) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.clear_pending_button_queue();
                    self.pre_click_motion = (0, 0);
                    self.mark_target_unavailable();
                }
            }
        }
    }

    /// Enqueue the current button mask as a pending report (channel Full or
    /// another report still queued). Consecutive duplicates are skipped:
    /// the queued tail already carries this exact state. When the ring is
    /// full, the NEWEST entry is overwritten with the latest mask — the
    /// oldest (press) entry survives, so a press is never dropped before
    /// its release; intermediate states collapse but the final state is
    /// kept. Fixed-size ring — no heap allocation on the hot path.
    pub(super) fn enqueue_pending_button_mask(&mut self) {
        let mask = self.kvm_mouse_buttons;
        // First report into an empty queue: any motion still in the bucket
        // happened BEFORE this button change, so move it into the pre-click
        // snapshot — the retry path sends the snapshot (old delivered mask)
        // ahead of the queued masks. Without this, enqueueing behind a
        // pending ReleaseAll (or from the KeyDown supersede path) let the
        // press land before the motion that preceded it, which the target
        // reads as a drag. Later enqueues leave the bucket alone: motion
        // after the first queued change is post-click motion.
        if self.pending_button_len == 0
            && (self.kvm_pending_mouse_dx != 0 || self.kvm_pending_mouse_dy != 0)
        {
            self.pre_click_motion.0 = self.pre_click_motion.0.saturating_add(self.kvm_pending_mouse_dx);
            self.pre_click_motion.1 = self.pre_click_motion.1.saturating_add(self.kvm_pending_mouse_dy);
            self.kvm_pending_mouse_dx = 0;
            self.kvm_pending_mouse_dy = 0;
        }
        if self.pending_button_len > 0 {
            let last = (self.pending_button_head + self.pending_button_len - 1) % PENDING_BUTTON_MASK_CAPACITY;
            if self.pending_button_masks[last] == mask {
                // Consecutive duplicate: the queued tail already carries it.
                return;
            }
        }
        if self.pending_button_len == PENDING_BUTTON_MASK_CAPACITY {
            let last = (self.pending_button_head + PENDING_BUTTON_MASK_CAPACITY - 1) % PENDING_BUTTON_MASK_CAPACITY;
            self.pending_button_masks[last] = mask;
            debug!("KVM: pending button queue full — newest entry overwritten with mask 0x{:02X}", mask);
            return;
        }
        let idx = (self.pending_button_head + self.pending_button_len) % PENDING_BUTTON_MASK_CAPACITY;
        self.pending_button_masks[idx] = mask;
        self.pending_button_len += 1;
    }

    /// Pop the OLDEST queued button mask (FIFO order). Callers must check
    /// `pending_button_len > 0` first.
    fn dequeue_pending_button_mask(&mut self) -> u8 {
        let mask = self.pending_button_masks[self.pending_button_head];
        self.pending_button_head = (self.pending_button_head + 1) % PENDING_BUTTON_MASK_CAPACITY;
        self.pending_button_len -= 1;
        mask
    }

    /// Drop every queued button mask (reset, feed switch, disconnect).
    pub(super) fn clear_pending_button_queue(&mut self) {
        self.pending_button_head = 0;
        self.pending_button_len = 0;
    }

    /// Retry ReleaseAll commands that could not be flushed to an OLD target
    /// during a feed switch (its channel was Full). Each pending sender gets
    /// one non-blocking try_send per tick; delivered or disconnected senders
    /// are removed. Independent of the current target, so it runs before the
    /// kvm_target_unavailable gate in retry_pending_kvm_must_deliver.
    fn retry_old_target_releases(&mut self) {
        if self.pending_old_target_releases.is_empty() {
            return;
        }
        // retain() filters in place: no per-tick allocation while a release
        // is pending (this runs every about_to_wait).
        self.pending_old_target_releases.retain_mut(|sink| {
            match sink.release_all() {
                Ok(_) => {
                    debug!("KVM: old-target ReleaseAll retry succeeded");
                    false
                }
                // Still full — keep it pending and retry next tick.
                Err(SinkError::Full) => true,
                Err(SinkError::Disconnected) => {
                    warn!("KVM: old-target channel DISCONNECTED — pending release dropped");
                    false
                }
            }
        });
    }

    /// Retry pending must-deliver KVM commands and leftover coalesced mouse
    /// motion. These are critical and must not be dropped; retry until
    /// successful or disconnected. Called from `about_to_wait` each tick.
    ///
    /// Ordering matters: a queued mouse button report must not overtake
    /// coalesced motion that precedes the click (the target would see a drag
    /// with the button already held), nor jump ahead of a still-pending
    /// ReleaseAll. The button retry therefore first drains the pre-click
    /// motion snapshot (pre_click_motion, OLD delivered mask), then sends
    /// the queued button reports IN ORDER, one per successful try_send.
    /// Post-click motion stays in the normal bucket — the pending button
    /// queue gate in flush_kvm_mouse holds it until the queue drains. A
    /// still-pending ReleaseAll, a disconnect mid-retry, or a snapshot the
    /// channel refuses to accept defers the whole button retry to the next
    /// tick.
    pub(super) fn retry_pending_kvm_must_deliver(&mut self) {
        // Old-target releases from feed switches are independent of the
        // current target, so retry them before the availability gate.
        self.retry_old_target_releases();

        if self.kvm_target_unavailable {
            return;
        }
        // Copy pending flags to avoid borrow conflicts
        let mut pending_toggle = self.pending_toggle_forward;
        let mut should_retry_release_all = self.pending_release_all;
        let mut should_retry_key_release = self.pending_key_release;
        let mut got_disconnected = false;
        // The sink is re-borrowed for each send rather than held or cloned:
        // flush_pre_click_motion needs &mut self between sends, and cloning a
        // boxed sink would allocate on every tick.

        // Retry the pending ToggleForward FIRST: the forwarding state
        // gates every other command, so it must not wait behind them.
        if let Some(value) = pending_toggle {
            if let Some(result) = self.get_kvm_sink_mut().map(|sink| sink.set_forwarding(value)) {
                match result {
                    Ok(_) => {
                        debug!("KVM: retry ToggleForward({}) succeeded", value);
                        pending_toggle = None;
                    }
                    Err(SinkError::Full) => {
                        // Still full, will retry next cycle
                    }
                    Err(SinkError::Disconnected) => {
                        warn!("KVM: channel DISCONNECTED — target unavailable, giving up on ToggleForward retry");
                        got_disconnected = true;
                        pending_toggle = None;
                    }
                }
            }
        }

        if should_retry_release_all || should_retry_key_release || self.pending_button_len > 0 {
            if self.get_kvm_sink().is_some() {
                // Retry pending ReleaseAll (highest priority)
                if should_retry_release_all {
                    match self.get_kvm_sink_mut().map(|sink| sink.release_all()) {
                        None => {}
                        Some(Ok(_)) => {
                            debug!("KVM: retry ReleaseAll succeeded");
                            should_retry_release_all = false;
                            // It let go of the keys too.
                            should_retry_key_release = false;
                        }
                        Some(Err(SinkError::Full)) => {
                            // Still full, will retry next cycle
                        }
                        Some(Err(SinkError::Disconnected)) => {
                            warn!("KVM: channel DISCONNECTED — target unavailable, giving up on pending commands");
                            got_disconnected = true;
                            should_retry_release_all = false;
                            should_retry_key_release = false;
                            self.clear_pending_button_queue();
                        }
                    }
                }

                // Retry pending key release
                if should_retry_key_release && !should_retry_release_all {
                    match self.get_kvm_sink_mut().map(|sink| sink.release_keys()) {
                        None => {}
                        Some(Ok(_)) => {
                            debug!("KVM: retry ReleaseKeys succeeded");
                            should_retry_key_release = false;
                        }
                        Some(Err(SinkError::Full)) => {
                            // Still full, will retry next cycle
                        }
                        Some(Err(SinkError::Disconnected)) => {
                            warn!("KVM: channel DISCONNECTED — target unavailable, giving up on pending commands");
                            got_disconnected = true;
                            should_retry_release_all = false;
                            should_retry_key_release = false;
                            self.clear_pending_button_queue();
                        }
                    }
                }

                // Retry queued button reports: first drain the pre-click
                // motion snapshot (OLD delivered mask), then the queued
                // button reports IN ORDER. Pre-click motion must reach the
                // target BEFORE the buttons (otherwise the target sees the
                // press land before the drag that preceded it), and
                // post-click motion stays in the normal bucket — the
                // pending button queue gate in flush_kvm_mouse holds it
                // until the queue drains. A ReleaseAll still pending, a
                // disconnect mid-retry, or a snapshot the channel refuses
                // to accept defers the whole button retry to the next tick.
                if self.pending_button_len > 0 && !should_retry_release_all && !got_disconnected {
                    let mut snapshot_stuck = false;
                    loop {
                        if self.pre_click_motion == (0, 0) {
                            break;
                        }
                        let before = self.pre_click_motion;
                        self.flush_pre_click_motion();
                        if self.pre_click_motion == before {
                            // Channel refused (Full) or no sender: stop
                            // draining this tick and retry the snapshot
                            // (then the button) on the next tick.
                            snapshot_stuck = true;
                            break;
                        }
                    }
                    if !snapshot_stuck && !self.kvm_target_unavailable {
                        // Send the queued masks in order, one per
                        // successful try_send; stop on Full and continue
                        // from the same entry next tick. Each delivered
                        // mask becomes the mask the target holds, so a
                        // press queued before its release reaches the
                        // target as press-then-release.
                        while self.pending_button_len > 0 {
                            let mask = self.pending_button_masks[self.pending_button_head];
                            debug!("KVM: retrying mouse button report (buttons=0x{:02X})", mask);
                            match self.get_kvm_sink_mut().map(|sink| sink.send_mouse_report(mask, 0, 0, 0)) {
                                None => break,
                                Some(Ok(_)) => {
                                    debug!("KVM: retry mouse button report succeeded");
                                    self.dequeue_pending_button_mask();
                                    // The target now holds this mask.
                                    self.kvm_delivered_buttons = mask;
                                }
                                Some(Err(SinkError::Full)) => {
                                    // Still full: keep the rest queued and
                                    // continue from the same entry next tick.
                                    break;
                                }
                                Some(Err(SinkError::Disconnected)) => {
                                    warn!("KVM: channel DISCONNECTED — target unavailable, giving up on pending commands");
                                    got_disconnected = true;
                                    self.clear_pending_button_queue();
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }

        // Update flags after borrow is released
        if got_disconnected || self.kvm_target_unavailable {
            self.mark_target_unavailable();
            // The target is gone: clear every pending mouse item so the
            // "nothing is pending when the target is unavailable" invariant
            // holds — a later re-activation starts from a clean slate.
            // (Covers disconnects noticed mid-tick by the snapshot flush
            // too, which sets kvm_target_unavailable without got_disconnected.)
            self.clear_pending_button_queue();
            self.pre_click_motion = (0, 0);
            self.pending_wheel = 0;
        }
        self.pending_toggle_forward = pending_toggle;
        self.pending_release_all = should_retry_release_all;
        self.pending_key_release = should_retry_key_release;

        // A wheel deferred while a button report was pending (send_kvm_wheel)
        // goes out now. The helper self-gates (still-pending button, pending
        // ReleaseAll, disconnect, inactive) and runs every tick, so a wheel
        // whose button was delivered elsewhere is picked up here too.
        self.flush_pending_kvm_wheel();

        // Flush leftover coalesced mouse motion every tick: a >127 clamp
        // remainder and motion held back by the channel-headroom gate ONLY
        // drain here, so gating this on a button retry left the remote
        // cursor short of where the user stopped until the next mouse event.
        // Two guards stay: never overtake a still-pending ReleaseAll, and
        // stop on a disconnect. flush_kvm_mouse itself holds motion while a
        // button report is pending (pre-click motion goes via the snapshot).
        if !self.pending_release_all && !got_disconnected {
            self.flush_kvm_mouse(false);
        }
    }

    /// Best-effort flush of pending ReleaseAll/ReleaseKeys — called before a
    /// new key press is forwarded so the pending release for the PREVIOUS
    /// key state reaches the target before the new press replaces its state
    /// (an accepted SendKeys report REPLACES the chip's latched keyboard
    /// state, so a release that arrives after a newer press would release
    /// the key the user is now holding).
    ///
    /// Never blocks: try_send only. On `Full` the flags stay set and
    /// `about_to_wait` keeps retrying; the press-side supersede rule (see
    /// `apply_key_press_supersede`) then handles the case where the retry
    /// would arrive too late. On `Disconnected` the target is latched
    /// unavailable and both flags clear.
    pub(super) fn flush_pending_key_releases(&mut self) {
        if !self.kvm_active_state() || self.kvm_target_unavailable {
            return;
        }
        if !self.pending_release_all && !self.pending_key_release {
            return;
        }
        if self.pending_release_all {
            match self.get_kvm_sink_mut().map(|sink| sink.release_all()) {
                None => return,
                Some(Ok(_)) => {
                    debug!("KVM: pending ReleaseAll flushed before key press");
                    self.pending_release_all = false;
                    // It let go of the keys too.
                    self.pending_key_release = false;
                }
                Some(Err(SinkError::Full)) => {
                    debug!("KVM: pending ReleaseAll still FULL — leaving for about_to_wait retry");
                }
                Some(Err(SinkError::Disconnected)) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.mark_target_unavailable();
                    self.pending_release_all = false;
                    self.pending_key_release = false;
                }
            }
        }
        if self.pending_key_release {
            match self.get_kvm_sink_mut().map(|sink| sink.release_keys()) {
                None => {}
                Some(Ok(_)) => {
                    debug!("KVM: pending ReleaseKeys flushed before key press");
                    self.pending_key_release = false;
                }
                Some(Err(SinkError::Full)) => {
                    debug!("KVM: pending ReleaseKeys still FULL — leaving for about_to_wait retry");
                }
                Some(Err(SinkError::Disconnected)) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.mark_target_unavailable();
                    self.pending_release_all = false;
                    self.pending_key_release = false;
                }
            }
        }
    }

    /// Forward a key press to the target. The caller has already checked that
    /// KVM is Active and the window is focused. `key_text` is what winit
    /// reported for the press (built with [`key_text`]); the VNC sink turns it
    /// into a keysym, position-based sinks ignore it.
    pub(super) fn forward_kvm_key_press(&mut self, code: winit::keyboard::KeyCode, key_text: KeyText) {
        // Ordering fix: a pending ReleaseAll/ReleaseKeys refers to
        // the PREVIOUS key state. Flush it to the target BEFORE
        // the new press goes out, so the target sees
        // release-then-press and a late retry in about_to_wait
        // can never release the key the user is now holding.
        self.flush_pending_key_releases();
        let mut mod_byte = self.input_manager.modifiers().to_mod_byte();
        // winit does not see a swallowed Windows key (task G, 6.2): the
        // GUI bit rides along while the hook forwards one as held.
        if self.hook_win != 0 {
            mod_byte |= 0x08;
        }
        // A refused press is never retried, so only acceptance matters
        // here — but E09-REQ-13 (story 9.3) makes `Disconnected` latch
        // the target unavailable: the sink contract says that error means
        // the worker died or the connection is gone. Full and the bare
        // `false` do not latch.
        let press_accepted = match self.get_kvm_sink_mut().map(|sink| sink.key_down_with_key_text(code, mod_byte, key_text)) {
            Some(Ok(true)) => true,
            Some(Err(SinkError::Disconnected)) => {
                warn!("KVM: channel DISCONNECTED — target unavailable");
                self.mark_target_unavailable();
                false
            }
            _ => false,
        };
        // An ACCEPTED press report replaced the target's keyboard state —
        // but only when the sink's presses replace state: a VNC press
        // does not (RFB KeyEvents accumulate; the server holds the key
        // until released), so a pending VNC release is not stale and must
        // survive. CH9329's SendKeys does replace state (plan P12).
        let replaces_state = self
            .get_kvm_sink()
            .map_or(true, |sink| sink.press_replaces_state());
        let (release_all, key_release, mouse_buttons) = apply_key_press_supersede(
            press_accepted && replaces_state,
            self.pending_release_all,
            self.pending_key_release,
        );
        self.pending_release_all = release_all;
        self.pending_key_release = key_release;
        if mouse_buttons {
            // The superseded ReleaseAll also owned the mouse-button
            // release: re-send the (now all-up) button mask so the
            // target's mouse buttons are not left stuck down.
            // Enqueued on the pending button queue — the retry
            // path in about_to_wait sends it in order.
            self.enqueue_pending_button_mask();
        }
    }

    /// Forward a key release to the target, clearing its latched key state.
    /// This is a must-deliver command: if Full, set pending flag for retry.
    pub(super) fn forward_kvm_key_release(&mut self, code: winit::keyboard::KeyCode) {
        let mut mod_byte = self.input_manager.modifiers().to_mod_byte();
        // As in `forward_kvm_key_press`: the GUI bit while a swallowed
        // Windows key is forwarded as held (task G, 6.2).
        if self.hook_win != 0 {
            mod_byte |= 0x08;
        }
        if let Some(result) = self.get_kvm_sink_mut().map(|sink| sink.key_up(code, mod_byte)) {
            match result {
                Ok(_) => {
                    debug!("KVM: ReleaseKeys sent on key up");
                }
                Err(SinkError::Full) => {
                    debug!("KVM: ReleaseKeys channel FULL — will retry");
                    self.pending_key_release = true;
                }
                Err(SinkError::Disconnected) => {
                    warn!("KVM: channel DISCONNECTED — target unavailable");
                    self.mark_target_unavailable();
                }
            }
        }
    }
}
