//! The input path of a remote source (VNC, SPICE; story 9.3): one [`InputSlot`] per
//! source, held by both sides of the process.
//!
//! The window side (`RemoteSink`, story 9.3 task 4) and the capture side
//! (`main.rs`, task 6) both hold the slot through an [`InputRegistry`]
//! keyed by the source's stable key. The capture thread calls
//! [`InputSlot::begin_connection`] before starting a driver — that bumps
//! a generation number and closes the slot — and the driver, after login and
//! the start-of-connection releases, calls [`InputSlot::go_online`],
//! which creates a fresh bounded channel and installs its sender only when
//! the generation is still current. Every driver-side call carries its
//! generation and is ignored when stale, so a dying driver can never touch
//! a newer connection (INV-2): an old generation may send releases while it
//! shuts down, never presses.
//!
//! The slot also remembers what may be held on the remote server — keys
//! and the button mask — across connections, so the next connection can
//! release everything the previous one may have left down (E09-REQ-12).
//!
//! INV-1: every method here is synchronous and holds one `std` mutex only
//! for a few instructions — the window side never awaits on the slot, and
//! the sends it performs are `try_send` (never blocking).

pub mod timer_precision;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::mpsc;

/// Capacity of the window→driver input channel created by
/// [`InputSlot::go_online`]. Bounded so a saturated channel surfaces as
/// a refused send the window can retry (INV-1), while being large enough
/// that ordinary typing and pointer traffic never hits it.
const INPUT_CHANNEL_CAPACITY: usize = 64;

/// One message from the window side to the driver of a connection.
///
/// The driver is the only sender of `client.input` calls (INV-1 / plan P12:
/// vnc-rs' `recv_event` holds the client mutex across its await, so input
/// is sent only from the task that also receives events), and it interprets
/// each message per the story 9.3 I/O matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteInput {
    /// Press or release one key, in the driver's numbers. `down` is
    /// true for a press.
    Key {
        /// The key in the driver's own numbers: an X11 code for VNC
        /// (`0x61` for `a`).
        code: u32,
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
    /// Relative pointer motion since the last report, for a server that
    /// takes no positions (SPICE in server mouse mode, matrix row M2). The
    /// guest's own pointer accumulates the deltas. Coalesced by adding —
    /// see [`coalesce`].
    Motion {
        /// Pixels moved right since the last report.
        dx: i32,
        /// Pixels moved down since the last report.
        dy: i32,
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
    /// Release everything: every modifier code, every held code and
    /// the button mask (a `PointerEvent` with mask 0). The driver clears
    /// the whole held set afterwards.
    ReleaseAll,
}

/// Private PC scancode (SPICE): Pause is two codes at once; the driver expands it, so the
/// held record keeps one entry.
pub const PAUSE: u32 = 0x1_0000;

/// PC set 1 codes of the eight modifiers (SPICE), released at the start of
/// every connection.
pub const MODIFIERS: [u32; 8] = [0x2a, 0x36, 0x1d, 0x11d, 0x38, 0x138, 0x15b, 0x15c];

/// Collapse a drained batch in place: adjacent [`RemoteInput::Motion`]
/// messages become one with their sums (saturating), adjacent
/// [`RemoteInput::Pointer`] messages keep the last one; everything else and
/// all order stays. The VNC driver keeps its own coalescing for pointers;
/// this is the SPICE sink's (task 3), which also has motion to merge.
pub fn coalesce(batch: &mut Vec<RemoteInput>) {
    let mut out: Vec<RemoteInput> = Vec::with_capacity(batch.len());
    for msg in batch.drain(..) {
        match msg {
            RemoteInput::Motion { dx, dy } => match out.last_mut() {
                Some(RemoteInput::Motion { dx: prev_dx, dy: prev_dy }) => {
                    *prev_dx = prev_dx.saturating_add(dx);
                    *prev_dy = prev_dy.saturating_add(dy);
                }
                _ => out.push(RemoteInput::Motion { dx, dy }),
            },
            RemoteInput::Pointer { .. } => {
                if matches!(out.last(), Some(RemoteInput::Pointer { .. })) {
                    out.pop();
                }
                out.push(msg);
            }
            other => out.push(other),
        }
    }
    *batch = out;
}

/// How the window sends pointer moves to a source (story 10.5 task 1b).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PointerMode {
    /// Absolute positions: every move carries a window position the driver
    /// scales to the remote screen (VNC, SPICE client mouse mode).
    #[default]
    Absolute,
    /// Relative motion: every move carries the delta since the last report
    /// (SPICE server mouse mode); the server's own pointer accumulates it.
    Relative,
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

/// Why a window-side [`InputSlot::try_send`] was refused.
///
/// Task 4's `RemoteSink` maps these onto the matrix's outcomes: `Offline` is
/// the `Disconnected` a press gets while the source is connecting, parked
/// or stopped, and `Full` is the `SinkError::Full` a must-deliver call
/// retries on. A pointer move refused `Full` is simply dropped so releases
/// keep room (matrix row "Mouse flood").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputSendError {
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
    /// [`InputSlot::begin_connection`]; every other call carries a gen
    /// and is ignored when it does not match.
    gen: u64,
    /// The sender of the live connection's input channel, `None` while the
    /// source is offline (connecting, parked or stopped).
    sender: Option<mpsc::Sender<RemoteInput>>,
    /// Keysyms that may be down on the server. Marked *before* the driver
    /// sends a press (vnc-rs' `input` returns once queued, plan P3) and
    /// cleared only after the matching release was sent. Survives
    /// connections so the next one releases them (E09-REQ-12).
    held_keys: Vec<u32>,
    /// The RFB button mask that may be down (same mark-before-send rule).
    held_mask: u8,
    /// The keys that were down when the server last showed that it runs, and
    /// every key pressed since: what a release may have been lost for.
    touched_keys: Vec<u32>,
    /// The server may have dropped releases of the current connection.
    releases_lost: bool,
    /// How pointer moves reach this source; reset to
    /// [`PointerMode::Absolute`] by every [`InputSlot::begin_connection`].
    pointer_mode: PointerMode,
    /// The last pointer position in remote-screen coordinates, so the next
    /// connection can send its mask-0 pointer event there instead of a
    /// position the user never chose (plan P10: (0,0) can hit a macOS hot
    /// corner).
    last_pointer: Option<(u16, u16)>,
    /// How many messages are queued in the live channel (plan P8: the sink
    /// refuses pointer moves above half capacity so releases keep room).
    /// Incremented by every accepted [`InputSlot::try_send`], decremented
    /// by [`InputSlot::note_received`] when the driver drains a batch.
    queued: usize,
}

