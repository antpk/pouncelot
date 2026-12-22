---
title: 'Control a VNC machine'
type: feature
ticket: 3
created: '2026-12-21'
status: built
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

**Approach:** Input goes through one `VncInputSlot` per VNC source, kept in a `VncInputRegistry` that the window side (`KvmManager`) and the capture side (`main.rs`) both hold, keyed by the source's stable key (`device.id`, falling back to `host:port`). The capture thread calls `slot.begin_connection()` before starting each driver; that bumps a generation number and closes the slot. The driver, after login and the start-of-connection releases, calls `slot.go_online(gen)`, which creates a fresh bounded channel and installs its sender only if `gen` is still current. A `VncSink` (window side) checks the slot and `try_send`s under the slot's one mutex: no sender means offline. Every driver call on the slot carries its `gen` and is ignored when stale, so a dying driver can never touch a newer connection (INV-2). The driver alone owns the "possibly held" set, kept in the slot across connections, and releases it at the start of every connection (E09-REQ-12) and when the connection is stopped.

## Boundaries & Constraints

**Always:**
- INV-1 — nothing on the winit thread blocks: the sink only takes the slot mutex briefly and `try_send`s. Every `client.input` call runs on the driver's own `select!` task (vnc-rs's `recv_event` holds the client mutex across its await, `connection.rs:369`; never send from a spawned task) wrapped in the existing timeout + stop-watcher shape.
- INV-2 — a connection's input reaches only that connection: one slot per source, a generation check on every driver-side slot call, a fresh channel per `go_online`, and the old receiver dies with the old session. An old generation may send releases while it shuts down, never presses.
- INV-5 — the VNC sink never touches the serial worker or CH9329 configuration; `kvm.serial_port` on a VNC source stays ignored with the existing warning.
- The `InputSink` contract (`windowing/src/input_sink.rs:33-41`): `send_mouse_report`, `release_all`, `release_keys` and `set_forwarding` return `Err(SinkError::Full)` when refused, never `Ok(false)`.
- The window sends buttons, wheel and relative motion only through `send_mouse_report` (`window.rs:1820`, `:1905`, `:2167`) with an HID-order mask (bit0 left, bit1 right, bit2 middle); RFB wants left=1, middle=2, right=4. The sink swaps bits 1 and 2. Tests go through `send_mouse_report`, the real path.
- Absolute pointer only; relative motion in a report is ignored (motion-only report → `Ok(true)`).
- Per-key release, so the window must not treat an accepted VNC press as replacing pending releases (that rule is CH9329's).
- GameStream and capture-card KVM behave exactly as before (epic INV-4).

**Never:**
- Scancode extensions. (Changed by C1 in the Change Log: printing keys send the local layout's character; the US table is the fallback.)
- Clipboard, horizontal scroll, cursor shape, or a VNC "view only" toggle.
- The keyring-blocks-the-capture-thread hardening deferred from story 9.2 (row G) — its own follow-up.
- A general driver trait (story 11.1).

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| E09-REQ-11 | Type | KVM on, online; press and release `KeyA` | Server receives KeyEvent(0x61, down) then (0x61, up) | — |
| E09-REQ-11 | Modifier | Shift down, `KeyA`, Shift up | Shift_L down, 0x41 down/up, Shift_L up (the shifted character, RFC 6143 §7.5.4); a release names the keysym its press sent | — |
| E09-REQ-11 | Auto-repeat | `key_down(KeyA)` twice without `key_up` | One KeyEvent down on the wire; the guard resets on each new connection | — |
| E09-REQ-11 | Alt on a Mac | Alt pressed, `apple` login | Meta_L/R sent (Option on macOS); other logins get Alt_L/R | — |
| E09-REQ-11 | Unmapped key | A `KeyCode` with no keysym | Nothing sent; `Ok(false)` | — |
| E09-REQ-11 | Pointer | `mouse_move_absolute(x, y, w, h)`, remote screen 1920x1080 | PointerEvent at x·1920/w, y·1080/h clamped to the screen, current mask; `w` or `h` 0 → ignored | — |
| E09-REQ-11 | Buttons | `send_mouse_report` with left, then right, then middle | RFB masks 1, 4, 2 at the last pointer position | — |
| E09-REQ-11 | Wheel | `send_mouse_report(.., wheel = ±4)` (the window scales one line by 4) | One press+release of button 4 (up) or 5 (down); notches = max(1, |wheel| / 4), at most 10 | A send error stops the burst |
| E09-REQ-11 | Motion-only report | `send_mouse_report(mask unchanged, dx, dy, 0)` | Nothing sent; `Ok(true)` | — |
| E09-REQ-12 | Drop with Ctrl held | Ctrl down, connection drops, reconnects | First messages on the new connection: key-up for every modifier keysym (Shift/Control/Alt/Super/Meta L+R, ISO_Level3_Shift, Mode_switch) and every key in the held set, then PointerEvent mask 0 at the last known position (screen centre if none); only then new input | — |
| E09-REQ-12 | Drop mid-drag | Left down, connection drops, reconnects | Same releases; the pointer event carries mask 0 | Also checked against QEMU (ignored test) |
| E09-REQ-12 | Switch away | Ctrl held on A; the user switches to another source | A's driver, on stop, sends the pending releases and key-ups for its held set plus mask 0 before closing, within 250 ms; presses still queued are dropped | — |
| INV-2 | Stale driver | A's old driver ends after the new connection to A went online | The new connection stays online; the old driver's end and held-set writes are ignored (stale generation) | — |
| INV-2 | Old input after reconnect | Presses queued but unsent when the connection drops | None reach the new connection | — |
| INV-2 | Switch with a release pending | Channel full so the window keeps a pending release for A, user switches to B and back to A | Nothing from the old A connection arrives after the start-of-connection releases; nothing of A's reaches B | — |
| INV-2 | Two VNC sources | A and B configured; A live; a live apply removes B while B has a held-key record | B's release never enters A's channel; A unaffected | — |
| E09-REQ-13 | Offline press | Connection down, connecting or parked; `key_down` / a press in `send_mouse_report` | `Err(SinkError::Disconnected)`, nothing queued; the window latches "target unavailable" (key path included) | — |
| E09-REQ-13 | Offline release / toggle | Offline; `key_up`, `release_all`, `release_keys`, release-only report, `set_forwarding(true or false)` | `Ok(true)`: the next connection releases everything anyway | — |
| E09-REQ-13 | Offline motion | Offline; `mouse_move_absolute` | `Ok(false)`, no latch | — |
| E09-REQ-13 | Back online | Latched after a refused press; the active VNC feed reports Streaming | Latch cleared together with the mouse state and pending flags, as `toggle_to_active` does; GameStream unaffected | — |
| INV-1 | Full channel | `key_up` refused Full | `Err(Full)`; the sink remembers the key as owed so the window's `release_keys()` retry releases it; a later accepted press does not cancel it | — |
| INV-1 | Mouse flood | Moves fill the channel past half | Moves above half-full are refused `Ok(false)` so releases keep room; the newest position rides with the next Buttons message | — |
| INV-1 | Server stops reading | `client.input` does not complete | Session ends with "server stopped responding" within the existing timeout; the slot closes | — |

</frozen-after-approval>

## Code Map

- `windowing/src/input_sink.rs` -- `InputSink` trait (`:42`), contract (`:33-41`), HID mask bits (`:64-66`); `fake::RecordingSink`.
- `windowing/src/gamestream_sink.rs` -- model for held keys, absolute-suppresses-relative, mask diffing (`:298-313`), `set_forwarding` (`:285-296`), owed-release precedent (`:14-16`).
- `windowing/src/kvm_manager.rs` -- `TargetKind` (`:424`), `of_device` VNC → SeeOnly (`:450`), `build_target` VNC placeholder (`:516-535`), `KvmManager::new` (`:489`), `reconcile` (`:623-692`, needs the registry too), `with_sinks` (`:810`), kind tests (`:1477-1527`).
- `windowing/src/window.rs` -- `forward_absolute_mouse` (`:1762`), KVM toggle (`:1394-1580`), button/wheel reports (`:1820`, `:1905`, `:1944-1950`, `:2167`), `forward_kvm_key_press` (`:2291-2313`) and `apply_key_press_supersede` (`:4196-4212`), old-target releases (`:2017-2037`, `:2470-2612`), `SetNetworkStatus` (`:2415`), `update_kvm_connection_status` (`:4702`).
- `windowing/src/source_editor.rs` -- `KvmBlockKind::VncSeeOnly` and its "see-only" text (`:1056-1100`).
- `vnc_client/src/lib.rs` -- `VncTarget`, `VncProvider::connect`, `Drop` (`:228`).
- `vnc_client/src/driver.rs` -- `run_session` (`:221`), `stream_session` (`:598-788`), stop check (`:645`), `REFRESH_TIMEOUT`/`stop_watcher`.
- `vnc_client/src/screen.rs` -- screen size (`:40`, `:44`).
- `cli_interface/src/main.rs` -- `try_start_vnc` (`:680`), `reconnect_vnc_feed` (`:960`), Recreate/Idle (`:1598-1638`), Streaming publish (`:1972`), `KvmManager::new` (`:3154`).
- `vnc_client/tests/fake_server.rs`, `cli_interface/src/vnc_e2e.rs` -- fake RFB servers; extend to record client KeyEvent (type 4) and PointerEvent (type 5).
- vnc-rs: `X11Event::KeyEvent(ClientKeyEvent { keycode: keysym, down })`, `X11Event::PointerEvent(ClientMouseEvent { position_x, position_y, bottons })`; `input` returns once queued inside vnc-rs, not on the wire (`connection.rs:351-363`).

## Tasks & Acceptance

**Execution:**
- [x] 1. `vnc_client/src/input.rs` (new; add tokio `sync` to `vnc_client/Cargo.toml`) -- `VncInput` messages (Key { keysym, down }, Pointer { x, y, ref_w, ref_h }, Buttons { rfb_mask, pointer: Option<..> }, Wheel { notches }, ReleaseKeys, ReleaseAll); `VncInputSlot` (one mutex: `gen`, `Option<Sender>`, held keysyms, held mask, last pointer); `begin_connection() -> gen` (closes the slot), `go_online(gen) -> Option<Receiver>`, `end(gen)`, `record_held(gen, ..)` / `clear_held(gen, ..)` all no-ops when stale; a `ConnectionGuard` whose `Drop` calls `end(gen)`; `VncInputRegistry` (source key → `Arc<VncInputSlot>`, `slot_for`, `remove`). Unit tests: stale gen ignored, offline closes the sender, guard drop ends -- INV-2, E09-REQ-13.
- [x] 2. `windowing/src/vnc_keysym.rs` (new) -- winit `KeyCode` → X11 keysym, US layout: letters (lowercase), digits, punctuation, F1-F24, navigation, editing, keypad, modifiers (0xffe1-0xffec), CapsLock 0xffe5. Unmapped → `None`. Table tests -- E09-REQ-11.
- [x] 3. `vnc_client/src/driver.rs` + `lib.rs` -- `VncTarget` gains `input: Option<(Arc<VncInputSlot>, u64)>`. After login: send key-ups for all modifier keysyms (incl. Meta_L/R 0xffe7/8, ISO_Level3_Shift 0xfe03, Mode_switch 0xff7e) and the slot's held set, then PointerEvent mask 0 at the last position or screen centre, then `go_online(gen)`; never go online if a release fails. In `stream_session` add a `select!` arm on the receiver: coalesce adjacent Pointer messages only, scale to `ScreenImage` size, mark a key or button held *before* `client.input` and clear only after the release is sent, Wheel as button 4/5 press+release keeping the mask, ReleaseKeys/ReleaseAll expanded from the held set. On stop: drain releases only (drop presses), release the held set and mask 0, bounded to 250 ms, then end. Fake-server tests (server records type 4/5 messages) for the E09-REQ-11/12 and INV-2 driver rows -- E09-REQ-11, 12, INV-1, INV-2.
- [x] 4. `windowing/src/vnc_sink.rs` (new; `windowing` gains a `vnc_client` dependency) -- `VncSink` over one `Arc<VncInputSlot>`: per the matrix (offline press `Disconnected`, offline release/toggle `Ok(true)`, offline motion `Ok(false)`, Full on must-deliver calls, moves refused above half-full); `send_mouse_report` diffs the mask against the last accepted one and swaps bits 1/2, maps wheel to notches; `key_up` refused Full records an owed key that `release_keys()` sends as ReleaseKeys; repeat guard reset when the slot's gen changes; `same_channel` = same slot; `queue_load` real numbers; `set_forwarding` always `Ok(true)` (false also sends ReleaseAll best effort); new trait method `press_replaces_state()` (default true) returns false. Unit tests per matrix row through the real methods -- E09-REQ-11, 13, INV-1.
- [x] 5. `windowing/src/kvm_manager.rs`, `window.rs`, `source_editor.rs` -- `TargetKind::Vnc { key }` from `of_device`; `KvmManager` keeps the registry (`new` and `reconcile`) and `build_target` builds a `VncSink` on `registry.slot_for(key)`; removed VNC targets drop their registry entry after their release. Window: `forward_kvm_key_press` latches on `Disconnected`; `apply_key_press_supersede` and `toggle_to_active` respect `press_replaces_state()`; on Streaming for an active VNC target clear the latch, `reset_kvm_mouse_state()`, pending flags and `kvm_last_mouse_pos`. Editor: replace the VNC "see-only" block with normal KVM text. Update kind tests; GameStream/card unchanged -- E09-REQ-11, 13, INV-4, INV-5.
- [x] 6. `cli_interface/src/main.rs` + `vnc_e2e.rs` -- create the registry, hand it to `KvmManager::new` and the capture thread; `try_start_vnc` calls `begin_connection()` on the source's slot and passes `(slot, gen)` in `VncTarget`; every path that drops the VNC provider (switch, Recreate/Idle, shutdown) relies on the driver's stop releases and guard. End-to-end tests through the capture loop for the ticket's verify cases: drop with Ctrl held, drop mid-drag, switch away and back with a release pending (made deterministic by a full channel) -- each ends with everything released and no old input after reconnecting; plus A→B→A and the stale-driver case -- E09-REQ-12, INV-2.
- [x] 7. `vnc_client/tests/qemu.rs` (ignored) -- mid-drag drop against QEMU: button held, drop, reconnect, then a click elsewhere is not a drag (check QEMU's per-client mask handling) -- E09-REQ-12.

**Acceptance Criteria:**
- E09-REQ-11: WHILE KVM is on and the VNC source is online, keys, pointer moves, left/middle/right clicks and wheel notches shall reach the server as the matrix describes.
- E09-REQ-12: WHEN a VNC connection opens, the first input messages on it shall be the releases, before any user input; WHEN the user switches away, the old connection shall send its releases before closing.
- E09-REQ-13: WHILE the VNC source is offline, presses shall be refused and nothing shall be queued for later; WHEN its picture returns, input shall flow again without toggling KVM.
- INV-2: WHEN a connection is replaced, no input accepted for the old connection shall reach the new one, and no source's input shall reach another source.

## Implementation Notes

Batch 1 (tasks 1, 2, 3, 7), built directly from this plan without re-planning.

### Task 1 — `vnc_client/src/input.rs` (commit b88c2ec)

`VncInput` (Key / Pointer / Buttons / Wheel / ReleaseKeys / ReleaseAll),
`PointerPos`, `VncInputSlot` (one mutex: `gen`, `Option<Sender>`, held keysyms,
held mask, last pointer) with `begin_connection` / `go_online` / `end` /
`record_key_held` / `clear_key_held` / `record_mask` / `record_pointer` /
`clear_held` / `held_state` / `last_pointer`, `ConnectionGuard` (Drop → `end`)
and `VncInputRegistry`. Every slot call is a no-op on a stale generation, so a
dying driver can never touch a newer connection (INV-2, plan P2). Added tokio
`sync` to `vnc_client/Cargo.toml`; `Cargo.lock` changed only for that. A
`try_send(gen, msg)` helper was added for the window side to hand a message to
the live generation without blocking — `Err(Offline)` when `gen` is stale or no
connection is online, `Err(Full)` when the channel is saturated (task 4's
`VncSink` will wrap it). Unit tests cover the stale-gen, offline-closes-sender
and guard-drop rows.

### Task 2 — `windowing/src/vnc_keysym.rs` (commit 0518556)

`keysym_for_key_code(KeyCode) -> Option<u32>` maps a winit `KeyCode` to its X11
keysym for the US layout: lowercase letters, digits, US punctuation, F1–F24,
navigation/editing, keypad and the `0xffe1..=0xffec` modifiers plus CapsLock
(`0xffe5`). Unmapped keys return `None` (matrix row "Unmapped key"). The table
lives in `windowing` so winit stays out of `vnc_client` (plan P11); no
`vnc_client` dependency was added. Registered in `windowing/src/lib.rs`. Tests:
`keysym_table_matches_the_matrix`, `unmapped_keys_return_none`,
`all_letters_and_digits_map`. Note for batch 2: winit 0.30 spells these
`Quote`, `ContextMenu`, plain `Meta` ("also called Super") and `SuperLeft` /
`SuperRight` — there are no `MetaLeft`/`MetaRight`/`Compose`/`AltGraph`
variants.

### Task 3 — driver input wiring (commit a33767a)

`VncTarget` gains `input: Option<(Arc<VncInputSlot>, u64)>`. The driver clones
it and, once the handshake succeeds, sends the start-of-connection releases
every modifier keysym, every key the slot records as held, and a mask-0 pointer
lift at the last recorded position — then `go_online(gen)`. A stale generation
stays view-only. `stream_session` grows a `select!` arm that drains the slot and
is the only task that calls `client.input` (plan P12); every send is bounded by
a 1 s guard. The matrix is honoured: a key/button is marked held *before* its
press is sent and cleared only after its release goes out (plan P3); adjacent
pointer moves coalesce to the newest; the pointer is scaled to the `ScreenImage`
size; wheel becomes button 4/5 press+release per notch keeping the mask;
ReleaseKeys/ReleaseAll expand from the held set. The stop path releases the held
set and mask 0 within 250 ms and drops queued presses on the way out. Every
existing `VncTarget` construction passes `input: None` for now (batch 2 wires
`main.rs`). Deviation from the plan text: the start-of-connection pointer lift
is **skipped when no position was ever recorded** — the remote screen size is
unknown before the first SetResolution, and sending (0,0) could hit a macOS hot
corner (plan P10); the last recorded position is used once one exists. Eleven
driver-side tests in `fake_server.rs` (server records type 4/5 messages): type,
modifier, pointer scaling + clamp, degenerate pointer ignored, button masks,
wheel, drop with Ctrl held, drop mid-drag, stale driver after a new go_online,
presses queued before a drop never reach the next connection, switch-away stop
releases.

### Task 7 — QEMU mid-drag drop (commit cf3ab10)

Ignored test `qemu_mid_drag_drop_then_click_stays_healthy` in
`vnc_client/tests/qemu.rs`: boot headless QEMU, start a drag (pointer move +
left button down), drop the connection mid-drag, reconnect on a new generation,
then click elsewhere. Helpers boot QEMU, connect with retry (QEMU serves one
client at a time) and assert session health. **Limitation:** RFB is one-way —
the server never echoes input back, reports no button state, and a diskless
guest (SeaBIOS) gives no on-screen response to a click — so the exact releases
and QEMU's per-client mask reset (why the follow-up click is a fresh press, not
a drag continuation) cannot be asserted through the protocol here. The
in-process `fake_server` tests pin those bytes (type 4/5) exactly; this test
proves the whole sequence is accepted by a real server without a protocol error
and the session stays healthy. Both ignored QEMU tests pass against QEMU
11.1.4.

Batch 2 (tasks 4, 5, 6), built directly from this plan without re-planning. The new end-to-end tests exposed and pinned down two real bugs in the batch-1 driver stop path; the fix is a separate commit (`1ab800a`).

### Task 4 — `windowing/src/vnc_sink.rs` (commit 0a7c986)

`VncSink` implements `InputSink` over one `Arc<VncInputSlot>`, per the matrix:
offline press → `Err(Disconnected)` (the window latches), offline release /
`release_keys` / `release_all` / `set_forwarding` → `Ok(true)`, offline motion →
`Ok(false)`; a saturated channel refuses must-deliver calls with `Err(Full)`
while a refused press is dropped (never retried). `send_mouse_report` diffs the
HID mask against the last accepted one and swaps bit 1 (right) / bit 2 (middle)
to RFB order (right = 4, middle = 2), carrying the latest absolute position;
wheel becomes `max(1, |wheel|/4)` notches capped at 10, sent as button 4/5
press+release bursts keeping the mask. Motion above a half-full channel is
refused but remembered, so it rides the next `Buttons` message (plan P8). A
`key_up` refused `Full` records an owed key that `release_keys()` sends as
`ReleaseKeys`. `same_channel` = same slot (plan P1); `queue_load` reports the
slot's real numbers — `vnc_client` grew a queued counter (`note_received`,
`queue_load`) and the driver notes each drained batch; `set_forwarding` always
returns `Ok(true)` (false also sends `ReleaseAll` best effort). New trait hook
`InputSink::press_replaces_state()` (default `true`; `VncSink` returns `false` —
plan P5): an accepted VNC press does not cancel an owed release. Unit tests run
per matrix row through the real methods.

### Task 5 — kvm_manager / window / source_editor (commit c381c17)

`kvm_manager`: `TargetKind::Vnc { key }` — a KVM-enabled VNC feed builds a
`VncSink` on `registry.slot_for(key)` where the key is
`ConfigDevice::vnc_source_key()` (device id, else `host:port`); see-only
otherwise. No serial worker is opened and `kvm.serial_port` is ignored for VNC.
`KvmManager::new` takes the shared `Arc<VncInputRegistry>`; `reconcile` drops a
removed VNC target's registry entry so a removed slot is never handed to a new
target — the old sink keeps its `Arc`, so the window's pending release-all still
reaches the old connection (plan P1). New `active_target_is_vnc()`.
`window.rs`: `forward_kvm_key_press` latches `kvm_target_unavailable` on
`SinkError::Disconnected` (E09-REQ-13); an accepted press supersedes pending
releases only when the sink's `press_replaces_state()` is true (CH9329 rule — a
VNC press does not replace state, so a pending VNC release survives). A
`Streaming` status for an active VNC target clears the latch, the pending
release flags and `reset_kvm_mouse_state()` (including `kvm_last_mouse_pos`);
GameStream is untouched (plan P7). `source_editor.rs`: the VNC "see-only" text
is gone (plan P14). The fake `RecordingSink` can script `press_replaces_state`
for the window tests.

