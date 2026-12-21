---
title: 'Control a VNC machine'
type: feature
ticket: 3
created: '2026-12-21'
status: draft
baseline_revision: '6c4d63e7c2288fb44697824ff53a8511fe204c15'
route: full
route_source: pinned
risk: high
review: ''
review_source: ''
lenses_ran: []
review_loop_iteration: 0
context: [AGENTS.md, _bmad-output/initiative-kvm-extension/proposal-connection-source-plugins.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** E09-REQ-11, E09-REQ-12, E09-REQ-13, INV-1, INV-2, INV-5

**Problem:** A VNC source can be watched (story 9.2) but not used: with KVM on, keys, pointer, buttons and wheel go nowhere, because `TargetKind::of_device` makes every VNC source see-only.

**Approach:** A `VncSink` (window side) puts input on a bounded channel that the VNC driver thread of the *current* connection drains and sends with `vnc-rs`'s `KeyEvent` / `PointerEvent`. A shared `VncInputBridge` connects the two sides across reconnects: each new connection gets a fresh channel, so input queued for an old connection dies with it (INV-2). On every new connection the driver first releases every key and button that might still be held (E09-REQ-12). While no connection is online the sink refuses presses instead of queuing them (E09-REQ-13).

## Boundaries & Constraints

**Always:**
- INV-1 — nothing on the winit thread blocks: the sink only `try_send`s; every `client.input` call on the driver thread is wrapped in the existing timeout + stop-watcher `select!` shape (`driver.rs` refresh send).
- INV-2 — input accepted for one connection never reaches a later one. A new connection always gets a new channel; the old receiver is dropped with the old session.
- INV-5 — the VNC sink never touches the serial worker or CH9329 configuration; `kvm.serial_port` on a VNC source stays ignored.
- The `InputSink` contract (`windowing/src/input_sink.rs:33-41`): `send_mouse_report`, `release_all`, `release_keys` and `set_forwarding` return `Err(SinkError::Full)` when refused, never `Ok(false)`.
- Absolute pointer only: relative motion is ignored but button state is kept (the window sends both on every cursor event).
- Per-key release: `key_up` sends that key's `down = false`, unlike CH9329's release-everything.
- GameStream and capture-card KVM behave exactly as before (INV-4 from the epic).

**Never:**
- Layout-aware typing or scancode extensions (QEMU extended key event): keys are mapped by physical position to US-layout keysyms.
- Clipboard, horizontal scroll, cursor shape, or a VNC "view only" toggle.
- The keyring-blocks-the-capture-thread hardening deferred from story 9.2 (row G) — that is its own follow-up.
- A general driver trait (story 11.1).

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| E09-REQ-11 | Type | KVM on, connection online; press and release `KeyA` | Server receives KeyEvent(0x61, down) then KeyEvent(0x61, up) | — |
| E09-REQ-11 | Modifier | Shift down, `KeyA`, Shift up | Server receives Shift_L down, 0x61 down/up, Shift_L up (server applies the shift) | — |
| E09-REQ-11 | Auto-repeat | `key_down(KeyA)` twice without `key_up` | One KeyEvent down on the wire | — |
| E09-REQ-11 | Unmapped key | A `KeyCode` with no keysym | Nothing sent; `Ok(false)` | — |
| E09-REQ-11 | Pointer | `mouse_move_absolute(x, y, w, h)` with the remote screen 1920x1080 | PointerEvent at x·1920/w, y·1080/h, clamped to the screen, current button mask | — |
| E09-REQ-11 | Relative motion | `mouse_move_relative` / the dx,dy of `send_mouse_report` | No pointer event for the motion; buttons in the report still apply | — |
| E09-REQ-11 | Buttons | left, right, middle down/up | RFB mask bits left=1, middle=2, right=4 at the last pointer position | — |
| E09-REQ-11 | Wheel | `scroll(+1)` / `scroll(-2)` / `send_mouse_report(.., wheel)` | Per notch a press+release of button 4 (up) or 5 (down), at most 10 notches per call | — |
| E09-REQ-12 | Drop with Ctrl held | Ctrl down, connection drops, reconnects | First messages on the new connection: key-up for every modifier and every key held at the drop, then a PointerEvent with mask 0; only then any new input | — |
| E09-REQ-12 | Drop mid-drag | Left button down, connection drops, reconnects | First messages: key releases, then PointerEvent mask 0 | — |
| INV-2 | Old input after reconnect | Input queued but not yet sent when the connection drops | None of it reaches the new connection | — |
| INV-2 | Switch source with release pending | Window switches away with a release still pending for the VNC sink | Nothing from the old feed is delivered after a later reconnect to it, except the start-of-connection releases | — |
| E09-REQ-13 | Offline press | Connection down or still connecting; `key_down` / `mouse_button_down` | Refused with `Err(SinkError::Disconnected)`, not queued; the window latches "target unavailable" | — |
| E09-REQ-13 | Offline release | Connection down; `key_up` / `release_all` / `release_keys` / `set_forwarding(false)` | `Ok(true)`: the next connection releases everything anyway | — |
| E09-REQ-13 | Back online | Connection comes online after a refused press | The window's unavailable latch clears when the feed reports Streaming, so input flows again without toggling KVM | — |
| INV-1 | Full channel | Channel full; `key_up` / `release_all` | `Err(SinkError::Full)` so the window retries; a full channel never blocks | — |
| INV-1 | Full channel, motion | Channel full; pointer move | Dropped with `Ok(false)` (the next move supersedes it) | — |
| INV-1 | Server stops reading | `client.input` does not complete | Session ends with "server stopped responding" within the existing timeout; the sink goes offline | — |

</frozen-after-approval>

## Code Map

- `windowing/src/input_sink.rs` -- `InputSink` trait (`:42`) and contract (`:33-41`); `fake::RecordingSink` for tests.
- `windowing/src/gamestream_sink.rs` -- model for held-key tracking, absolute-suppresses-relative and release-on-failure.
- `windowing/src/kvm_manager.rs` -- `TargetKind` (`:424`), `of_device` VNC → SeeOnly (`:450`), `build_target` VNC placeholder (`:516-535`), `KvmManager::new` (`:489`), `with_sinks` test hook (`:810`).
- `windowing/src/window.rs` -- `forward_absolute_mouse` (`:1762`, uses `map_to_video_rect`), KVM toggle (`:1394-1557`), feed switch releases (`:2470-2612`), `kvm_target_unavailable` latch, `SetNetworkStatus` handling.
- `vnc_client/src/lib.rs` -- `VncTarget`, `VncProvider::connect`, `VncErrorHandle` (shared-slot model for the bridge).
- `vnc_client/src/driver.rs` -- `run_session` (`:221`), `stream_session` loop (`:598-736`) where input is drained.
- `cli_interface/src/main.rs` -- `try_start_vnc` (`:680`), `reconnect_vnc_feed` (`:960`), session end, `KvmManager::new` call (`:3154`).
- `vnc_client/tests/fake_server.rs`, `cli_interface/src/vnc_e2e.rs` -- fake RFB servers; extend to record client KeyEvent (type 4) and PointerEvent (type 5).
- vnc-rs `X11Event::KeyEvent(ClientKeyEvent { keycode: u32 keysym, down })`, `X11Event::PointerEvent(ClientMouseEvent { position_x, position_y, bottons })`; no wheel message, no keysym table.

## Tasks & Acceptance

**Execution:**
- [ ] 1. `vnc_client/src/input.rs` (new) -- `VncInput` (Key { keysym, down }, Pointer { x, y, ref_w, ref_h }, Buttons { mask }, Wheel { notches: i8 }) and `VncInputBridge`: a cloneable handle shared by the window and capture sides holding the current connection's sender (`tokio::sync::mpsc` bounded, ~256, `try_send` works without a runtime), an `online` flag, the source key it belongs to, and the "possibly held" set (keysyms down and the button mask) kept across connections for that source. `begin_connection(source) -> Receiver` replaces the sender (old channel dropped), `set_online(bool)`, `end_connection()`. Unit tests -- INV-2, E09-REQ-13.
- [ ] 2. `vnc_client/src/keysym.rs` (new, or in windowing if the crate split is cleaner) -- winit `KeyCode` → X11 keysym for a US layout: letters (lowercase), digits, punctuation, F1-F24, navigation, editing, keypad, modifiers (ShiftLeft 0xffe1, ShiftRight 0xffe2, ControlLeft 0xffe3, ControlRight 0xffe4, AltLeft 0xffe9, AltRight 0xffea, SuperLeft 0xffeb, SuperRight 0xffec), CapsLock 0xffe5. Unmapped → `None`. Table tests -- E09-REQ-11.
- [ ] 3. `vnc_client/src/driver.rs` -- `VncTarget` gains an optional input receiver + bridge (or `VncProvider::connect` takes them). After login and before reading any input: send key-up for every modifier keysym and every keysym in the bridge's held set, then a PointerEvent with mask 0 at the last position, then `set_online(true)` (E09-REQ-12). In `stream_session`, add a `select!` arm draining the input receiver: coalesce consecutive pointer moves, scale reference coordinates to the current screen size, track held keys/buttons in the bridge, wheel as button 4/5 press+release, every send wrapped in the timeout + stop watcher. On session end `set_online(false)`. Fake-server tests for every E09-REQ-11/12 and INV-2 matrix row -- E09-REQ-11, 12, INV-1, INV-2.
- [ ] 4. `windowing/src/vnc_sink.rs` (new) -- `VncSink` implementing `InputSink` over the bridge: offline presses `Err(Disconnected)`, offline releases `Ok(true)`, full channel → `Err(Full)` for must-deliver calls and `Ok(false)` for motion, ignore relative motion, key repeat guard, `queue_load` real numbers, `same_channel` by bridge identity, `modifiers` byte ignored (modifier keys arrive as their own key events). Unit tests per matrix row -- E09-REQ-11, 13, INV-1.
- [ ] 5. `windowing/src/kvm_manager.rs` + `window.rs` -- `TargetKind::Vnc { .. }` from `of_device`; `build_target` builds a `VncSink` from a bridge the manager receives at construction (keep `serial_port` ignored with the existing warning); reconcile equality by (name, kind). In the window, clear `kvm_target_unavailable` when the active VNC feed reports Streaming. Update the see-only tests (`kvm_manager.rs:1477-1527`). GameStream/card paths unchanged -- E09-REQ-11, 13, INV-4, INV-5.
- [ ] 6. `cli_interface/src/main.rs` -- create one `VncInputBridge`, hand it to `KvmManager::new` and to the capture thread; `try_start_vnc` calls `begin_connection(source key)` and passes the receiver to the provider; switching away from a VNC feed or stopping it ends the connection. `vnc_e2e.rs`: end-to-end tests through the capture loop for the ticket's three verify cases: drop with Ctrl held, drop mid-drag, switch source with a release pending -- each ends with everything released and no old input after reconnecting -- E09-REQ-12, INV-2.

**Acceptance Criteria:**
- E09-REQ-11: WHILE KVM is on and the VNC source is online, a key press, pointer move, click and wheel notch shall each reach the server as the matrix describes.
- E09-REQ-12: WHEN a VNC connection opens, the first input messages on it shall be the releases, before any user input.
- E09-REQ-13: WHILE the VNC source is offline, presses shall be refused and nothing shall be queued for later.
- INV-2: WHEN a connection is replaced, no input accepted before the replacement shall reach the new connection except the start-of-connection releases.

## Implementation Notes

## Plan Change Log

## Review Triage Log

| # | Source | Finding | Verdict | Route | Evidence/action |
|---|--------|---------|---------|-------|-----------------|

## Design Notes

- **Why a bridge and not a channel per sink:** the sink is built by `KvmManager` on the window side when sources load; the driver is built on the capture thread per connection and replaced on every reconnect. The bridge is the one object both sides hold. `begin_connection` swapping in a fresh channel is what makes INV-2 hold without sequence numbers.
- **Release set:** VNC has no "release all" message, and servers such as macOS keep a key held when a client vanishes. The bridge remembers, per source, which keysyms and buttons were down; the next connection releases those plus every modifier keysym, which also covers keys pressed by a session that crashed before recording them.
- **Wheel:** RFB has no wheel message; buttons 4 and 5 are pressed and released per notch with the current mask kept.
- **Mac keys:** macOS Screen Sharing maps Super to Command and Alt to Option; the owner checks this on the Mac. No remapping in this story.
- **Offline vs full:** `Disconnected` for presses tells the window the target is gone (it latches and shows it); `Full` is only for a saturated channel, which the window retries.

## Verification

**Commands:**
- `make native-check` -- expected: no errors
- `DISPLAY=:99 make native-test` -- expected: all tests pass
- `CARGO_TARGET_DIR=target/host cargo clippy --all --all-targets` -- expected: 0 errors
- `CARGO_TARGET_DIR=target/host cargo test -p vnc_client --test qemu -- --ignored --test-threads=1` -- expected: passes

**Manual checks:**
- Owner on the Mac (my-desktop, test AppImage): type in a text editor including Shift, Ctrl/Command shortcuts; drag a window; scroll a page; then hold Ctrl, cut the network, restore it, and check no key stays held.
