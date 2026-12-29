//! Tests for the hook decision logic and the key-order queue.
//!
//! Every row of the "Hook key sequences" table of plan-t12-system-keys.md (6.2) is
//! covered here with real vk/scan values, plus the stale, queue-full and gate cases,
//! the KeyOrder cases and a property-like random-sequence test.

use super::{Gate, HookKey, HookLogic, KeyOrder, Record, Verdict, EXTENDED, WATCHED_AT_START};
use std::time::{Duration, Instant};

// Virtual key codes.
const VK_LWIN: u16 = 0x5B;
const VK_RWIN: u16 = 0x5C;
const VK_TAB: u16 = 0x09;
const VK_ESC: u16 = 0x1B;
const VK_LCTRL: u16 = 0xA2;
const VK_RCTRL: u16 = 0xA3;
const VK_ALT: u16 = 0x38;
const VK_SHIFT: u16 = 0xA0;
const VK_R: u16 = 0x2D;

// Set-1 scan codes; extended keys carry the 0xE000 bit like winit reports them.
const SCAN_LWIN: u16 = 0x5B | EXTENDED;
const SCAN_RWIN: u16 = 0x5C | EXTENDED;
const SCAN_TAB: u16 = 0x0F;
const SCAN_ESC: u16 = 0x01;
const SCAN_LCTRL: u16 = 0x1D;
const SCAN_RCTRL: u16 = 0x9D | EXTENDED;
const SCAN_ALT: u16 = 0x38;
const SCAN_SHIFT: u16 = 0x36;
const SCAN_R: u16 = 0x2D;

fn key(vk: u16, scan: u16, up: bool, time_ms: u64) -> HookKey {
    HookKey {
        vk,
        scan,
        up,
        injected: false,
        alt_down: false,
        time_ms,
    }
}

fn key_with_alt(vk: u16, scan: u16, up: bool, time_ms: u64, alt_down: bool) -> HookKey {
    HookKey {
        alt_down,
        ..key(vk, scan, up, time_ms)
    }
}

fn gate(take_new: bool, record: bool) -> Gate {
    Gate { take_new, record }
}

fn both() -> Gate {
    gate(true, true)
}

fn assert_record(v: &Verdict, scan: u16, down: bool, swallowed: bool) {
    let r = v
        .record
        .as_ref()
        .unwrap_or_else(|| panic!("expected a record, got none (swallow={})", v.swallow));
    assert_eq!(
        (r.scan, r.down, r.swallowed),
        (scan, down, swallowed),
        "wrong record"
    );
}

fn assert_passed(v: &Verdict, scan: u16, down: bool) {
    assert!(!v.swallow, "expected the key to pass");
    assert_record(v, scan, down, false);
}

fn assert_swallowed(v: &Verdict, scan: u16, down: bool) {
    assert!(v.swallow, "expected the key to be swallowed");
    assert_record(v, scan, down, true);
}

// The constants other code is written against.

#[test]
fn constants_match_the_documented_values() {
    assert_eq!(EXTENDED, 0xE000);
    assert_eq!(WATCHED_AT_START, [0x5B, 0x5C, 0x09, 0x1B, 0xA2, 0xA3]);
}

// Rows of the "Hook key sequences" table.

#[test]
fn alt_tab_swallows_the_tab_and_passes_the_alt() {
    let mut logic = HookLogic::default();
    let g = both();
    // Alt down: passes, recorded.
    let v = logic.on_key(key(VK_ALT, SCAN_ALT, false, 0), g);
    assert_passed(&v, SCAN_ALT, true);
    // Tab while Alt is down: swallowed.
    let v = logic.on_key(key_with_alt(VK_TAB, SCAN_TAB, false, 10, true), g);
    assert_swallowed(&v, SCAN_TAB, true);
    // Alt up: passes. Tab is still held (swallowed), so holds_any is true until it too
    // is released.
    let v = logic.on_key(key(VK_ALT, SCAN_ALT, true, 20), g);
    assert_passed(&v, SCAN_ALT, false);
    assert!(logic.holds_any(), "the swallowed Tab is still down");
    let v = logic.on_key(key(VK_TAB, SCAN_TAB, true, 30), g);
    assert_swallowed(&v, SCAN_TAB, false);
    assert!(!logic.holds_any());
}

