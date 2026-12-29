//! Pure decision logic for the Windows low-level keyboard hook (plan-t12-system-keys.md, 6.2).
//!
//! No Windows APIs and no crates here: the hook callback (task H) feeds every key event
//! through [`HookLogic::on_key`] and the window side puts the two key paths back in order
//! with [`KeyOrder`]. Everything is `pub(crate)`; on non-Windows the module is unused
//! until the wiring tasks, hence the file-level allow below.

// The hook types are only used by the Windows-only wiring (tasks G and H); on other
// platforms nothing calls them yet, so silence the dead-code warnings there.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Added to the scan code of an extended key (Windows gives extended keys as 0xE0xx).
pub(crate) const EXTENDED: u16 = 0xE000;

/// Keys asked about when the hook starts: LWin, RWin, Tab, Esc, LCtrl, RCtrl.
pub(crate) const WATCHED_AT_START: [u16; 6] = [0x5B, 0x5C, 0x09, 0x1B, 0xA2, 0xA3];

// Virtual key codes the logic tracks.
const VK_LWIN: u16 = 0x5B;
const VK_RWIN: u16 = 0x5C;
const VK_TAB: u16 = 0x09;
const VK_ESC: u16 = 0x1B;
const VK_LCTRL: u16 = 0xA2;
const VK_RCTRL: u16 = 0xA3;

/// AltGr's made-up left Ctrl scan code: it must pass and must not count as Ctrl.
const SCAN_ALTGR_CTRL: u16 = 0x21D;

/// A press more than this long after the key's last event is a new press: the release
/// in between was lost (secure desktop, a full queue).
const REPEAT_WINDOW_MS: u64 = 2000;

/// How long a passed record may sit at the front of [`KeyOrder`'s] queue before winit
/// is assumed never to deliver it.
const GIVE_UP: Duration = Duration::from_millis(100);

/// One keyboard event as the hook callback sees it.
pub(crate) struct HookKey {
    pub vk: u16,
    pub scan: u16,
    pub up: bool,
    pub injected: bool,
    pub alt_down: bool,
    pub time_ms: u64,
}

/// What the rest of the app allows the hook to do right now.
/// `take_new`: may swallow a NEW press; `record`: tell the window about the key.
#[derive(Clone, Copy)]
pub(crate) struct Gate {
    pub take_new: bool,
    pub record: bool,
}

/// One key event recorded by the hook, in the order it happened.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Record {
    pub scan: u16,
    pub down: bool,
    pub swallowed: bool,
}

/// The hook's answer for one event.
pub(crate) struct Verdict {
    pub swallow: bool,
    pub record: Option<Record>,
}

/// Per candidate/Ctrl key: at most one entry, either ours (press swallowed) or the
/// system's (press passed), with the time of the key's last event.
#[derive(Clone, Copy)]
struct Held {
    ours: bool,
    last_ms: u64,
}

/// The tracked virtual key codes, in slot order (the array is indexed by this match,
/// so `on_key` never allocates and never hashes). Slots 4 and 5 are the Ctrl keys.
fn slot(vk: u16) -> Option<usize> {
    match vk {
        VK_LWIN => Some(0),
        VK_RWIN => Some(1),
        VK_TAB => Some(2),
        VK_ESC => Some(3),
        VK_LCTRL => Some(4),
        VK_RCTRL => Some(5),
        _ => None,
    }
}

/// A record, only when the gate asks for one.
fn record(gate_record: bool, scan: u16, down: bool, swallowed: bool) -> Option<Record> {
    gate_record.then_some(Record {
        scan,
        down,
        swallowed,
    })
}

/// Decides, per key event, whether the hook swallows it and what the window hears about it.
///
/// Candidates are the Windows keys (0x5B, 0x5C), Tab (0x09) and Esc (0x1B); Ctrl
/// (0xA2, 0xA3) is tracked because Esc is swallowed while a Ctrl entry exists. State
/// lives on the hook thread: no lock, no log, no allocation in [`HookLogic::on_key`].
#[derive(Default)]
pub(crate) struct HookLogic {
    held: [Option<Held>; 8],
}

impl HookLogic {
    /// One key event from the hook callback.
    pub(crate) fn on_key(&mut self, key: HookKey, gate: Gate) -> Verdict {
        // AltGr's made-up left Ctrl: pass, no record, no state change.
        if key.scan == SCAN_ALTGR_CTRL {
            return Verdict {
                swallow: false,
                record: None,
            };
        }
        // Injected keys (remote tools, on-screen keyboard) never change our state.
        if key.injected {
            return Verdict {
                swallow: false,
                record: record(gate.record, key.scan, !key.up, false),
            };
        }
        let my_slot = slot(key.vk);
        if key.up {
            // Release: ours -> remove and swallow; otherwise pass and drop any System
            // entry, so its repeats can never be swallowed from now on.
            if let Some(i) = my_slot {
                if let Some(h) = self.held[i] {
                    self.held[i] = None;
                    if h.ours {
                        return Verdict {
                            swallow: true,
                            record: record(gate.record, key.scan, false, true),
                        };
                    }
                }
            }
            return Verdict {
                swallow: false,
                record: record(gate.record, key.scan, false, false),
            };
        }
        // Press: a tracked key seen again within the window is a repeat.
        if let Some(i) = my_slot {
            if let Some(h) = self.held[i] {
                if key.time_ms.saturating_sub(h.last_ms) <= REPEAT_WINDOW_MS {
                    self.held[i] = Some(Held {
                        ours: h.ours,
                        last_ms: key.time_ms,
                    });
                    if h.ours {
                        // A repeat of a swallowed key is swallowed and not recorded:
                        // the window has already seen the press.
                        return Verdict {
                            swallow: true,
                            record: None,
                        };
                    }
                    return Verdict {
                        swallow: false,
                        record: record(gate.record, key.scan, true, false),
                    };
                }
                // Stale: its release was lost. Drop it; the press below is new.
                self.held[i] = None;
            }
        }
        // A new press is swallowed only when it is wanted and the app allows it.
        // Esc is wanted while a Ctrl entry (slots 4 and 5) exists, ours or the system's.
        let ctrl_held = self.held[4].is_some() || self.held[5].is_some();
        let wanted = match key.vk {
            VK_LWIN | VK_RWIN => true,
            VK_TAB => key.alt_down,
            VK_ESC => key.alt_down || ctrl_held,
            _ => false,
        };
        if wanted && gate.take_new {
            if let Some(i) = my_slot {
                self.held[i] = Some(Held {
                    ours: true,
                    last_ms: key.time_ms,
                });
            }
            return Verdict {
                swallow: true,
                record: record(gate.record, key.scan, true, true),
            };
        }
        // Pass. Candidates and Ctrl are remembered as System so their repeats and
        // release are never swallowed (e.g. Tab pressed alone, then Alt pressed while
        // Tab repeats).
        if let Some(i) = my_slot {
            self.held[i] = Some(Held {
                ours: false,
                last_ms: key.time_ms,
            });
        }
        Verdict {
            swallow: false,
            record: record(gate.record, key.scan, true, false),
        }
    }