Deviation from the task-4 text: the sink no longer holds the generation the
driver took — it reads `VncInputSlot::current_gen()` on every operation and
resets its per-connection state (owed keys settle, mask diff restarts all-up)
when a newer connection replaced the old one. The sink outlives every driver
(the capture thread replaces the driver on each reconnect while the sink stays
installed), which is what makes reconcile and reconnect correct; the matrix's
*Auto-repeat* row (guard resets on each new connection) needs the live
generation anyway. `VncInputSlot::current_gen()` was added to `vnc_client` for
this and landed in the task-5 commit.

### Task 6 — wiring + end-to-end tests (commits aa7c44b, 1ab800a)

`main.rs` creates one `VncInputRegistry`, shared with the capture thread and
the window's `KvmManager`. Every VNC start (`create_capture_for_feed`,
`reconnect_vnc_feed`, `switch_capture_for_feed`) claims the source's slot via
`begin_connection()` and hands `(slot, gen)` to the driver in
`VncTarget.input`; a source with no registry key stays view-only (defensive
only — the key is total for VNC devices). `pouncelot-config` grew
`ConfigDevice::vnc_source_key()` so both sides compute the same key.
`vnc_e2e`: the fake server records Key/Pointer events (type 4/5) and serves one
connection per thread; five tests pin the matrix's drop/switch rows through the
real capture path: drop with Ctrl held (gen 1 releases it), drop mid-drag (the
mask-0 lift at the last position), switch away and back with a release pending
(the channel filled to capacity so the release is queued, then the drop; gen 2
sees exactly one new press), A→B→A (each source clean, no leak), and the
stale-driver case (the old capture stays alive while a second source starts;
its drop never closes the new connection, and the new generation's sends still
land). E09-REQ-12/13, INV-2.