#[test]
fn win_alone_is_swallowed_and_no_start_menu_opens() {
    let mut logic = HookLogic::default();
    let g = both();
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 0), g);
    assert_swallowed(&v, SCAN_LWIN, true);
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, true, 10), g);
    assert_swallowed(&v, SCAN_LWIN, false);
    assert!(!logic.holds_any());

    let mut logic = HookLogic::default();
    let v = logic.on_key(key(VK_RWIN, SCAN_RWIN, false, 0), g);
    assert_swallowed(&v, SCAN_RWIN, true);
    let v = logic.on_key(key(VK_RWIN, SCAN_RWIN, true, 10), g);
    assert_swallowed(&v, SCAN_RWIN, false);
}

#[test]
fn win_plus_r_swallows_the_win_and_passes_the_r() {
    let mut logic = HookLogic::default();
    let g = both();
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 0), g);
    assert_swallowed(&v, SCAN_LWIN, true);
    let v = logic.on_key(key(VK_R, SCAN_R, false, 10), g);
    assert_passed(&v, SCAN_R, true);
    let v = logic.on_key(key(VK_R, SCAN_R, true, 20), g);
    assert_passed(&v, SCAN_R, false);
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, true, 30), g);
    assert_swallowed(&v, SCAN_LWIN, false);
    assert!(!logic.holds_any());
}

#[test]
fn ctrl_esc_and_alt_esc_swallow_the_esc() {
    // Ctrl+Esc.
    let mut logic = HookLogic::default();
    let g = both();
    let v = logic.on_key(key(VK_LCTRL, SCAN_LCTRL, false, 0), g);
    assert_passed(&v, SCAN_LCTRL, true);
    let v = logic.on_key(key(VK_ESC, SCAN_ESC, false, 10), g);
    assert_swallowed(&v, SCAN_ESC, true);
    let v = logic.on_key(key(VK_ESC, SCAN_ESC, true, 20), g);
    assert_swallowed(&v, SCAN_ESC, false);
    let v = logic.on_key(key(VK_LCTRL, SCAN_LCTRL, true, 30), g);
    assert_passed(&v, SCAN_LCTRL, false);

    // Alt+Esc.
    let mut logic = HookLogic::default();
    let v = logic.on_key(key(VK_ALT, SCAN_ALT, false, 0), g);
    assert_passed(&v, SCAN_ALT, true);
    let v = logic.on_key(key_with_alt(VK_ESC, SCAN_ESC, false, 10, true), g);
    assert_swallowed(&v, SCAN_ESC, true);
    let v = logic.on_key(key_with_alt(VK_ESC, SCAN_ESC, true, 20, true), g);
    assert_swallowed(&v, SCAN_ESC, false);
    let v = logic.on_key(key(VK_ALT, SCAN_ALT, true, 30), g);
    assert_passed(&v, SCAN_ALT, false);

    // Right Ctrl also makes Esc wanted.
    let mut logic = HookLogic::default();
    let v = logic.on_key(key(VK_RCTRL, SCAN_RCTRL, false, 0), g);
    assert_passed(&v, SCAN_RCTRL, true);
    let v = logic.on_key(key(VK_ESC, SCAN_ESC, false, 10), g);
    assert_swallowed(&v, SCAN_ESC, true);
}

#[test]
fn tab_and_esc_alone_and_plain_modifiers_pass() {
    let mut logic = HookLogic::default();
    let g = both();
    // Tab alone passes, and its repeats pass too (it is remembered as System).
    let v = logic.on_key(key(VK_TAB, SCAN_TAB, false, 0), g);
    assert_passed(&v, SCAN_TAB, true);
    let v = logic.on_key(key(VK_TAB, SCAN_TAB, false, 10), g);
    assert_passed(&v, SCAN_TAB, true);
    let v = logic.on_key(key(VK_TAB, SCAN_TAB, true, 20), g);
    assert_passed(&v, SCAN_TAB, false);
    // Esc alone passes.
    let v = logic.on_key(key(VK_ESC, SCAN_ESC, false, 30), g);
    assert_passed(&v, SCAN_ESC, true);
    let v = logic.on_key(key(VK_ESC, SCAN_ESC, true, 40), g);
    assert_passed(&v, SCAN_ESC, false);
    // Shift, Ctrl, Alt pass.
    for (vk, scan) in [(VK_SHIFT, SCAN_SHIFT), (VK_LCTRL, SCAN_LCTRL), (VK_ALT, SCAN_ALT)] {
        let v = logic.on_key(key(vk, scan, false, 50), g);
        assert_passed(&v, scan, true);
        let v = logic.on_key(key(vk, scan, true, 60), g);
        assert_passed(&v, scan, false);
    }
}

