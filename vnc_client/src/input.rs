//! The input path of a VNC source (story 9.3): one [`VncInputSlot`] per
//! source, held by both sides of the process.
//!
//! The window side (`VncSink`, story 9.3 task 4) and the capture side
//! (`main.rs`, task 6) both hold the slot through a [`VncInputRegistry`]
//! keyed by the source's stable key. The capture thread calls
//! [`VncInputSlot::begin_connection`] before starting a driver — that bumps
//! a generation number and closes the slot — and the driver, after login and
//! the start-of-connection releases, calls [`VncInputSlot::go_online`],
//! which creates a fresh bounded channel and installs its sender only when
//! the generation is still current. Every driver-side call carries its
//! generation and is ignored when stale, so a dying driver can never touch
//! a newer connection (INV-2): an old generation may send releases while it
//! shuts down, never presses.
//!
//! The slot also remembers what may be held on the remote server — keysyms
//! and the button mask — across connections, so the next connection can
//! release everything the previous one may have left down (E09-REQ-12).
//!
//! INV-1: every method here is synchronous and holds one `std` mutex only
//! for a few instructions — the window side never awaits on the slot, and
//! the sends it performs are `try_send` (never blocking).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::mpsc;

/// Capacity of the window→driver input channel created by
/// [`VncInputSlot::go_online`]. Bounded so a saturated channel surfaces as
/// a refused send the window can retry (INV-1), while being large enough
/// that ordinary typing and pointer traffic never hits it.
const INPUT_CHANNEL_CAPACITY: usize = 64;

/// One message from the window side to the driver of a VNC connection.
///
/// The driver is the only sender of `client.input` calls (INV-1 / plan P12:
/// vnc-rs' `recv_event` holds the client mutex across its await, so input
/// is sent only from the task that also receives events), and it interprets
/// each message per the story 9.3 I/O matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VncInput {
    /// Press or release one key, as an X11 keysym (US layout). `down` is
    /// true for a press.
    Key {
        /// The X11 keysym to send (e.g. `0x61` for `a`).
        keysym: u32,
        /// `true` for press, `false` for release.
        down: bool,
    },
    /// An absolute pointer move in window coordinates, scaled by the driver
    /// to the remote screen size. `ref_w`/`ref_h` are the window dimensions
    /// the coordinates are relative to; either 0 means "ignore" (the matrix
    /// row "Pointer").
    Pointer {
        /// X in window coordinates.
        x: u16,
        /// Y in window coordinates.
        y: u16,
        /// The window width `x` is relative to (0 → ignore).
        ref_w: u16,
        /// The window height `y` is relative to (0 → ignore).
        ref_h: u16,
    },
    /// A button-mask change at the pointer position. `rfb_mask` uses the
    /// RFB bit order (left 1, middle 2, right 4), not the HID order the
    /// window sends. `pointer` carries the position the buttons belong to
    /// when the move that carried it was refused (channel above half-full,
    /// plan P8); the driver scales it with the position update.
    Buttons {
        /// The RFB button mask to send (bits: left 1, middle 2, right 4).
        rfb_mask: u8,
        /// The window-relative position to send with the mask, if any.
        pointer: Option<PointerPos>,
    },
    /// A scroll-wheel burst. RFB has no wheel message: the driver presses
    /// and releases button 4 (up) or 5 (down) per notch, keeping the
    /// current mask. Positive is up (toward the user), matching the signed
    /// wheel value the window forwards; the magnitude is the number of
    /// notches (the window maps `max(1, |wheel| / 4)`, at most 10).
    Wheel {
        /// Signed notch count: positive up (button 4), negative down
        /// (button 5). Zero is a no-op.
        notches: i8,
    },
    /// Release every key the slot records as possibly held (keys, not
    /// buttons). The window sends this when a `key_up` was refused `Full`
    /// and its owed-release retry fires; the driver expands it from the
    /// held set and clears the held keys afterwards.
    ReleaseKeys,
    /// Release everything: every modifier keysym, every held keysym and
    /// the button mask (a `PointerEvent` with mask 0). The driver clears
    /// the whole held set afterwards.
    ReleaseAll,
}

