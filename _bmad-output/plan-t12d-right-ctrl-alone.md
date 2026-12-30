---
title: 'Holding Right Ctrl takes control only when pressed alone (T12d, 6.9)'
type: feature
ticket: ''
created: '2026-12-30'
status: built
baseline_revision: '20a44e633f985044b0a202b68bc961d38676161f'
route: full
route_source: auto
risk: medium # a mistake can lock a person in (cannot leave control) or out
review: thorough
review_source: pinned
lenses_ran: ['adversarial', 'edge-case', 'verification-gap']
review_loop_iteration: 0
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** A key pressed after Right Ctrl cancels the hold, but a key already down before it does not. So typing with Right Ctrl can switch control by accident.

**Approach:** The hold detector remembers which keys are down. Success: with any other key down, holding Right Ctrl does nothing; a second try always works.

## Boundaries & Constraints

**Always:**
- Holding Right Ctrl takes or leaves control only if no other key was already down when Right Ctrl went down.
- When a full hold was blocked only for that reason, letting go of Right Ctrl forgets the other keys, so the second try works even if a key release was lost.
- Losing window focus forgets them too.
- The mouse gesture, 3 x Right Ctrl and the Esc/Q quit holds stay as they are.

**Never:** No change to CH9329 configuration code. No new setting. No new notice or message. No change to which keys are sent to the source.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| M1 | Alone | Right Ctrl held | Countdown, control switches | No error expected |
| M2 | Key first | A (or Left Ctrl, Shift) down, then Right Ctrl held | No countdown, no switch | none |
| M3 | Key released first | A down, A up, Right Ctrl held | Switches | none |
| M4 | Second try | Release of A lost; full blocked hold; release Right Ctrl; hold again | Second hold switches | forget on release |
| M5 | Short tap | Blocked, Right Ctrl let go before the hold time | Keys stay counted | none |
| M6 | Blocked plus other action | Blocked, then key press, wheel, mouse press or list opens | Release forgets nothing | none |
| M7 | Focus | A down, focus lost and gained, hold | Switches | none |
| M8 | Still held on return | Focus gained while A held (synthetic press) | Blocked | second try |

</frozen-after-approval>

## Code Map

- `crates/windowing/src/input/kvm_gesture.rs` -- `HoldGesture` (struct ~l.197, `new` l.208, `cancel` l.255, `reset` l.260, `on_key` l.275); tests from ~l.528 (`hold_right_ctrl_other_key_press_cancels` l.674). `on_key` signature stays.
- `crates/windowing/src/window/window.rs` -- `WindowEvent::KeyboardInput` arm ~l.4698 (synthetic events are not passed on today); `handle_keyboard_input` ~l.4340 drops modal-open keys, repeats and F-key repeats BEFORE `on_key`; `forward_hook_record` ~l.1230 (Windows hook: swallowed Win/Tab/Esc never reach winit; returns early when control is off or a list is open); `collect_hook_keys` ~l.1211; `set_focused` ~l.1295 calls `hold_gesture.reset()`. `reset()` is also called when the bar drag starts (~l.1912): that must NOT forget keys.
- `crates/windowing/src/window/window_tests.rs` -- `press_right_ctrl`, `hold_fires` ~l.2618; focus tests ~l.2890.
- `docs/configuration.md` l.170 (`kvm_gesture` row), `README.md` l.88.

## Tasks & Acceptance

**Execution:**
- [x] Task A: `crates/windowing/src/input/kvm_gesture.rs` -- `keys_down: Vec<PhysicalKey>` (capacity reserved once); `note_key(PhysicalKey, pressed)`; `forget_keys()`; a Right Ctrl press with another key down starts no hold and remembers `blocked: Option<Instant>`; `cancel()` clears `blocked`; a Right Ctrl release at least the hold time after `blocked` empties `keys_down`; unit tests for M1-M6. About 130 lines with tests.
- [x] Task B: `window.rs`, `window_tests.rs` -- call `note_key` for every `KeyboardInput` (synthetic and repeats too, before any early return) and in `forward_hook_record` before its early return; `forget_keys()` on focus loss and when `collect_hook_keys` reports lost keys; tests for M4, M7 and the hook path. About 90 lines.
- [x] Task C: `docs/configuration.md`, `README.md` -- say Right Ctrl must be held on its own.

**Acceptance Criteria:**
- WHEN another key is down as Right Ctrl goes down, the system shall not switch control, in both directions.
- WHEN a blocked full hold ends, the next Right Ctrl hold shall switch control.
- WHEN the window loses focus, the system shall count no key as down.

## Implementation Notes