#[test]
fn win_held_at_start_passes_until_released() {
    let mut logic = HookLogic::default();
    let g = both();
    logic.start(&[VK_LWIN], 0);
    // The held Windows key is the system's: repeats and release pass.
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 10), g);
    assert_passed(&v, SCAN_LWIN, true);
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 20), g);
    assert_passed(&v, SCAN_LWIN, true);
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, true, 30), g);
    assert_passed(&v, SCAN_LWIN, false);
    assert!(!logic.holds_any());
    // A new Windows key press after that is swallowed again.
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 40), g);
    assert_swallowed(&v, SCAN_LWIN, true);
}

#[test]
fn control_ends_with_win_down_repeats_and_release_still_swallowed() {
    let mut logic = HookLogic::default();
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 0), both());
    assert_swallowed(&v, SCAN_LWIN, true);
    assert!(logic.holds_any());
    // Control ended: nothing new is swallowed, but repeats and the release still are.
    let drain = gate(false, true);
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 10), drain);
    assert!(v.swallow, "a repeat of a swallowed key stays swallowed");
    assert!(v.record.is_none(), "a repeat is not recorded");
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, true, 20), drain);
    assert_swallowed(&v, SCAN_LWIN, false);
    assert!(!logic.holds_any());
}

#[test]
fn tab_held_repeats_are_swallowed_without_records() {
    let mut logic = HookLogic::default();
    let g = both();
    let v = logic.on_key(key(VK_ALT, SCAN_ALT, false, 0), g);
    assert_passed(&v, SCAN_ALT, true);
    let v = logic.on_key(key_with_alt(VK_TAB, SCAN_TAB, false, 10, true), g);
    assert_swallowed(&v, SCAN_TAB, true);
    for t in [20, 30, 40] {
        let v = logic.on_key(key_with_alt(VK_TAB, SCAN_TAB, false, t, true), g);
        assert!(v.swallow, "repeat {} of the swallowed Tab stays swallowed", t);
        assert!(v.record.is_none(), "a repeat is not recorded");
    }
    let v = logic.on_key(key_with_alt(VK_TAB, SCAN_TAB, true, 50, true), g);
    assert_swallowed(&v, SCAN_TAB, false);
    let v = logic.on_key(key(VK_ALT, SCAN_ALT, true, 60), g);
    assert_passed(&v, SCAN_ALT, false);
}

#[test]
fn injected_win_passes_and_changes_nothing() {
    let mut logic = HookLogic::default();
    let g = both();
    let mut k = key(VK_LWIN, SCAN_LWIN, false, 0);
    k.injected = true;
    let v = logic.on_key(k, g);
    assert_passed(&v, SCAN_LWIN, true);
    // The injected press left no state: a real press is still a new, swallowed press.
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 10), g);
    assert_swallowed(&v, SCAN_LWIN, true);
    let mut k = key(VK_LWIN, SCAN_LWIN, true, 20);
    k.injected = true;
    let v = logic.on_key(k, g);
    assert_passed(&v, SCAN_LWIN, false);
    // The real release is still swallowed.
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, true, 30), g);
    assert_swallowed(&v, SCAN_LWIN, false);
}

#[test]
fn altgr_fake_ctrl_is_ignored_and_esc_passes() {
    let mut logic = HookLogic::default();
    let g = both();
    // AltGr's made-up left Ctrl: passes, no record, no state.
    let v = logic.on_key(key(VK_LCTRL, 0x21D, false, 0), g);
    assert!(!v.swallow);
    assert!(v.record.is_none(), "the fake Ctrl is never recorded");
    // Esc passes: the fake Ctrl does not count as a Ctrl entry.
    let v = logic.on_key(key(VK_ESC, SCAN_ESC, false, 10), g);
    assert_passed(&v, SCAN_ESC, true);
    let v = logic.on_key(key(VK_LCTRL, 0x21D, true, 20), g);
    assert!(!v.swallow);
    assert!(v.record.is_none());
    let v = logic.on_key(key(VK_ESC, SCAN_ESC, true, 30), g);
    assert_passed(&v, SCAN_ESC, false);
}