/// A window-relative pointer position plus the window size it is relative
/// to; the driver scales it to the remote screen before sending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerPos {
    /// X in window coordinates.
    pub x: u16,
    /// Y in window coordinates.
    pub y: u16,
    /// The window width `x` is relative to.
    pub ref_w: u16,
    /// The window height `y` is relative to.
    pub ref_h: u16,
}

/// Why a window-side [`VncInputSlot::try_send`] was refused.
///
/// Task 4's `VncSink` maps these onto the matrix's outcomes: `Offline` is
/// the `Disconnected` a press gets while the source is connecting, parked
/// or stopped, and `Full` is the `SinkError::Full` a must-deliver call
/// retries on. A pointer move refused `Full` is simply dropped so releases
/// keep room (matrix row "Mouse flood").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VncInputSendError {
    /// No live connection owns this generation: still connecting, parked,
    /// stopped, or a stale generation.
    Offline,
    /// The live channel is saturated.
    Full,
}

/// What one connection may have left down on the remote server.
#[derive(Debug, Default)]
struct SlotState {
    /// The current generation (plan P2): bumped by every
    /// [`VncInputSlot::begin_connection`]; every other call carries a gen
    /// and is ignored when it does not match.
    gen: u64,
    /// The sender of the live connection's input channel, `None` while the
    /// source is offline (connecting, parked or stopped).
    sender: Option<mpsc::Sender<VncInput>>,
    /// Keysyms that may be down on the server. Marked *before* the driver
    /// sends a press (vnc-rs' `input` returns once queued, plan P3) and
    /// cleared only after the matching release was sent. Survives
    /// connections so the next one releases them (E09-REQ-12).
    held_keys: Vec<u32>,
    /// The RFB button mask that may be down (same mark-before-send rule).
    held_mask: u8,
    /// The last pointer position in remote-screen coordinates, so the next
    /// connection can send its mask-0 pointer event there instead of a
    /// position the user never chose (plan P10: (0,0) can hit a macOS hot
    /// corner).
    last_pointer: Option<(u16, u16)>,
}

/// The one object the window side and the capture side share for a VNC
/// source: its generation, its live input sender, and what may be held on
/// the remote server.
///
/// Cheap to clone through an `Arc` (task 5 builds one [`VncSink`] on it;
/// task 6 hands the same arc to the capture thread).
#[derive(Debug, Default)]
pub struct VncInputSlot {
    state: Mutex<SlotState>,
}