- Base moved to 20a44e6 (T12b rewrote its commits before its push).
- Code by Qwen (tasks A, B and the review tests, thinking low); docs and triage by the orchestrating agent.
- Final checks on ced0de6 (later commits are text only): `ci-local` commands 2314 passed, 0 failed, 59 ignored; `check-windows`, `check-macos`, `scripts/check-source-kinds.sh` and the build without `audio` passed; the new and gesture tests 30 times in a row.
- Not tried on a real computer.

## Plan Change Log

## Review Triage Log

Helium (`gemini-helium`), three BMad lenses over the change. A = adversarial, E = edge cases, V = verification gaps. No finding needed a code change.

| Finding | Verdict | Route | Evidence |
|---|---|---|---|
| A1/E1: Windows hook key still down when control ends stays counted | low | rejected | Needs a swallowed key held while control ends another way; the second try fixes it; a fix adds branches |
| A2, A3/E2, E3, E-claims on limits: Wayland and macOS report no keys held at focus gain | low | patch (text) | True; said in docs and Design Notes. Guessing from modifier state risks locking a person out |
| A4/E4, E11: macOS can drop a key release (IME, flagsChanged) | maybe-false, low | rejected | Would need a real Mac; the second try recovers |
| A5/E5: hook queue overflow forgets keys just before Right Ctrl | low | rejected | Needs more than 128 key events between two ticks |
| A6/E6: stale blocked press behind a modal | false | rejected | Every way to open one is a key or mouse press, which ends the block; presses while open never reach `on_key` |
| A7/E8: a release lost during a top bar drag stays counted | low | rejected | Planned: a drag keeps the keys; the second try recovers |
| A8/E9: changing the gesture keeps counted keys | low | rejected | They are accurate if releases arrived |
| A9/E10: key list has no cap | low | rejected | Bounded by the distinct keys of a keyboard |
| A10: a blocked hold shows nothing | false | rejected | The intent excludes a new notice; docs say how to recover |
| A11/E7: a swallowed key with an odd scan code is not counted | low | rejected | Such a key is not forwarded to the source today either |
| A12: two full holds override a key really held | false | rejected | The owner's rule: a full blocked hold forgets the other keys |
| V1: no test that lost hook keys are forgotten | medium | patch (test) | filed evidence |
| V2: no test that the hook path counts keys with a list open | medium | patch (test) | filed evidence |
| V3, V4, V5, V7: no tests for Right Ctrl in the list, unnamed keys, repeats, late release, quit hold | low | patch (test) | filed evidence |
| V6: nothing tests the call in the winit event arm | medium | rejected | winit's `KeyEvent` cannot be built in a test; checked by reading |

Qwen (`Qwen4-35B-A3B`), the same three lenses over the fixed branch. No finding needed a code change.

| Finding | Verdict | Route | Evidence |
|---|---|---|---|
| Right Ctrl released with the settings open never reaches the hold | false | rejected | Opening them takes a key or mouse press, which ends the block; a press with them open never starts one |
| A synthetic press with no release blocks for good | false | rejected | winit marks only its own focus gain and loss events as synthetic; injected keys arrive as ordinary ones, and focus loss forgets all |
| Changing the gesture keeps counted keys | low | rejected | carried (A8) |
| A new swallowed hook key without a mapping would not be counted | low | rejected | All four swallowed keys are mapped today |
| The docs do not say that other actions end the recovery hold | low | patch (text) | Said now |
| Right Ctrl under another physical key name would block itself | false | rejected | Such a press starts no hold at all, as before |
| A stalled loop can end the recovery hold without forgetting | false | rejected | The key pressed meanwhile really is down |
| No test for the gates before `on_key` | low | rejected | `KeyEvent` cannot be built; a test seam adds code |
| No test that counted keys leave 3 x Right Ctrl alone | false | rejected | Its detector is a separate type that never sees the counted keys |

## Design Notes

Decided by the agent (the owner was asleep):
- Every keyboard key counts, lock keys and Left Ctrl included. Mouse buttons do not.
- Keys are tracked by physical key, so keys winit cannot name count too.
- Synthetic presses on focus gain count (the key really is down); they still never start or cancel a hold.
- A blocked hold shows nothing: no countdown.
- "Full hold" means Right Ctrl was down at least the hold time and nothing else cancelled it.
- Keys down are forgotten also when the Windows hook says keys may have been lost.

Known limits: on Wayland and macOS winit reports no keys already held when the window gets focus, so those are not counted. A key the Windows hook swallowed and released after control ended stays counted until the second try or a focus loss.

## Verification

**Commands:** the `make -n` commands of `ci-local`, `check-windows`, `check-macos` run with image `pouncelot-build-t8`; `scripts/check-source-kinds.sh`; build without `audio`; new tests 30 times -- all pass.