#[test]
fn queue_full_new_presses_pass_and_releases_still_follow_their_press() {
    let mut logic = HookLogic::default();
    let full = gate(false, true);
    // A new Windows key press passes while the queue is full.
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 0), full);
    assert_passed(&v, SCAN_LWIN, true);
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 10), full);
    assert_passed(&v, SCAN_LWIN, true);
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, true, 20), full);
    assert_passed(&v, SCAN_LWIN, false);
    // A release of a swallowed key is swallowed even with take_new false.
    let mut logic = HookLogic::default();
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 0), both());
    assert_swallowed(&v, SCAN_LWIN, true);
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, true, 10), full);
    assert_swallowed(&v, SCAN_LWIN, false);
    assert!(!logic.holds_any());
}

#[test]
fn records_are_only_returned_when_the_gate_asks_for_them() {
    let mut logic = HookLogic::default();
    let quiet = gate(true, false);
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 0), quiet);
    assert!(v.swallow);
    assert!(v.record.is_none());
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 10), quiet);
    assert!(v.swallow);
    assert!(v.record.is_none());
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, true, 20), quiet);
    assert!(v.swallow);
    assert!(v.record.is_none());
    // Passed keys are not recorded either.
    let v = logic.on_key(key(VK_TAB, SCAN_TAB, false, 30), quiet);
    assert!(!v.swallow);
    assert!(v.record.is_none());
}

// Stale entries (a release was lost).

#[test]
fn a_stale_ours_entry_makes_the_next_press_new() {
    let mut logic = HookLogic::default();
    let g = both();
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 0), g);
    assert_swallowed(&v, SCAN_LWIN, true);
    // The release was lost on the secure desktop; 5 s later the key is pressed again:
    // the stale entry is dropped and the press counts as new (and is swallowed).
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 5000), g);
    assert_swallowed(&v, SCAN_LWIN, true);
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, true, 5010), g);
    assert_swallowed(&v, SCAN_LWIN, false);
}

#[test]
fn a_repeat_exactly_2000_ms_after_the_last_event_is_still_a_repeat() {
    let mut logic = HookLogic::default();
    let g = both();
    let v = logic.on_key(key(VK_TAB, SCAN_TAB, false, 0), g);
    assert_passed(&v, SCAN_TAB, true);
    // System entry, exactly 2000 ms later: still a repeat, passes, recorded.
    let v = logic.on_key(key(VK_TAB, SCAN_TAB, false, 2000), g);
    assert_passed(&v, SCAN_TAB, true);
    // 2001 ms later: stale, treated as new (passes, no Alt down).
    let v = logic.on_key(key(VK_TAB, SCAN_TAB, false, 4001), g);
    assert_passed(&v, SCAN_TAB, true);
}

#[test]
fn start_drops_stale_entries_and_hands_held_keys_to_the_system() {
    let mut logic = HookLogic::default();
    let g = both();
    // A System entry from long ago: stale at the start.
    let v = logic.on_key(key(VK_TAB, SCAN_TAB, false, 0), g);
    assert_passed(&v, SCAN_TAB, true);
    // An Ours entry from 1500 ms ago: still fresh.
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 1000), g);
    assert_swallowed(&v, SCAN_LWIN, true);
    // The hook starts at 2500 with the Windows key and Tab already down.
    logic.start(&[VK_RWIN, VK_TAB], 2500);
    // The kept Ours entry: repeats stay swallowed.
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 2600), g);
    assert!(v.swallow);
    assert!(v.record.is_none());
    // The held Windows key of the list is the system's now: repeats pass.
    let v = logic.on_key(key(VK_RWIN, SCAN_RWIN, false, 2700), g);
    assert_passed(&v, SCAN_RWIN, true);
    // Tab: the stale entry was dropped, so this is a new press that passes (no Alt).
    let v = logic.on_key(key(VK_TAB, SCAN_TAB, false, 2800), g);
    assert_passed(&v, SCAN_TAB, true);
    assert!(logic.holds_any(), "the swallowed Windows key is still down");
    logic.clear();
    assert!(!logic.holds_any());
    // After clear a Windows key press is new again and swallowed.
    let v = logic.on_key(key(VK_LWIN, SCAN_LWIN, false, 2900), g);
    assert_swallowed(&v, SCAN_LWIN, true);
}

// KeyOrder: the window side.

fn rec(scan: u16, down: bool, swallowed: bool) -> Record {
    Record {
        scan,
        down,
        swallowed,
    }
}

