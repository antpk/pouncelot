---
title: 'T12: control on a lost connection (6.5) and Windows system keys (6.2)'
type: feature
ticket: ''
created: '2026-12-29'
status: in-progress
baseline_revision: '4c451da'
route: full
route_source: pinned
risk: high
review: thorough
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context:
  - _bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md
  - AGENTS.md
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** A lost connection leaves control on and the pointer hidden (6.5). On Windows, Alt+Tab and the Windows key act on this computer instead of the source (6.2, P2-REQ-06, ticket 2.7).

**Approach:** 6.5 first, then 6.2, in separate commits. Success: the pointer is back at once on a loss, control returns only within the waiting time and only if the user did nothing else; on Windows the system keys reach the source and nothing ever stays stuck.

## Boundaries & Constraints

**Always:** INV-1 (no CH9329 configuration, no change to that code path), INV-2 (Linux behaves as before unless an item says otherwise). When in doubt, let go. Pouncelot's own way out of control always works. Every press gets its release. Tests use made-up time.

**Never:** a new crate; `cargo fmt` on whole files; `.unwrap()` in production code; Windows/Mac machines, real devices, windows on the owner's desktop.

</frozen-after-approval>

## Design decisions

### 6.5 Lost connection
- **No third control state.** On a loss control goes **off** (`set_kvm_state(Passive)`: releases, pointer back, hook out, gates closed, so nothing pressed meanwhile is ever sent) and the window remembers `resume_until`. Back in time: `set_kvm_state(Active)`. Not back, or the user acts: forget it.
- **What "lost" means** (asked every tick, so no status race): network sources with a driver (VNC, SPICE, Incus, RDP): the sink's slot is offline (`InputSink::connected()`, new, default `None`). GameStream has no such thing: the last network status is something else than `Streaming`. CH9329: never (unchanged).
- Taking control of a source that is offline counts as a loss at once (same 5 s).
- **The user acts** = switches the source, the source list is applied again, opens the settings or a list, the window loses the focus, or makes the control gesture (which then means "leave control": the wait ends and control stays off). The bar's Control button starts control normally.
- Setting `input.kvm_lost_timeout_seconds`, default 5, 0 to 60. **0 = no waiting:** control goes off at once and does not come back.
- On coming back, `release_everything` goes first. GameStream only: `set_forwarding(false)` must keep keys whose release was not accepted, so that they are released once the host is reachable.

### 6.2 Hook
- **Raw input off on Windows** (`listen_device_events(DeviceEvents::Never)`). winit registers for it by default and there is a report that a program's own low-level hook is then silent while its window has the focus. Pouncelot uses no device events. Not tried on Windows.
- **Swallowed:** left and right Windows key; Tab while Alt is down; Esc while Alt or Ctrl is down (so Alt+Tab, Alt+Esc, Ctrl+Esc, Ctrl+Shift+Esc). Everything else goes to the window as today. Injected keys (`LLKHF_INJECTED`: remote tools, on-screen keyboard) pass. AltGr's made-up left Ctrl (scan 0x21D) passes and does not count as Ctrl.
- **Order.** Swallowed and passed keys travel two paths. The hook records every key, swallowed or passed, in one queue. When winit delivers a key, the swallowed ones recorded before it are sent first; in `about_to_wait` the rest is sent up to the first passed key winit has not delivered yet (given up after 100 ms).
- **Repeats** of a swallowed key are swallowed and not forwarded. A "repeat" more than 2 s after the key's last event is a new press (its release was lost).
- **Local side:** a release is swallowed only if this hook swallowed that key's press. Keys down when the hook starts are the system's until released.
- **Ending while a swallowed key is down:** nothing new is swallowed, but its repeats and release still are (a lone repeat of the Windows key would open the Start menu); the hook is removed once they are up, at the latest after 2 s.
- **Letting go by itself:** no new press is swallowed when the queue is full, our window is not the foreground window, or the event loop has not asked for 1 s. A lost release (queue full) or losing the foreground (lock screen, UAC) makes the window release everything on the source.
- The hook's state lives on the hook thread (the callback runs there), so the callback takes no lock, writes no log and allocates nothing.
- **Modifier byte:** winit does not see a swallowed Windows key, so forwarding adds the GUI bit while one is held.
- Ctrl+Alt+Del and Win+L cannot be caught.