/// Take the slot's mutex, recovering from a poisoned lock: the critical
/// sections here cannot panic, so a poisoned lock means another bug already
/// failed loudly — the slot's own bookkeeping stays consistent.
fn lock(state: &Mutex<SlotState>) -> std::sync::MutexGuard<'_, SlotState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl VncInputSlot {
    /// An offline slot with generation 0 and nothing held.
    pub fn new() -> Self {
        Self::default()
    }

    /// Begin a new connection for this source (plan P2): bump the
    /// generation and close the slot — the live sender, if any, drops, so
    /// the old driver's `recv` ends and its queued presses never reach the
    /// new connection (INV-2). The held set and last pointer survive: the
    /// new connection releases them first (E09-REQ-12).
    ///
    /// Returns the new generation, which every later driver-side call must
    /// carry.
    pub fn begin_connection(&self) -> u64 {
        let mut state = lock(&self.state);
        state.gen = state.gen.wrapping_add(1);
        state.sender = None;
        state.gen
    }

    /// Bring generation `gen` online: create a fresh bounded input channel
    /// and install its sender — but only while `gen` is still current. A
    /// stale generation (a newer `begin_connection` ran) gets `None` and
    /// installs nothing, so a dying driver can never hand input to a newer
    /// connection (INV-2).
    pub fn go_online(&self, gen: u64) -> Option<mpsc::Receiver<VncInput>> {
        let mut state = lock(&self.state);
        if state.gen != gen {
            return None;
        }
        let (tx, rx) = mpsc::channel(INPUT_CHANNEL_CAPACITY);
        state.sender = Some(tx);
        Some(rx)
    }

    /// End generation `gen`: close the slot (drop the sender) so the window
    /// side sees the source as offline. Ignored when `gen` is stale — a
    /// dying driver's `end` must never close a newer connection's slot
    /// (plan P2).
    pub fn end(&self, gen: u64) {
        let mut state = lock(&self.state);
        if state.gen == gen {
            state.sender = None;
        }
    }

    /// Record that `keysym` may now be down on the server (plan P3: mark
    /// before the send, because `client.input` returns once queued). No-op
    /// when `gen` is stale.
    pub fn record_key_held(&self, gen: u64, keysym: u32) {
        let mut state = lock(&self.state);
        if state.gen != gen {
            return;
        }
        if !state.held_keys.contains(&keysym) {
            state.held_keys.push(keysym);
        }
    }

    /// Record that `keysym` is down no more (after its release was sent).
    /// No-op when `gen` is stale.
    pub fn clear_key_held(&self, gen: u64, keysym: u32) {
        let mut state = lock(&self.state);
        if state.gen != gen {
            return;
        }
        state.held_keys.retain(|k| *k != keysym);
    }

    /// Record the RFB button mask that may be down (plan P3: mark before
    /// the send). No-op when `gen` is stale.
    pub fn record_mask(&self, gen: u64, mask: u8) {
        let mut state = lock(&self.state);
        if state.gen == gen {
            state.held_mask = mask;
        }
    }

    /// Record the last pointer position in remote-screen coordinates. No-op
    /// when `gen` is stale.
    pub fn record_pointer(&self, gen: u64, x: u16, y: u16) {
        let mut state = lock(&self.state);
        if state.gen == gen {
            state.last_pointer = Some((x, y));
        }
    }

    /// Clear the held keys and the held mask (after everything was
    /// released). The last pointer stays: it is a position, not a held
    /// state. No-op when `gen` is stale.
    pub fn clear_held(&self, gen: u64) {
        let mut state = lock(&self.state);
        if state.gen == gen {
            state.held_keys.clear();
            state.held_mask = 0;
        }
    }

    /// Snapshot of what may be held: the held keysyms and the button mask.
    /// `None` when `gen` is stale. The driver uses this for the
    /// start-of-connection releases and its stop-path releases.
    pub fn held_state(&self, gen: u64) -> Option<(Vec<u32>, u8)> {
        let state = lock(&self.state);
        if state.gen != gen {
            return None;
        }
        Some((state.held_keys.clone(), state.held_mask))
    }

    /// The last pointer position in remote-screen coordinates, if any.
    /// `None` when `gen` is stale or no position was ever recorded.
    pub fn last_pointer(&self, gen: u64) -> Option<(u16, u16)> {
        let state = lock(&self.state);
        if state.gen != gen {
            return None;
        }
        state.last_pointer
    }

    /// Send one message to the live driver without ever blocking (INV-1).
    /// The generation check and the send happen under the one slot mutex,
    /// so a sender swap cannot race them (plan P3). `Err(Offline)` when
    /// `gen` is stale or no connection is online; `Err(Full)` when the live
    /// channel is saturated. This is the one path the window side uses to
    /// reach the driver; task 4's `VncSink` wraps it.
    pub fn try_send(&self, gen: u64, msg: VncInput) -> Result<(), VncInputSendError> {
        let state = lock(&self.state);
        if state.gen != gen {
            return Err(VncInputSendError::Offline);
        }
        match &state.sender {
            None => Err(VncInputSendError::Offline),
            Some(tx) => tx.try_send(msg).map_err(|err| match err {
                mpsc::error::TrySendError::Full(_) => VncInputSendError::Full,
                // The sender closed between the check and the send: the
                // connection went away, which is offline to the window.
                mpsc::error::TrySendError::Closed(_) => VncInputSendError::Offline,
            }),
        }
    }
}

/// Ends a connection's claim on a slot when it goes out of scope: its
/// `Drop` calls [`VncInputSlot::end`] with the driver's generation, so the
/// slot closes even when the session ends through a path that forgot (plan
/// P2 — a provider drop does not join the driver thread).
#[derive(Debug)]
pub struct ConnectionGuard {
    slot: Arc<VncInputSlot>,
    gen: u64,
}