#[test]
fn before_drops_the_passed_alt_and_keeps_the_swallowed_tab_for_the_idle_pass() {
    let mut order = KeyOrder::default();
    // Alt pressed (passed), then Tab swallowed; winit delivers the Alt in that order.
    order.push(rec(SCAN_ALT, true, false));
    order.push(rec(SCAN_TAB, true, true));
    let mut out = Vec::new();
    order.before(SCAN_ALT, true, &mut out);
    // Nothing was recorded before the Alt delivery, so nothing goes out first; the
    // matched Alt record is dropped.
    assert!(out.is_empty());
    // The swallowed Tab waits at the front and goes out on the idle pass.
    order.idle(Instant::now(), &mut out);
    assert_eq!(out, vec![rec(SCAN_TAB, true, true)]);
    // Delivering the Alt again matches nothing and changes nothing.
    out.clear();
    order.before(SCAN_ALT, true, &mut out);
    assert!(out.is_empty());
}

#[test]
fn before_sends_the_swallowed_win_recorded_before_the_passed_r() {
    let mut order = KeyOrder::default();
    order.push(rec(SCAN_LWIN, true, true));
    order.push(rec(SCAN_R, true, false));
    let mut out = Vec::new();
    order.before(SCAN_R, true, &mut out);
    assert_eq!(out, vec![rec(SCAN_LWIN, true, true)]);
}

#[test]
fn before_with_a_key_winit_delivers_that_was_never_recorded_changes_nothing() {
    let mut order = KeyOrder::default();
    order.push(rec(SCAN_TAB, true, true));
    let mut out = Vec::new();
    order.before(SCAN_R, true, &mut out);
    assert!(out.is_empty());
    // The queue is untouched: the swallowed Tab is still leading.
    order.push(rec(SCAN_R, true, false));
    out.clear();
    order.before(SCAN_R, true, &mut out);
    assert_eq!(out, vec![rec(SCAN_TAB, true, true)]);
}

#[test]
fn idle_sends_leading_swallowed_records_and_gives_up_a_passed_one_after_100_ms() {
    let mut order = KeyOrder::default();
    let now = Instant::now();
    order.push(rec(SCAN_LWIN, true, true));
    order.push(rec(SCAN_R, true, false)); // winit never delivers this one
    let mut out = Vec::new();
    order.idle(now, &mut out);
    assert_eq!(out, vec![rec(SCAN_LWIN, true, true)]);
    // The passed record is now at the front: remembered, not yet given up.
    out.clear();
    order.idle(now + Duration::from_millis(50), &mut out);
    assert!(out.is_empty());
    // 100 ms at the front: given up.
    order.idle(now + Duration::from_millis(100), &mut out);
    assert!(out.is_empty());
    let mut order = KeyOrder::default();
    order.push(rec(SCAN_R, true, false));
    out.clear();
    order.idle(now, &mut out);
    order.idle(now + Duration::from_millis(99), &mut out);
    assert!(out.is_empty());
    order.idle(now + Duration::from_millis(100), &mut out);
    // After giving up, the queue is empty and the timer is reset.
    order.push(rec(SCAN_TAB, true, true));
    out.clear();
    order.idle(now + Duration::from_millis(101), &mut out);
    assert_eq!(out, vec![rec(SCAN_TAB, true, true)]);
}

#[test]
fn idle_resets_the_timer_when_the_front_changes() {
    let mut order = KeyOrder::default();
    let now = Instant::now();
    order.push(rec(SCAN_R, true, false)); // passed, winit never delivers
    order.push(rec(SCAN_TAB, true, false)); // passed, winit delivers
    order.push(rec(SCAN_SHIFT, true, false)); // passed, winit never delivers
    let mut out = Vec::new();
    order.idle(now, &mut out);
    // The first passed record is remembered at the front.
    order.idle(now + Duration::from_millis(90), &mut out);
    assert!(out.is_empty());
    // winit delivers the Tab record (down, matching the pushed record): the records in
    // front of it are dropped, the matched one too, and the Shift record becomes the
    // new front. A swallowed key recorded after it must not be sent while the Shift
    // record still waits.
    order.before(SCAN_TAB, true, &mut out);
    assert!(out.is_empty());
    order.push(rec(SCAN_LWIN, true, true));
    // 150 ms after the first record was seen, but the front changed, so the timer
    // started over: the Shift record is kept and the swallowed Win behind it waits.
    order.idle(now + Duration::from_millis(150), &mut out);
    assert!(
        out.is_empty(),
        "the new front must get its own 100 ms before it is given up"
    );
    // 100 ms after the restart: the Shift record is given up, and in the same call
    // the swallowed Win record behind it moves out.
    order.idle(now + Duration::from_millis(250), &mut out);
    assert_eq!(out, vec![rec(SCAN_LWIN, true, true)]);
}