/// The one object the window side and the capture side share for a VNC
/// source: its generation, its live input sender, and what may be held on
/// the remote server.
///
/// Cheap to clone through an `Arc` (task 5 builds one [`RemoteSink`] on it;
/// task 6 hands the same arc to the capture thread).
#[derive(Debug, Default)]
pub struct InputSlot {
    state: Mutex<SlotState>,
}

/// Take the slot's mutex, recovering from a poisoned lock: the critical
/// sections here cannot panic, so a poisoned lock means another bug already
/// failed loudly — the slot's own bookkeeping stays consistent.
fn lock(state: &Mutex<SlotState>) -> std::sync::MutexGuard<'_, SlotState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl InputSlot {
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
        state.queued = 0;
        state.pointer_mode = PointerMode::Absolute;
        // Whatever was pressed may still be down: release all of it again.
        if std::mem::take(&mut state.releases_lost) {
            for code in std::mem::take(&mut state.touched_keys) {
                if !state.held_keys.contains(&code) {
                    state.held_keys.push(code);
                }
            }
            state.held_mask |= 7;
        }
        state.touched_keys.clear();
        state.gen
    }

    /// Say that the server of generation `gen` runs, as a new picture shows:
    /// the releases sent before this arrived. No-op when `gen` is stale.
    pub fn releases_arrived(&self, gen: u64) {
        let state = &mut *lock(&self.state);
        if state.gen == gen {
            state.touched_keys.clone_from(&state.held_keys);
        }
    }

    /// Say that the server of generation `gen` took no input for a while, as
    /// a paused virtual machine does: a release sent then is gone, so the
    /// next connection releases again every key that was down or pressed
    /// since [`InputSlot::releases_arrived`], and the three mouse buttons.
    /// No-op when `gen` is stale.
    pub fn releases_may_be_lost(&self, gen: u64) {
        let mut state = lock(&self.state);
        if state.gen == gen {
            state.releases_lost = true;
        }
    }

    /// Bring generation `gen` online: create a fresh bounded input channel
    /// and install its sender — but only while `gen` is still current. A
    /// stale generation (a newer `begin_connection` ran) gets `None` and
    /// installs nothing, so a dying driver can never hand input to a newer
    /// connection (INV-2).
    pub fn go_online(&self, gen: u64) -> Option<mpsc::Receiver<RemoteInput>> {
        let mut state = lock(&self.state);
        if state.gen != gen {
            return None;
        }
        let (tx, rx) = mpsc::channel(INPUT_CHANNEL_CAPACITY);
        state.sender = Some(tx);
        state.queued = 0;
        Some(rx)
    }

    /// The slot's current generation (plan P2). The window-side sink holds
    /// the slot across reconnects while the capture thread replaces the
    /// driver on every new connection, so it reads this on each operation
    /// and resets its per-connection state when the generation moves
    /// (matrix row *Auto-repeat*: the guard resets on each new connection).
    pub fn current_gen(&self) -> u64 {
        lock(&self.state).gen
    }

    /// End generation `gen`: close the slot (drop the sender) so the window
    /// side sees the source as offline. Ignored when `gen` is stale — a
    /// dying driver's `end` must never close a newer connection's slot
    /// (plan P2).
    pub fn end(&self, gen: u64) {
        let mut state = lock(&self.state);
        if state.gen == gen {
            state.sender = None;
            state.queued = 0;
        }
    }

    /// Record that `code` may now be down on the server (plan P3: mark
    /// before the send, because `client.input` returns once queued). No-op
    /// when `gen` is stale.
    pub fn record_key_held(&self, gen: u64, code: u32) {
        let mut state = lock(&self.state);
        if state.gen != gen {
            return;
        }
        if !state.held_keys.contains(&code) {
            state.held_keys.push(code);
        }
        if !state.touched_keys.contains(&code) {
            state.touched_keys.push(code);
        }
    }

    /// Record that `code` is down no more (after its release was sent).
    /// No-op when `gen` is stale.
    pub fn clear_key_held(&self, gen: u64, code: u32) {
        let mut state = lock(&self.state);
        if state.gen != gen {
            return;
        }
        state.held_keys.retain(|k| *k != code);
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

    /// Set how generation `gen` sends pointer moves (story 10.5 task 1b).
    /// No-op when `gen` is stale.
    pub fn set_pointer_mode(&self, gen: u64, mode: PointerMode) {
        let mut state = lock(&self.state);
        if state.gen == gen {
            state.pointer_mode = mode;
        }
    }

    /// The current pointer mode. Reset to [`PointerMode::Absolute`] by
    /// every [`InputSlot::begin_connection`]; the sink reads it per report
    /// so a mode change on the server takes effect at the next one (M3).
    pub fn pointer_mode(&self) -> PointerMode {
        lock(&self.state).pointer_mode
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

    /// Clear only the held keys, leaving the button mask intact (story 9.3
    /// review C2). Used when a `ReleaseKeys` command released the keys but a
    /// button is still down: the mask must survive so a later stop path (or
    /// the next connection's start releases) still lifts the button. No-op
    /// when `gen` is stale.
    pub fn clear_held_keys(&self, gen: u64) {
        let mut state = lock(&self.state);
        if state.gen == gen {
            state.held_keys.clear();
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
    /// reach the driver; task 4's `RemoteSink` wraps it.
    pub fn try_send(&self, gen: u64, msg: RemoteInput) -> Result<(), InputSendError> {
        let mut state = lock(&self.state);
        if state.gen != gen {
            return Err(InputSendError::Offline);
        }
        let result = match &state.sender {
            None => Err(InputSendError::Offline),
            Some(tx) => tx.try_send(msg).map_err(|err| match err {
                mpsc::error::TrySendError::Full(_) => InputSendError::Full,
                // The sender closed between the check and the send: the
                // connection went away, which is offline to the window.
                mpsc::error::TrySendError::Closed(_) => InputSendError::Offline,
            }),
        };
        if result.is_ok() {
            state.queued += 1;
        }
        result
    }

    /// Note that the driver of generation `gen` drained `count` messages
    /// off its input channel (plan P8: keeps [`InputSlot::queue_load`]
    /// honest so the sink's half-full move refusal tracks reality). No-op
    /// when `gen` is stale — a dying driver must not touch a newer
    /// connection's count.
    pub fn note_received(&self, gen: u64, count: usize) {
        let mut state = lock(&self.state);
        if state.gen == gen {
            state.queued = state.queued.saturating_sub(count);
        }
    }

    /// How full the live input channel is: `(queued, capacity)`, for the
    /// sink's half-full pointer-move refusal (plan P8). `None` when there is
    /// **no live connection** — a stale `gen`, or a current generation whose
    /// sender is gone (connecting, parked or stopped). Story 9.3 review C8:
    /// the window's `SetNetworkStatus` gate reads `is_some()` as "the active
    /// VNC sink is online", so an offline slot must answer `None` too, not
    /// just a stale one. The callers that gate on it (the mouse flush and
    /// `above_half_full`) already treat `None` as "nothing live to fill".
    pub fn queue_load(&self, gen: u64) -> Option<(usize, usize)> {
        let state = lock(&self.state);
        if state.gen != gen || state.sender.is_none() {
            return None;
        }
        Some((state.queued, INPUT_CHANNEL_CAPACITY))
    }
}

/// Ends a connection's claim on a slot when it goes out of scope: its
/// `Drop` calls [`InputSlot::end`] with the driver's generation, so the
/// slot closes even when the session ends through a path that forgot (plan
/// P2 — a provider drop does not join the driver thread).
#[derive(Debug)]
pub struct ConnectionGuard {
    slot: Arc<InputSlot>,
    gen: u64,
}

impl ConnectionGuard {
    /// Take a claim on `slot` for generation `gen`. When the guard drops,
    /// the slot is ended for that generation — and only for that generation:
    /// a newer connection is untouched.
    pub fn new(slot: Arc<InputSlot>, gen: u64) -> Self {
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
/// falling back to `host:port`). A slot stays for the life of the program, so
/// both sides always agree on it; what a dead connection left pressed is
/// released by the next one.
#[derive(Debug, Default)]
pub struct InputRegistry {
    slots: Mutex<HashMap<String, Arc<InputSlot>>>,
}

impl InputRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// The slot for `key`, creating it when absent. Both sides of a source
    /// (the window's sink and the capture thread's driver) get the same
    /// slot, so `same_channel` (same slot) is what the window compares.
    pub fn slot_for(&self, key: &str) -> Arc<InputSlot> {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        slots
            .entry(key.to_string())
            .or_insert_with(|| Arc::new(InputSlot::new()))
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plan task 1 unit tests: stale generation ignored, offline closes the
    /// sender, guard drop ends (INV-2, E09-REQ-13).
    #[test]
    fn stale_generation_is_ignored_everywhere() {
        let slot = InputSlot::new();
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

    /// Story 9.3 review C2: `clear_held_keys` clears the held keys and
    /// leaves the button mask intact, so a `ReleaseKeys` (which says nothing
    /// about buttons) never forgets a drag in progress. `clear_held` still
    /// clears both.
    #[test]
    fn clear_held_keys_keeps_the_button_mask() {
        let slot = InputSlot::new();
        let gen = slot.begin_connection();
        slot.record_key_held(gen, 0xffe3);
        slot.record_mask(gen, 1);

        slot.clear_held_keys(gen);
        let (keys, mask) = slot.held_state(gen).expect("live gen reads");
        assert!(keys.is_empty(), "the keys are released");
        assert_eq!(mask, 1, "the drag mask survives a ReleaseKeys");

        // A stale generation changes nothing.
        let newer = slot.begin_connection();
        slot.record_key_held(newer, 0x61);
        slot.record_mask(newer, 2);
        slot.clear_held_keys(gen);
        let (keys, mask) = slot.held_state(newer).expect("live gen reads");
        assert_eq!(keys, vec![0x61]);
        assert_eq!(mask, 2);

        // clear_held still clears keys and mask together.
        slot.clear_held(newer);
        let (keys, mask) = slot.held_state(newer).expect("live gen reads");
        assert!(keys.is_empty() && mask == 0);
    }

    #[test]
    fn begin_connection_closes_the_sender() {
        let slot = InputSlot::new();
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
        let slot = InputSlot::new();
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
        let slot = Arc::new(InputSlot::new());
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
        let slot = Arc::new(InputSlot::new());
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
        let slot = InputSlot::new();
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

    // Plan P8: queue_load is the real channel fill the sink's half-full
    // move refusal reads; it counts accepted sends and the driver's
    // drains, and never answers for a stale generation.
    #[test]
    fn queue_load_counts_sends_and_drains() {
        let slot = InputSlot::new();
        let gen = slot.begin_connection();
        let mut rx = slot.go_online(gen).expect("online");
        assert_eq!(slot.queue_load(gen), Some((0, 64)), "a fresh channel is empty");

        slot.try_send(gen, RemoteInput::Key { code: 0x61, down: true }).expect("first send");
        assert_eq!(slot.queue_load(gen), Some((1, 64)));
        slot.try_send(gen, RemoteInput::Key { code: 0x62, down: true }).expect("second send");
        assert_eq!(slot.queue_load(gen), Some((2, 64)));

        // The driver drains both, then the window sends again.
        assert_eq!(rx.try_recv().expect("first"), RemoteInput::Key { code: 0x61, down: true });
        assert_eq!(rx.try_recv().expect("second"), RemoteInput::Key { code: 0x62, down: true });
        slot.note_received(gen, 2);
        assert_eq!(slot.queue_load(gen), Some((0, 64)), "drains bring the count back");

        // note_received can never underflow below zero.
        slot.note_received(gen, 5);
        assert_eq!(slot.queue_load(gen), Some((0, 64)));

        // A stale generation is refused like every other stale call; a
        // current generation only answers while its channel is live (story
        // 9.3 review C8: an offline slot reports "no live connection").
        let gen2 = slot.begin_connection();
        assert_eq!(slot.queue_load(gen), None, "stale queue_load is refused");
        assert_eq!(
            slot.queue_load(gen2),
            None,
            "a generation that has not gone online has no live channel"
        );
        let _rx2 = slot.go_online(gen2).expect("gen2 goes online");
        assert_eq!(slot.queue_load(gen2), Some((0, 64)), "a live generation answers");
    }

    #[test]
    fn queue_load_survives_nothing_across_connections() {
        let slot = InputSlot::new();
        let gen1 = slot.begin_connection();
        let rx1 = slot.go_online(gen1).expect("online");
        slot.try_send(gen1, RemoteInput::Key { code: 0x61, down: true }).expect("send");
        assert_eq!(slot.queue_load(gen1), Some((1, 64)));

        // A reconnect closes the old channel: its queued messages are gone,
        // so the count resets instead of leaking into the new connection.
        let gen2 = slot.begin_connection();
        let rx2 = slot.go_online(gen2).expect("online again");
        assert_eq!(slot.queue_load(gen2), Some((0, 64)));

        // end() closes the channel too: with no live sender there is no
        // queue to count (story 9.3 review C8), and the next connection
        // starts clean.
        slot.try_send(gen2, RemoteInput::Key { code: 0x62, down: true }).expect("send");
        slot.end(gen2);
        assert_eq!(slot.queue_load(gen2), None, "an ended connection has no live channel");
        drop(rx1);
        drop(rx2);
    }

    /// Plan task 1b: `coalesce` merges adjacent motions by adding and keeps
    /// the last of adjacent pointers; everything else keeps its order.
    #[test]
    fn coalesce_is_a_table() {
        let motion = |dx: i32, dy: i32| RemoteInput::Motion { dx, dy };
        let pointer = |x: u16, y: u16| {
            RemoteInput::Pointer { x, y, ref_w: 800, ref_h: 600 }
        };
        let key = |code: u32| RemoteInput::Key { code, down: true };

        let cases: Vec<(Vec<RemoteInput>, Vec<RemoteInput>)> = vec![
            // Adjacent motions add up.
            (vec![motion(1, 2), motion(3, 4)], vec![motion(4, 6)]),
            (vec![motion(-5, 7), motion(2, -2), motion(1, 1)], vec![motion(-2, 6)]),
            // A button between two motions keeps them apart.
            (
                vec![motion(1, 0), key(0x61), motion(2, 0)],
                vec![motion(1, 0), key(0x61), motion(2, 0)],
            ),
            // Adjacent pointers keep the last one.
            (vec![pointer(1, 2), pointer(3, 4)], vec![pointer(3, 4)]),
            (vec![pointer(1, 1), pointer(2, 2), pointer(3, 3)], vec![pointer(3, 3)]),
            // Motion between pointers keeps all three.
            (
                vec![pointer(1, 1), motion(5, 5), pointer(2, 2)],
                vec![pointer(1, 1), motion(5, 5), pointer(2, 2)],
            ),
            // i32 overflow saturates.
            (vec![motion(i32::MAX, 0), motion(1, 0)], vec![motion(i32::MAX, 0)]),
            (vec![motion(i32::MIN, 0), motion(-1, 0)], vec![motion(i32::MIN, 0)]),
            // Everything else keeps its order.
            (
                vec![motion(1, 1), key(0x61), key(0x62), RemoteInput::Wheel { notches: 2 }],
                vec![motion(1, 1), key(0x61), key(0x62), RemoteInput::Wheel { notches: 2 }],
            ),
            (vec![], vec![]),
            (vec![key(0x61)], vec![key(0x61)]),
        ];
        for (input, expected) in cases {
            let mut batch = input.clone();
            coalesce(&mut batch);
            assert_eq!(batch, expected, "coalesce of {input:?}");
        }
    }

    /// Plan task 1b: the pointer mode defaults to Absolute, is set per
    /// generation, ignores a stale generation, and resets on a new
    /// connection.
    #[test]
    fn pointer_mode_lives_per_connection() {
        let slot = InputSlot::new();
        assert_eq!(slot.pointer_mode(), PointerMode::Absolute, "the default");

        let gen = slot.begin_connection();
        assert_eq!(slot.pointer_mode(), PointerMode::Absolute);
        slot.set_pointer_mode(gen, PointerMode::Relative);
        assert_eq!(slot.pointer_mode(), PointerMode::Relative, "set takes");

        // A newer connection resets the mode and makes `gen` stale.
        let newer = slot.begin_connection();
        assert_eq!(slot.pointer_mode(), PointerMode::Absolute, "begin_connection resets");
        slot.set_pointer_mode(gen, PointerMode::Relative);
        assert_eq!(slot.pointer_mode(), PointerMode::Absolute, "stale set is ignored");

        // The live generation can still set it.
        slot.set_pointer_mode(newer, PointerMode::Relative);
        assert_eq!(slot.pointer_mode(), PointerMode::Relative);
    }

    #[test]
    fn registry_hands_out_one_slot_per_key() {
        let registry = InputRegistry::new();
        let a1 = registry.slot_for("source-a");
        let a2 = registry.slot_for("source-a");
        let b = registry.slot_for("source-b");
        assert!(Arc::ptr_eq(&a1, &a2), "same key, same slot");
        assert!(!Arc::ptr_eq(&a1, &b), "different keys, different slots");
    }

    #[test]
    fn releases_that_may_be_lost_are_owed_again_to_the_next_connection_only() {
        let slot = InputSlot::new();
        let first = slot.begin_connection();
        slot.record_key_held(first, 30);
        slot.record_key_held(first, 31);
        slot.clear_key_held(first, 30);
        slot.releases_may_be_lost(first);
        // The old connection's later releases change nothing about that.
        slot.clear_held(first);
        let second = slot.begin_connection();
        assert_eq!(slot.held_state(second), Some((vec![30, 31], 7)));
        slot.clear_held(second);
        // Stale, and not carried into a third connection.
        slot.releases_may_be_lost(first);
        let third = slot.begin_connection();
        assert_eq!(slot.held_state(third), Some((vec![], 0)));
    }

    #[test]
    fn only_releases_since_the_last_sign_of_life_are_owed_again() {
        let slot = InputSlot::new();
        let first = slot.begin_connection();
        slot.record_key_held(first, 30);
        slot.clear_key_held(first, 30);
        slot.record_key_held(first, 31);
        // A picture: 30 was released for sure, 31 is still down.
        slot.releases_arrived(first);
        slot.clear_key_held(first, 31);
        slot.record_key_held(first, 32);
        slot.clear_key_held(first, 32);
        slot.releases_may_be_lost(first);
        let second = slot.begin_connection();
        assert_eq!(slot.held_state(second), Some((vec![31, 32], 7)));
        // Nothing of an earlier connection is kept for a later one.
        slot.clear_held(second);
        slot.record_key_held(second, 40);
        slot.clear_key_held(second, 40);
        let third = slot.begin_connection();
        slot.releases_may_be_lost(third);
        let fourth = slot.begin_connection();
        assert_eq!(slot.held_state(fourth), Some((vec![], 7)));
    }
}