### Small findings (6.5)
| Finding | Checked | Action |
|---|---|---|
| Control can start behind an open list | real (triple Right Ctrl asks only for focus; `feed N` to a source left controlled) | fix |
| Settings take control of a source whose address changed under the same name | real (`apply_sources` compares names) | fix: compare `endpoint_key` |
| Pointer shows at a screen edge while controlling (Linux, macOS) | real (`apply_cursor_visibility` returns early only on Windows) | fix |
| Pointer may be free after losing and regaining focus | real as code (nothing re-grabs on `Focused(true)`); not tried | fix: grab again |
| macOS: pointer hidden but never held | real; `Locked` stops the pointer position from changing (`associate_mouse_cursor(false)`), which breaks our absolute positions. Not small or safe | leave, written here |
| Pointer captured while the window has no focus | real | fix: capture only with focus, then on focus gain |

### Ways in and out of control
"off" = `set_kvm_state(Passive)`: release all, pointer free, hook out (draining).

| Event | Keys and buttons | Pointer | Hook | Waiting to come back |
|---|---|---|---|---|
| Gesture / bar on | forwarded from now | captured if focused | in if focused | ends (bar); gesture while waiting = leave |
| Gesture off | release all | free | out | - |
| Connection lost | released here and, when reachable, there; none sent meanwhile | free at once | out | starts |
| Back in time | release all first, then new input | captured | in | ends |
| Time over, or 0 | stays released | free | out | ends |
| Focus lost | release all (control stays on, as today) | grab dropped by the system | out | ends |
| Focus gained | forwarded again | grabbed again | in | - |
| Settings open | off | free | out | ends |
| Settings close | - | captured if focused and on | in if on | not restarted; old resume only same endpoint, focused |
| List open | (control is off) | free | out | ends; no start while a list is open |
| Source switch (also rejected) | release at old source | follows the new source | out, then in for the new one | ends |
| Config file change | release at old source | follows | re-synced | ends |
| Shutdown | release all | free | removed, thread joined | ends |
| Crash | the source keeps what it last got | free | expected: Windows removes it (not confirmed in the docs) | - |
| Lock screen / UAC | release all (focus or foreground lost) | free | passes everything | ends |

### Hook key sequences (each a test on Linux)
| Sequence | This computer | Source |
|---|---|---|
| Alt down, Tab, Alt up | Tab swallowed; Alt passes | Alt, Tab, Alt in this order |
| Win alone | swallowed, no Start menu | Super down, up |
| Win + R | Win swallowed, R passes | Super down, R down, R up, Super up |
| Ctrl+Esc, Alt+Esc | Esc swallowed | same keys |
| Tab, Esc alone; Shift, Ctrl, Alt | pass | as today |
| Win already down at start | repeats and release pass | nothing new |
| Control ends with Win down | release still swallowed; nothing new swallowed | released by "release all" |
| Tab held | repeats swallowed | one press |
| Injected Win | passes | as today (winit) |
| AltGr, then Esc | Esc passes (fake Ctrl ignored, no `LLKHF_ALTDOWN`) | as today |
| Queue full | new press passes | release all if a release was lost |
| Release lost on the secure desktop | next press counts as new after 2 s | released on focus loss |

## Code Map