impl ConnectionGuard {
    /// Take a claim on `slot` for generation `gen`. When the guard drops,
    /// the slot is ended for that generation — and only for that generation:
    /// a newer connection is untouched.
    pub fn new(slot: Arc<VncInputSlot>, gen: u64) -> Self {
        Self { slot, gen }
    }

    /// The generation this guard stands for.
    pub fn generation(&self) -> u64 {
        self.gen
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.slot.end(self.gen);
    }
}

/// The source-key → slot map both sides of a VNC source share (plan P1):
/// one slot per source, keyed by the source's stable key (`device.id`,
/// falling back to `host:port`). A slot that was removed (target gone) is
/// never handed to a new target; its last holder's releases drain on their
/// own and nothing else enters its channel.
#[derive(Debug, Default)]
pub struct VncInputRegistry {
    slots: Mutex<HashMap<String, Arc<VncInputSlot>>>,
}

impl VncInputRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// The slot for `key`, creating it when absent. Both sides of a source
    /// (the window's sink and the capture thread's driver) get the same
    /// slot, so `same_channel` (same slot) is what the window compares.
    pub fn slot_for(&self, key: &str) -> Arc<VncInputSlot> {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        slots
            .entry(key.to_string())
            .or_insert_with(|| Arc::new(VncInputSlot::new()))
            .clone()
    }

    /// Remove and return the slot for `key` (`None` when it was already
    /// gone). The removed slot stays alive through any `Arc` clones the
    /// old target still holds; nothing new reaches it.
    pub fn remove(&self, key: &str) -> Option<Arc<VncInputSlot>> {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        slots.remove(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plan task 1 unit tests: stale generation ignored, offline closes the
    /// sender, guard drop ends (INV-2, E09-REQ-13).
    #[test]
    fn stale_generation_is_ignored_everywhere() {
        let slot = VncInputSlot::new();
        let gen1 = slot.begin_connection();
        assert!(slot.go_online(gen1).is_some());

        // A newer connection replaces gen1: its calls must not touch gen1's
        // state any more (INV-2).
        let gen2 = slot.begin_connection();
        assert_ne!(gen1, gen2);
        assert!(slot.go_online(gen1).is_none(), "stale go_online installs nothing");
        slot.record_key_held(gen1, 0x61);
        slot.record_mask(gen1, 1);
        slot.record_pointer(gen1, 10, 20);
        slot.clear_key_held(gen1, 0x61);
        slot.clear_held(gen1);
        slot.end(gen1);
        assert!(slot.held_state(gen1).is_none(), "stale reads are refused");
        assert!(slot.last_pointer(gen1).is_none(), "stale reads are refused");

        // The live generation still works, untouched by the stale calls.
        let held = slot.held_state(gen2).expect("live gen reads");
        assert!(held.0.is_empty() && held.1 == 0, "stale writes changed nothing");
        slot.record_key_held(gen2, 0x62);
        slot.record_mask(gen2, 4);
        slot.record_pointer(gen2, 3, 4);
        let held = slot.held_state(gen2).expect("live gen reads");
        assert_eq!(held.0, vec![0x62]);
        assert_eq!(held.1, 4);
        assert_eq!(slot.last_pointer(gen2), Some((3, 4)));
    }

    #[test]
    fn begin_connection_closes_the_sender() {
        let slot = VncInputSlot::new();
        let gen = slot.begin_connection();
        let mut rx = slot.go_online(gen).expect("go_online gives a receiver");
        // The receiver is live: nothing queued, but not disconnected.
        assert!(matches!(rx.try_recv(), Err(mpsc::error::TryRecvError::Empty)));

        // Beginning a new connection closes the slot: the old receiver
        // disconnects without ever seeing a message.
        slot.begin_connection();
        assert!(
            matches!(rx.try_recv(), Err(mpsc::error::TryRecvError::Disconnected)),
            "begin_connection must close the old sender"
        );
    }

    #[test]
    fn end_closes_the_sender_for_its_generation_only() {
        let slot = VncInputSlot::new();
        let gen = slot.begin_connection();
        let mut rx = slot.go_online(gen).expect("go_online gives a receiver");
        slot.end(gen);
        assert!(
            matches!(rx.try_recv(), Err(mpsc::error::TryRecvError::Disconnected)),
            "end must close the sender"
        );
    }

    #[test]
    fn guard_drop_ends_the_connection() {
        let slot = Arc::new(VncInputSlot::new());
        let gen = slot.begin_connection();
        let mut rx = slot.go_online(gen).expect("go_online gives a receiver");
        // Something may be held when the connection ends; the record must
        // survive so the next connection releases it (E09-REQ-12).
        slot.record_key_held(gen, 0xffe3);
        {
            let guard = ConnectionGuard::new(Arc::clone(&slot), gen);
            assert_eq!(guard.generation(), gen);
        }
        assert!(
            matches!(rx.try_recv(), Err(mpsc::error::TryRecvError::Disconnected)),
            "dropping the guard must end the connection"
        );
        // Ending closes the sender but keeps the generation current, so the
        // held record stays readable for the next connection.
        let held = slot.held_state(gen).expect("held record survives end");
        assert_eq!(held.0, vec![0xffe3]);
    }

    #[test]
    fn stale_guard_drop_leaves_a_new_connection_alone() {
        // Plan INV-2: A's old driver ends after the new connection to A went
        // online — the old guard's drop must not close the new slot.
        let slot = Arc::new(VncInputSlot::new());
        let gen_old = slot.begin_connection();
        let rx_old = slot.go_online(gen_old).expect("first connection online");
        let gen_new = slot.begin_connection();
        let mut rx_new = slot.go_online(gen_new).expect("second connection online");

        drop(rx_old);
        {
            let _stale_guard = ConnectionGuard::new(Arc::clone(&slot), gen_old);
        } // stale drop: end(gen_old) is a no-op

        assert!(
            slot.held_state(gen_new).is_some(),
            "the new connection stays online"
        );
        assert!(
            matches!(rx_new.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
            "the new connection's channel is untouched"
        );
    }

    #[test]
    fn held_set_and_pointer_survive_connections() {
        // E09-REQ-12: what a connection may have left down is released by
        // the next one; the slot is where that record lives.
        let slot = VncInputSlot::new();
        let gen1 = slot.begin_connection();
        slot.go_online(gen1).expect("online");
        slot.record_key_held(gen1, 0x61);
        slot.record_key_held(gen1, 0xffe3);
        slot.record_key_held(gen1, 0x61); // no duplicates
        slot.record_mask(gen1, 1);
        slot.record_pointer(gen1, 100, 200);
        slot.clear_key_held(gen1, 0x61);

        let gen2 = slot.begin_connection(); // the drop-and-reconnect
        let held = slot.held_state(gen2).expect("live gen reads");
        assert_eq!(held.0, vec![0xffe3], "the held set crosses connections");
        assert_eq!(held.1, 1, "the held mask crosses connections");
        assert_eq!(slot.last_pointer(gen2), Some((100, 200)));

        slot.clear_held(gen2);
        let held = slot.held_state(gen2).expect("live gen reads");
        assert!(held.0.is_empty() && held.1 == 0);
        assert_eq!(
            slot.last_pointer(gen2),
            Some((100, 200)),
            "the pointer is not a held state"
        );
    }

    #[test]
    fn registry_hands_out_one_slot_per_key() {
        let registry = VncInputRegistry::new();
        let a1 = registry.slot_for("source-a");
        let a2 = registry.slot_for("source-a");
        let b = registry.slot_for("source-b");
        assert!(Arc::ptr_eq(&a1, &a2), "same key, same slot");
        assert!(!Arc::ptr_eq(&a1, &b), "different keys, different slots");

        // A removed target's entry is gone; a new source with the same key
        // gets a fresh slot, never the removed one's state.
        let removed = registry.remove("source-a").expect("entry existed");
        assert!(registry.remove("source-a").is_none(), "removed twice");
        let a3 = registry.slot_for("source-a");
        assert!(!Arc::ptr_eq(&removed, &a3), "a removed slot is never reused");
        // The removed slot still answers its own holder — its releases
        // drain on their own (INV-2, two-source row).
        assert!(removed.held_state(removed.begin_connection()).is_some());
    }
}