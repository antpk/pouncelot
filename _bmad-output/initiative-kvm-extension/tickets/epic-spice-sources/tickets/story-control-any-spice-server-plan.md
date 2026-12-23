---
title: 'Control any SPICE server'
type: feature
ticket: 5
created: '2026-12-22'
status: done
baseline_revision: ''
route: full
route_source: pinned
risk: high
review: ''
context: [AGENTS.md, _bmad-output/initiative-kvm-extension/tickets/epic-spice-sources/epic-spice-sources.md, _bmad-output/initiative-kvm-extension/tickets/epic-vnc-sources/tickets/story-control-a-vnc-machine-plan.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** E10-REQ-05, 06, 07, INV-1, INV-2, INV-5, INV-6

**Problem:** A SPICE source can be watched (10.2) but not used.

**Approach:** Reuse the input path of story 9.3 instead of copying it. The slot, registry and connection numbers (`vnc_client/src/input.rs`) carry nothing that is VNC's own, so they move to a small crate `remote_input` that both drivers use. The window's `VncSink` becomes `RemoteSink` with a `Protocol` (VNC or SPICE), which decides two things only: what number a key becomes (X11 keysym or PC scancode) and whether relative motion is sent. The SPICE driver receives the messages on its GLib thread and calls the inputs channel.

## Boundaries & Constraints

**Always:**
- INV-1 — the window side only takes the slot's mutex briefly and `try_send`s. SPICE calls happen on `spice-glib` alone.
- INV-2 — the rules of 9.3 hold: a connection number on every slot call, a fresh channel for each connection, presses never carried over, held keys and buttons released first on a new connection and last on an old one.
- INV-5 — no serial worker or CH9329 code is touched.
- Keys go as positions (PC set 1 scancodes): the guest's own layout decides the character, so `key_down_with_text`'s character is ignored for SPICE.
- VNC behaves exactly as before: its tests pass with renames only.

**Never:**
- Syncing Caps Lock or Num Lock state, clipboard, a guest agent, horizontal scroll, side buttons.
- Input to more than display 0. A general driver trait (11.1).

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected | Error handling |
|----|----------|---------------|----------|----------------|
| K1 | Type | KVM on, press and release A | Scancode 0x1e down, up | — |
| K2 | Extended key | Right Ctrl, arrows, Home, Super, keypad Enter and divide | Library form: set 1 code + 0x100 (right Ctrl 0x11d, up 0x148, left Super 0x15b) | — |
| K3 | Non-US key | The key beside left Shift on ISO boards, Yen, Ro | 0x56, 0x7d, 0x73 | — |
| K4 | Pause, Print Screen | | Print Screen 0x137. Pause: 0x21d and 0x45 down, then both up, as spice-gtk's own widget does. The driver expands it from one private code, so the held record keeps one entry | — |
| K5 | Unmapped key | F13 and up, media keys | Nothing sent, `Ok(false)` | — |
| K6 | Auto-repeat | Key held | One press; the guest repeats | — |
| M1 | Pointer, client mode | The server accepts it (tablet, or guest agent) | Position scaled to the shown area plus its offset in the surface (P8 of 10.4), clamped; relative motion ignored | — |
| M2 | Pointer, server mode | Guest has only a mouse | Relative motion sent; absolute positions ignored. The pointer stops when the local one reaches the window edge, as with capture cards | — |
| M3 | Server changes mode | Tablet driver loads after boot | The driver decides by the mode at the moment it handles a message: it drops motion in client mode and positions in server mode. Held buttons keep their state | — |
| M4 | Pointer seen, client mode | User moves over a still picture | Drawn at the position last sent; `cursor-move` ignored. Moving alone gives new frames, within `max_fps` | — |
| M5 | Pointer seen, server mode | | Drawn where `cursor-move` says, as 10.4 | — |
| M6 | Buttons | Left, right, middle | SPICE buttons 1, 3, 2, with the mask in SPICE order (left 1, middle 2, right 4) | — |
| M7 | Wheel | One notch up, down | Press and release of button 4, 5; at most 10 a report | — |
| M8 | Click after a move | Move then click at once | The click lands at the new position | — |
| M9 | First button call on a connection | Client mode | A position (last known, else centre) is sent first: the library starts with a pending position of 0,0 and would send that | — |
| R1 | Drop with Ctrl held, or mid-drag | Connection drops, comes back | First messages: release of all eight modifiers, every held key, every held button; then new input | — |
| R2 | Switch away, or quit, with a key held | | Releases are written to the server before the connection closes; dropping the provider waits for that, 300 ms at most | — |
| R3 | Offline | Press; release; motion-only report | Press refused (`Disconnected`), never sent later; releases settle; motion: `Ok(true)` and dropped, never `Disconnected`, which would switch the target off | As 9.3 |
| R4 | Old driver ends late | A newer connection is online | The newer one is untouched | — |
| R5 | Release-all, KVM off, window loses focus | Key and button held | All released | — |
| I1 | No inputs channel | It fails, never opens, or closes later | The picture stays; the slot is ended, so input is refused as offline | One warning |
| I2 | KVM off for the source | `kvm.enabled: false` | See-only: no slot is passed, so 10.4's server mouse mode stays and the pointer is still shown right | — |
| I3 | SPICE and VNC source with the same address | No ids | Separate slots | — |
| I4 | Key pressed while connecting | Display opens before inputs | Input works once the picture shows. The first frame waits until the slot is online, the inputs channel has failed, or 2 s have passed; after those 2 s the connection stays see-only | — |
| I5 | Guest has Num Lock on | Connect, reconnect | Still on | — |

</frozen-after-approval>

## Code Map

Written before 10.2 is built; grep, names may have moved.

- `vnc_client/src/input.rs` — `VncInput`, `VncInputSlot`, `ConnectionGuard`, `VncInputRegistry`: to be moved. `vnc_client/src/driver.rs` — the start and stop releases to mirror.
- `windowing/src/vnc_sink.rs`, `vnc_keysym.rs`, `input_sink.rs`; `kvm_manager.rs` (`TargetKind`, `build_target`, `reconcile`, `active_target_is_vnc`); `window.rs:2453`; `source_editor.rs` (the see-only text for SPICE).
- `cli_interface/src/main.rs` — where VNC calls `begin_connection()` and passes the slot.
- `spice-client-glib` `auto/inputs_channel.rs`: `key_press`, `key_release`, `button_press`, `button_release`, `motion`, `position`. C side `channel-inputs.c`: calls are silently dropped unless the channel is ready; at most 8 motions are in flight and later ones are merged by the library; `button_press` sends pending motion first, which gives M8.

## Findings

- SPICE button numbers and mask order are RFB's (left 1, middle 2, right 3; mask 1, 2, 4), and wheel is buttons 4 and 5, so the message type fits both.
- The library asks for client mouse mode by itself. 10.4 overrides that with server mode, because a viewer that sends nothing would otherwise not know where the pointer is. With an input slot the override is left out.
- The library's `key_press` takes a set 1 code, with 0x100 added for codes that have the 0xe0 prefix.

- `Streaming` clears the window's "target unavailable" latch only if the sink is online then, and it is sent once, on the first frame: the reason for I4.
- Input calls only queue. Closing the channel throws the queue away, so releases need `flush_future`.
- When the inputs channel comes up, the library sends its stored lock state (0), and the server switches the guest's locks to match. Its `read_only` flag prevents that, but also blocks the mouse mode request.

## Order of calls in the driver

**Opening.** Just before connecting the inputs channel: `session.set_read_only(true)`. After its `Opened`, in an idle callback and not in the handler: clear it, ask for client mouse mode again, wait until `mouse_mode()` is client or server (not 0), send M9 and the start releases, `go_online`.

**Closing.** 1. Stop taking messages; if the connection number is stale or the channel is not ready, skip to 4. 2. Queue releases for held keys and buttons. 3. In the same turn `flush_future` on the inputs channel, 200 ms at most. 4. The closing steps of 10.4. 5. Signal done; `Drop` waits for it, 300 ms at most. The held record is not cleared on this path. `ConnectionGuard` ends the slot on every exit.

**Modifiers for the start releases:** 0x2a, 0x36, 0x1d, 0x11d, 0x38, 0x138, 0x15b, 0x15c.

**Buttons.** SPICE has one call for each button: compare the held mask with the new one, bit by bit.

## Tasks & Acceptance

- [x] 1a. Crate `remote_input` (root members; tokio with `sync` only): move the file, rename `Vnc*` to `RemoteInput`, `InputSlot`, `InputRegistry`; `Key.keysym` becomes `code`. No behaviour change, all VNC tests pass.
- [x] 1b. `Motion { dx, dy }` (coalesced by adding; the VNC driver ignores it) and the pointer mode in the slot (`Absolute` by default, `set_pointer_mode(gen, ..)`, ignored when stale), with tests.
- [x] 2. `windowing/src/pc_scancode.rs`: K1-K5, table tests, no two keys with one code (`KeyCode::Meta` unmapped; Pause's private code apart).
- [x] 3. `RemoteSink` (from `vnc_sink.rs`) with `Protocol`: K6, M1-M3, M6, M7, R3, R5 through the real trait methods for SPICE; the VNC tests unchanged. One report sends motion, then buttons, then wheel, and remembers what was accepted, so a retry after `Err(Full)` repeats nothing. The last absolute position is remembered in both modes.
- [x] 4a. `spice_client/src/input.rs`: a pure translator from messages to a list of library calls. Unit tests: K1, K4, M1-M3, M6-M9, R1, R4, stale connection numbers, held record.
- [x] 4b. Channel wiring in the opening order, a future on the GLib context instead of polling, `note_received` for every message (without it moves are refused for good after 32). I1, I4.
- [x] 4c. Pointer drawing: M4, M5.
- [x] 4d. Closing order: R2, including a program that drops the provider and exits at once.
- [x] 5. `kvm_manager.rs`, `window.rs`, `source_editor.rs`, `main.rs`: SPICE target kind; one `input_slot_key()` used on both sides, VNC's key unchanged, SPICE's with `spice:` in front; `active_target_is_vnc` covers SPICE too; I2, I3.
- [x] 6. Guest: load the PS/2 mouse module, close and forget removed inputs. Then `spice_client/tests/qemu.rs`, ignored, checked on the guest's serial log: K1, K2, M1, M2, M4-M9, R1, R2, R5, I5; M3 starts with a USB mouse and a tablet and removes and adds the tablet by QMP.

**Acceptance:** all tests pass, VNC's included; the guest log shows no key or button left down after R1, R2, R5.

## Change Log

- 2026-12-22: Helium and Opus plan reviews folded in.
- 2026-12-23: M3 in the QEMU tests holds no button while the tablet is removed: the guest's kernel releases a removed device's buttons itself. Held buttons over a mode change are covered by the unit tests of `input.rs`.