- `crates/windowing/src/window/window.rs` -- `set_kvm_state` :1445, `set_focused` :1093, `sync_shortcut_inhibit` :1088, `open_settings_panel` :714, `apply_panel_action` :807, `mark_target_unavailable` :1606, `toggle_to_active` :1618, `capture_pointer` :1684, `sync_pointer_to_control` :1715, `toggle_to_passive` :1732, `release_everything` :1771, `triple_ctrl_press` :1798, `hold_may_start` :1835, `finish_hold` :1879, `set_network_status` :1961, `apply_sources` :2129, `change_feed_state` :2439, `handle_keyboard_input` :3804 (forward block :4030), `KeyboardInput` arm :4176, `Focused` arm :4184, `about_to_wait` :4485, `apply_cursor_visibility` :4690, event loop built :2720, inhibitor attach :2951.
- `crates/windowing/src/window/forward_flow.rs` -- `forward_kvm_key_press` :756 and `forward_kvm_key_release` :805 (mod byte), `retry_pending_kvm_must_deliver` :513 (runs with control off; returns early while latched).
- `crates/windowing/src/input/input_sink.rs` -- `InputSink` :128, fake sink for tests. `remote_sink.rs` -- `queue_load` :583. `gamestream_sink.rs` -- `set_forwarding` :285 clears `held_keys` even if the release failed.
- `crates/remote_input/src/lib.rs` -- slot online/offline; drivers release the slot's held state on a new connection (no change).
- `crates/windowing/src/platform/shortcut_inhibit.rs` -- `InhibitBackend` :16, `ShortcutInhibit::sync` :60, `platform_backend` :96.
- `crates/pouncelot-config/src/lib.rs` -- `InputConfig` :938, `kvm_hold_seconds` pattern :986-1019. `crates/windowing/src/settings/live_apply.rs` -- `merge_live_with` :230, `live_changes` :347, `every_input_field_is_classified` :1434, `same_endpoint` :513. `settings_sections.rs` -- `render_input` :671, "Hold time" :726. `settings_panel.rs` -- `no_text_in_the_settings_is_too_small` :3713. `docs/configuration.md` `input` table :150.
- `crates/windowing/src/window/window_tests.rs` -- `set_kvm` :130, `wm_with_fake_sink` :1594.
- winit 0.30.13 on Windows: `PhysicalKeyExtScancode::to_scancode` gives set-1 codes, extended as 0xE0xx.

## Tasks & Acceptance

**Execution** (tests first, seen failing; one commit each):
- [x] A, 6.5 setting: `pouncelot-config/src/lib.rs`, `live_apply.rs`, `docs/configuration.md`.
- [x] B, 6.5 settings input: `settings_sections.rs`, `settings_panel.rs`.
- [x] C, 6.5 sinks: `connected()` in `input_sink.rs` + `remote_sink.rs`; `gamestream_sink.rs` keeps unreleased keys.
- [x] D, 6.5 waiting and coming back: `window.rs`, `window_tests.rs`.
- [x] E, 6.5 small findings: `window.rs`, `window_tests.rs`.
- [x] F, 6.2 pure decision and order queue: `platform/hook_logic.rs`, `platform/hook_logic_tests.rs`.
- [x] G, 6.2 wiring: `shortcut_inhibit.rs` (backend hands over keys), `window.rs` (merge, forward, GUI bit, release on interruption).
- [x] H, 6.2 Windows shell (`unsafe`): `platform/win_key_hook.rs`, `Cargo.toml` (`windows-sys` features), raw input off.
- [x] I, docs: tick 6.5 and 6.2, the real-machine list in 1.6, close the T5c entries in `deferred-work.md`.

**Acceptance Criteria:**
- WHEN the controlled source's connection is lost, the pointer shall be free and control off within one tick, with every held key and button released.
- IF the source returns within the waiting time and the user did nothing else, control shall come back, releases first; OTHERWISE it shall stay off.
- WHILE control is on and the window has the focus on Windows, the listed system keys shall reach the source in the order typed, counted as held.
- IF the hook cannot be installed or its thread ends, the system shall log one line and work as without it.

## Implementation Notes

- Planning: Qwen (medium) explored and drafted; the thread's agent checked it in the code and rewrote the design (the draft kept control on during the wait, assumed keys stay in order, missed raw input, and read the screen-edge finding as not fixable).

- A to G were built by Qwen (low) one at a time; A to C left no plan file of their own. The thread's agent wrote H (the Windows shell, the only `unsafe` code) and a fix found in E: the settings must not take control again of a source that now connects somewhere else.
- H: the hook lets go when its queue is full, when the window is not in front, or when the event loop has been silent for a second; after control ends it stays for up to 2 seconds to take the releases of keys it swallowed.
- Linux cannot show whether Windows calls the hook as expected; only a real computer can (1.6).

## Plan Change Log

## Review Triage Log