#[test]
fn key_order_clear_empties_the_queue() {
    let mut order = KeyOrder::default();
    order.push(rec(SCAN_LWIN, true, true));
    order.clear();
    let mut out = Vec::new();
    order.idle(Instant::now(), &mut out);
    assert!(out.is_empty());
}

// Property-like: whatever the gate says, every swallowed press is followed by a
// swallowed release and every passed press by a passed release. The random walk
// mirrors the logic's own state (one entry per vk) with a held map: a press updates
// or adds the entry, a release answers it, and a release is only ever generated for
// a key the walk holds, so every release has its press.

fn xorshift64(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

#[test]
fn random_sequences_keep_press_and_release_pairs_in_order() {
    // (vk, scan) pairs the random events are drawn from: candidates, Ctrl, Alt, other keys.
    const PAIRS: [(u16, u16); 9] = [
        (VK_LWIN, SCAN_LWIN),
        (VK_RWIN, SCAN_RWIN),
        (VK_TAB, SCAN_TAB),
        (VK_ESC, SCAN_ESC),
        (VK_LCTRL, SCAN_LCTRL),
        (VK_RCTRL, SCAN_RCTRL),
        (VK_ALT, SCAN_ALT),
        (VK_SHIFT, SCAN_SHIFT),
        (VK_R, SCAN_R),
    ];
    let mut state = 0x5DEE_CE60_u64;
    for case in 0..3000u32 {
        let mut logic = HookLogic::default();
        // held: (vk, scan, swallowed) per still-held key, at most one per vk, the way
        // the logic keeps its own entries.
        let mut held: Vec<(u16, u16, bool)> = Vec::new();
        let mut t = 0u64;
        for step in 0..80 {
            t += 1 + (xorshift64(&mut state) % 400);
            let take_new = xorshift64(&mut state) % 4 != 0;
            let record = xorshift64(&mut state) % 2 == 0;
            let g = gate(take_new, record);
            let alt_down = xorshift64(&mut state) % 3 == 0;
            // A release of a held key, or a press of a random key. No injected events:
            // they change no state by design (rule 2), so they cannot take part in
            // press/release pairing; the dedicated test covers them.
            let release = !held.is_empty() && xorshift64(&mut state) % 3 != 0;
            let (vk, scan) = if release {
                let e = held[(xorshift64(&mut state) % held.len() as u64) as usize];
                (e.0, e.1)
            } else {
                PAIRS[(xorshift64(&mut state) % PAIRS.len() as u64) as usize]
            };
            let k = HookKey {
                vk,
                scan,
                up: release,
                injected: false,
                alt_down,
                time_ms: t,
            };
            let v = logic.on_key(k, g);
            // A returned record always describes the event that was just answered.
            if let Some(r) = &v.record {
                assert_eq!(
                    (r.scan, r.down, r.swallowed),
                    (scan, !release, v.swallow),
                    "case {case} step {step}: record does not describe the event"
                );
            }
            if release {
                let pos = held
                    .iter()
                    .position(|(hv, _, _)| *hv == vk)
                    .unwrap_or_else(|| panic!("case {case} step {step}: release of vk {vk:#x} without a press"));
                let (_, _, swallowed) = held.remove(pos);
                assert_eq!(
                    v.swallow, swallowed,
                    "case {case} step {step}: release of vk {vk:#x} (scan {scan:#x}) swallowed={} but its press was swallowed={}",
                    v.swallow, swallowed
                );
            } else {
                match held.iter_mut().position(|(hv, _, _)| *hv == vk) {
                    Some(pos) => held[pos].2 = v.swallow,
                    None => held.push((vk, scan, v.swallow)),
                }
                if v.swallow {
                    assert!(
                        logic.holds_any(),
                        "case {case} step {step}: a swallowed press must make holds_any true"
                    );
                }
            }
        }
        // Drain: every still-held key gets its release (with its own vk, because the
        // entries are keyed by vk), and it must be answered the way its press was.
        for (vk, scan, swallowed) in &held {
            let k = HookKey {
                vk: *vk,
                scan: *scan,
                up: true,
                injected: false,
                alt_down: false,
                time_ms: t + 10,
            };
            let v = logic.on_key(k, both());
            assert_eq!(
                v.swallow, *swallowed,
                "case {case}: drain release of scan {scan:#x} disagrees with its press"
            );
        }
        assert!(!logic.holds_any(), "case {case}: holds_any after every release");
    }
}