**Stop-path bugs found by these tests (fix commit 1ab800a).** The first runs of
the two drop tests failed: the server never saw the releases. Two causes, both
in the batch-1 driver:

1. `send_input_event` resolves `Ok(())` through its stop-watcher branch — but
   `release_on_stop` runs precisely *after* the provider's drop set the flag,
   so every stop-path release raced the watcher (some went out, some were
   skipped). The stop path now sends through `send_stop_input`, which watches
   only the send timeout.
2. `client.input()` returns once vnc-rs has the message *queued*, not once its
   network task wrote it to the socket. The driver's runtime drops as soon as
   the session returns, cancelling that task — the queued releases died with
   it. A `STOP_FLUSH_GRACE` (50 ms, generous for small buffer copies; still
   far inside INV-1's one second) lets the task flush first.

The batch-1 fake-server tests (`drop_with_ctrl_held`, `drop_mid_drag`,
`switch_away_stop_releases`) assert the same delivery but passed under their
timing; the new e2e tests — which go through the full capture path — lost the
race consistently. After the fix, all of them pass (8/8 repeat runs of the
three batch-1 stop tests).

**QEMU flake report (batch 1 note).** The brief reported one failed run in
eight of the ignored QEMU tests. After the stop-path fix was applied I ran
`cargo test -p vnc_client --test qemu -- --ignored --test-threads=1` ten
times: 20/20 test passes, no reproduction. The fix removes a real race on the
stop path, but the QEMU test only asserts session health (RFB is one-way, so
release bytes are not observable there), so the old race was not an obvious
cause of that failure; what remains is QEMU boot/handshake timing under load
(`boot_qemu` waits up to 30 s for the port, `connect_with_input` retries up to
40 s because QEMU serves one client at a time). No code change was made for
the flake; if it recurs, capture the failing test's panic message.

### Review fixes (C1-C16)

- Committed by Qwen: C1 (c75f6cf), C2 (850f326), C4/C5/C6/C9/C10/C11/C16 (1fea25a), C3 (00c7201), C7 (fa0fd39), C8 (ef064cc, 7a6a8bb). The run was stopped when its context filled up; C12 was finished by the orchestrator.
- C12: `VncProvider::drop` waits up to 300 ms for the driver thread, then leaves it detached.
- Corrections to 1fea25a, found while finishing C12:
  - `release_on_stop` no longer clears the held record. `client.input` only queues, so on a dying link the releases may never arrive; the next connection's start releases repeat them. Tests: `switch_away_stop_releases_the_held_set`, `drop_with_ctrl_held_releases_modifiers_and_held_key_first`, `server_cut_while_held_is_released_by_the_next_connection`.
  - A key is recorded as held before its press is sent again (plan P3); 1fea25a had moved it after the send.
- C13: 94884fe; the stop-path tests count only events after the action under test. The stale-driver test's fixed sleep is gone, since the drop now waits for the driver (C12).
- QEMU test failure explained: QEMU announces 640x480 at first and 720x400 about 30 ms later (4 of 4 boots measured), and the first-picture test could read the size in between. It now waits for the size to settle; 18 of 18 runs pass. Test-only fault.
- C15 (INV-4 note): a CH9329 key press that returns `Disconnected` now latches the target as unavailable, as the mouse paths already did.

## Plan Change Log

- **C2 (2026-12-22, measured on the owner's Mac over VNC):** macOS takes Super and Alt both as Command and only Meta as Option, so Alt is sent as Meta for `apple` logins. Cmd+Shift+3/4 reach macOS correctly (key 21, Shift+Cmd, taken as a system shortcut); no screenshot appears because that Mac's `/usr/sbin/screencapture` is killed at launch by a code-signature check, which is not a Pouncelot fault.
- **C1 (2026-12-21, owner test on the Mac):** Shift+number typed the number. The plan wrongly said the server applies Shift; macOS types the keysym it is sent. Printing keys now send the character the user's own layout produced (my-desktop is set to a UK layout), with the US table, Shift applied, as the fallback.

## Review Triage Log

Plan review (before build), Helium (H) and Opus (O), 2026-12-21. All patched into the plan above.

| # | Source | Finding | Verdict | Route | Evidence/action |
|---|--------|---------|---------|-------|-----------------|
| P1 | H1, O2 | One app-wide bridge mixes sources: `same_channel` reclaims A's release onto B, removed-target releases land in the live connection, A→B→A loses A's held set | high | patch | One slot per source in a registry keyed by `device.id` / `host:port`; `same_channel` = same slot |
| P2 | H3, O1 | A dying driver's `set_online(false)` / held-set writes can override a newer connection (provider drop does not join) | high | patch | Generation per `begin_connection`; every driver-side slot call carries it; `ConnectionGuard` ends on drop |
| P3 | H4, O1 | Online check and `try_send` race the sender swap; held set recorded after `input` misses keys | high | patch | One mutex for check+send; `Option<Sender>` replaces the online flag; mark held before `client.input` (it returns on queueing) |
| P4 | O3, H6 | Window sends buttons/wheel only via `send_mouse_report` in HID bit order; wheel arrives ×4 | high | patch | Mask diff + bit 1/2 swap; notches = max(1, |wheel|/4); tests through `send_mouse_report` |
| P5 | O4 | An accepted press clears pending releases (CH9329 rule) → Ctrl stays held on VNC | high | patch | `press_replaces_state()` trait hook; owed key for `release_keys()` retries |
| P6 | H2, O5 | `forward_kvm_key_press` ignores `Disconnected`; `set_forwarding(true)` while connecting would latch | high | patch | Latch on `Disconnected` in the key path; `set_forwarding` always `Ok(true)` |
| P7 | H5, O11 | Clearing the latch on Streaming fires for GameStream and leaves stale mouse state | medium | patch | Only for an active VNC target; reset mouse state, pending flags, last position |
| P8 | O6 | Pointer flood fills the channel, starving releases | medium | patch | Refuse moves above half-full; newest position rides with Buttons |
| P9 | O7 | Switching away leaves keys held on the old machine until a later reconnect | medium | patch | Driver drains releases and releases its held set on stop, bounded 250 ms |
| P10 | O8 | Start releases incomplete; (0,0) can hit a macOS hot corner; QEMU mask semantics unverified | medium | patch | Extra modifier keysyms; last position or centre; QEMU mid-drag ignored test |
| P11 | H7, O9 | `keysym.rs` in `vnc_client` pulls in winit; tokio `sync` only via vnc-rs | low | patch | Keysym table in `windowing`; add `sync` feature |
| P12 | O10 | vnc-rs `recv_event` holds the client mutex across await | low | patch | Send input only from the `select!` task (Boundaries) |
| P13 | O12, H8 | Repeat guard across reconnects, `ref_w/h == 0`, adjacent-only coalescing, wheel burst errors | low | patch | Matrix rows and task 3/4 text |
| P14 | H9 | `source_editor.rs` still says VNC is see-only; wrong line refs | low | patch | Task 5 editor change; Code Map refs corrected |

Code review (after build, `git diff bc26951 6006c83`), Helium (H), Opus (O) and Qwen (Q), 2026-12-21. I verified each against the code. Route "fix" rows are fixed in the review-fix batch (C1-C15).

| # | Source | Finding | Verdict | Route | Evidence/action |
|---|--------|---------|---------|-------|-----------------|
| C1 | H1, O1 | Wheel ORs button *numbers* 4/5 into the RFB mask: scroll up = right click, scroll down = left+right. Test pins the wrong values. (Q said it was correct.) | high | fix | vnc-rs writes `bottons` straight to the wire; RFB bit n-1 = button n. Use 0x08 / 0x10; fix the test |
| C2 | H2, Q-M1 | `ReleaseKeys` arm calls `clear_held`, which also zeroes `held_mask`: a drag in progress is forgotten and later never lifted | high | fix | Add `clear_held_keys(gen)`; ReleaseKeys clears keys only. Test: ReleaseKeys while a button is held, then drop, mask-0 lift seen |
| C3 | H3, O4 | `reconcile` calls `registry.remove(key)` for a removed target even when a new target (rename, shared host:port) uses the same key: the live sink is orphaned until restart | high | fix | Remove a key only when no target in the new list has that key. Test: rename a VNC source, slot_for(key) still returns the sink's slot |
| C4 | H4, O2 | `send_input_event` returns Ok when the stop watcher wins (unbiased select): callers clear held records / record mask for releases that were never sent; start releases can clear the held set and go online after stop | medium | fix | Distinct `Stopped` outcome; update held records only after a real send (buttons: record `held|new` before, `new` after); once stop is set, releases go through `send_stop_input`; no `go_online` after a stop |
| C5 | O3 | A stale or stopping driver can still drain buffered presses and send them unrecorded: INV-2 says old generations send releases only | medium | fix | Before each key press / button-down, skip it if stop is set or `slot.current_gen() != gen` |
| C6 | H6, O6, Q-L2 | `stream_session` starts `last_pointer = None`; Buttons/Wheel/ReleaseAll fall back to (0,0) — the macOS hot corner P10 avoids | medium | fix | Seed from `slot.last_pointer(gen)`; with no position: Buttons/Wheel use the screen centre, ReleaseAll skips the pointer event when the mask is 0 (centre otherwise) |
| C7 | O5 | `toggle_to_active` clears pending release flags unconditionally; for VNC that discards a refused release and leaves keys down | medium | fix | Keep pending flags when `!press_replaces_state()`. Test via RecordingSink |
| C8 | H7 | `SetNetworkStatus(Streaming)` carries no source: a queued Streaming from VNC A can clear B's latch/state while B is still connecting | medium | fix | Clear the latch only if the active VNC sink is online (`queue_load().is_some()`); otherwise ignore |
| C9 | Q-M2 | Session error paths (input send timeout, refresh timeout) end without releasing held keys/mask | medium | fix | Best-effort `release_on_stop` on the Err path, same 250 ms bound |
| C10 | Q-L1 | A stale driver's stop path still sends the 13 modifier releases on its old connection; on a shared X keyboard this can lift a key the new connection just pressed | low | fix | `held_state(gen) == None` means not the owner: send nothing |
| C11 | H8 | Stop path can take 300 ms (250 ms releases + 50 ms flush grace) | low | fix | Put the releases and the flush grace under one 250 ms deadline |
| C12 | O7 | Shutdown never waits for driver stop-path releases | low | fix | Keep the driver thread's JoinHandle; on provider drop join for up to 300 ms (never longer) |
| C13 | H5, O10, Q-tests | Stop-path tests assert entries already present from the start releases; switch test ignores whether the release was refused; fixed sleeps; `CONTROL_L = 0xffe4` is Control_R | low | fix | Snapshot event counts before drop and assert on the suffix; rename/fix constant; wait_until instead of sleeps where it decides the result |
| C14 | O8 | `release_keys` retry releases the whole held set, incl. keys the user still holds | low | defer | Matches CH9329 semantics; only after a full channel. Revisit if seen in use |
| C15 | O9 | A key press getting Disconnected now latches for CH9329 too | low | accept | Consistent with the mouse paths; harmless. Recorded as an INV-4 note |
| C16 | Q-L3 | `scale_pointer` multiply could overflow with a huge server size | low | fix | `saturating_mul` |

## Design Notes

- **Why a slot per source:** the sink is built by `KvmManager` on the window side when sources load; the driver is built on the capture thread per connection and replaced on every reconnect. The slot is the one object both hold for a source. The generation number plus a fresh channel per `go_online` makes INV-2 hold even when an old driver thread is still shutting down (provider drop does not join it).
- **Release set:** VNC has no "release all" message, and servers such as macOS keep a key held when a client vanishes. The slot remembers which keysyms and buttons were (possibly) down — marked before sending, because `input` returns once queued — and the next connection releases those plus every modifier keysym.
- **Wheel:** RFB has no wheel message; buttons 4 and 5 are pressed and released per notch with the current mask kept.
- **Mac keys:** macOS Screen Sharing maps Super to Command and Alt to Option; the owner checks this on the Mac. No remapping in this story.
- **Offline vs full:** `Disconnected` for presses latches the window's "target unavailable" state, which stops forwarding until the picture returns; `Full` is only for a saturated channel, which the window retries. (The status line does not show the latch today; not in scope.)

## Verification

**Commands:**
- `make native-check` -- expected: no errors
- `DISPLAY=:99 make native-test` -- expected: all tests pass
- `CARGO_TARGET_DIR=target/host cargo clippy --all --all-targets` -- expected: 0 errors
- `CARGO_TARGET_DIR=target/host cargo test -p vnc_client --test qemu -- --ignored --test-threads=1` -- expected: passes

**Manual checks:**
- Owner on the Mac (my-desktop, test AppImage): type in a text editor including Shift, Ctrl/Command shortcuts; drag a window; scroll a page; then hold Ctrl, cut the network, restore it, and check no key stays held.
