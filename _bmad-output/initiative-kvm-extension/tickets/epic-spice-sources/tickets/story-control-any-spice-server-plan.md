---
title: 'Control any SPICE server'
type: feature
ticket: 5
created: '2026-12-22'
status: ready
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
| K4 | Pause, Print Screen | | Print Screen 0x137. Pause has no one-code form in this protocol: 0x146 (Ctrl+Break), the same as other clients | — |
| K5 | Unmapped key | F13 and up, media keys | Nothing sent, `Ok(false)` | — |
| K6 | Auto-repeat | Key held | One press; the guest repeats | — |
| M1 | Pointer, client mode | The server accepts it (tablet, or guest agent) | Position scaled to the shown area plus its offset in the surface (P8 of 10.4), clamped; relative motion ignored | — |
| M2 | Pointer, server mode | Guest has only a mouse | Relative motion sent; absolute positions ignored | — |
| M3 | Server changes mode | Tablet driver loads after boot | The next motion uses the new mode; nothing is stuck, held buttons keep their state | — |
| M4 | Pointer seen, client mode | User moves | Drawn at the position last sent (the server does not report it back). Moving alone gives new frames, within `max_fps` | — |
| M5 | Pointer seen, server mode | | Drawn where `cursor-move` says, as 10.4 | — |
| M6 | Buttons | Left, right, middle | SPICE buttons 1, 3, 2, with the mask in SPICE order (left 1, middle 2, right 4) | — |
| M7 | Wheel | One notch up, down | Press and release of button 4, 5; at most 10 a report | — |
| M8 | Click after a move | Move then click at once | The click lands at the new position | — |
| R1 | Drop with Ctrl held, or mid-drag | Connection drops, comes back | First messages: release of all eight modifiers, every held key, every held button; then new input | — |
| R2 | Switch away with a key held | | Releases sent on the old connection before it closes, within 250 ms | — |
| R3 | Pressed while offline | | Refused and never sent later; releases settle | As 9.3 |
| R4 | Old driver ends late | A newer connection is online | The newer one is untouched | — |
| R5 | Release-all, KVM off, window loses focus | Key and button held | All released | — |
| I1 | No inputs channel | It fails or never opens | The picture stays; input is refused as offline | One warning |
| I2 | KVM off for the source | `kvm.enabled: false` | See-only, as VNC | — |
| I3 | SPICE and VNC source with the same address | | Separate slots | — |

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

## Tasks & Acceptance

- [ ] 1. Crate `remote_input`: move the file, rename `Vnc*` to `RemoteInput`, `InputSlot`, `InputRegistry`; `VncInput::Key.keysym` becomes `code`. One commit without behaviour change; all VNC tests pass. The next commit adds `Motion { dx, dy }` (coalesced by adding) and the pointer mode in the slot (`Absolute` by default, `set_pointer_mode(gen, ..)`, ignored when stale), with tests.
- [ ] 2. `windowing/src/pc_scancode.rs`: winit `KeyCode` to set 1 code. K1-K5, table tests including no two keys with the same code.
- [ ] 3. `RemoteSink` (from `vnc_sink.rs`) with `Protocol`: K6, M1-M3, M6, M7, R3 through the real trait methods, for SPICE; the VNC tests unchanged. In relative mode a full channel returns `Err(Full)`, so the window keeps the motion.
- [ ] 4. `spice_client`: `SpiceTarget.input: Option<(Arc<InputSlot>, u64)>`; connect the inputs channel only when it is set; start releases then `go_online` when that channel opens **and** the mouse mode is known; stop releases in the closing sequence of 10.4, before the sockets are shut down, with at most 250 ms for them to be written; M4. Receive with a future on the GLib context, not a polling timer.
- [ ] 5. `kvm_manager.rs`, `window.rs`, `source_editor.rs`, `main.rs`: SPICE target kind, slot per source (key with the kind in it, I3), I2.
- [ ] 6. `spice_client/tests/qemu.rs`, ignored: the guest prints each input event on its serial port. K1, K2, M1, M2, M4, M6-M8, R1, R2 checked there; M3 with QMP `device_del`/`device_add` of the tablet.

**Acceptance:** all tests pass, VNC's included; the guest log shows no key or button left down after R1, R2, R5.

## Change Log