    /// The hook just started: drop stale entries, hand keys already down to the system.
    ///
    /// Keys down when the hook starts are the system's until released, except ones we
    /// already hold (an Ours entry survives: its repeats and release are still ours).
    pub(crate) fn start(&mut self, held_by_system: &[u16], now_ms: u64) {
        for entry in self.held.iter_mut() {
            if let Some(h) = *entry {
                if now_ms.saturating_sub(h.last_ms) > REPEAT_WINDOW_MS {
                    *entry = None;
                }
            }
        }
        for entry in self.held.iter_mut() {
            if let Some(h) = *entry {
                if !h.ours {
                    *entry = None;
                }
            }
        }
        for &vk in held_by_system {
            if let Some(i) = slot(vk) {
                if !self.held[i].is_some_and(|h| h.ours) {
                    self.held[i] = Some(Held {
                        ours: false,
                        last_ms: now_ms,
                    });
                }
            }
        }
    }

    /// Forget everything (the hook is going away, or control ended).
    pub(crate) fn clear(&mut self) {
        self.held = [None; 8];
    }

    /// True while a key whose press this hook swallowed is still down.
    pub(crate) fn holds_any(&self) -> bool {
        self.held.iter().any(|h| h.is_some_and(|h| h.ours))
    }
}

/// Puts the two paths of keys back in order.
///
/// The hook records EVERY key in order; the window also gets the passed ones from
/// winit. [`KeyOrder::before`] sends the swallowed keys recorded before a winit
/// delivery; [`KeyOrder::idle`] sends the leading swallowed keys and gives up a
/// passed key winit never delivers after 100 ms.
#[derive(Default)]
pub(crate) struct KeyOrder {
    queue: VecDeque<Record>,
    waiting_since: Option<Instant>,
}

impl KeyOrder {
    /// The hook recorded one event.
    pub(crate) fn push(&mut self, record: Record) {
        self.queue.push_back(record);
    }

    /// winit delivered a key: append to `out` the swallowed keys recorded before it.
    ///
    /// Finds the first passed record with that scan and direction. None: nothing
    /// changes. Found: every swallowed record in front of it is sent first (in order),
    /// the passed records in front of it are dropped (winit already delivered them),
    /// and the matched record is dropped.
    pub(crate) fn before(&mut self, scan: u16, down: bool, out: &mut Vec<Record>) {
        let Some(pos) = self
            .queue
            .iter()
            .position(|r| !r.swallowed && r.scan == scan && r.down == down)
        else {
            return;
        };
        for rec in self.queue.drain(..=pos) {
            if rec.swallowed {
                out.push(rec);
            }
        }
        // Draining up to and including `pos` always removes the front record, so the
        // front changed: the idle timer starts over for whatever is at the front now.
        self.waiting_since = None;
    }

    /// The window has handled all waiting events: append the leading swallowed keys.
    ///
    /// If a passed record is then at the front, winit may still deliver it; the first
    /// time it is seen there its time is remembered, and once it has been at the front
    /// for 100 ms or more it is given up (winit never delivered it). The remembered
    /// time resets whenever the front changes.
    pub(crate) fn idle(&mut self, now: Instant, out: &mut Vec<Record>) {
        loop {
            while self.queue.front().is_some_and(|r| r.swallowed) {
                if let Some(rec) = self.queue.pop_front() {
                    out.push(rec);
                }
            }
            if self.queue.front().is_none() {
                // Nothing waiting: the front (nothing) changed, so the timer resets.
                self.waiting_since = None;
                return;
            }
            match self.waiting_since {
                None => self.waiting_since = Some(now),
                Some(since) => {
                    if now.duration_since(since) >= GIVE_UP {
                        // winit never delivered it: give it up and look at the new front.
                        self.queue.pop_front();
                        self.waiting_since = None;
                    } else {
                        return;
                    }
                }
            }
        }
    }

    /// Forget the queue (control ended, window closed).
    pub(crate) fn clear(&mut self) {
        self.queue.clear();
        self.waiting_since = None;
    }
}

#[cfg(test)]
#[path = "hook_logic_tests.rs"]
mod tests;
