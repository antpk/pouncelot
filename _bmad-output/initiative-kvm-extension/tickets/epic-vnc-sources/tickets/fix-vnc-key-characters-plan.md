---
title: 'VNC: accents, AltGr, Caps Lock and keypad send the right key'
type: bugfix
ticket: ''
created: '2026-12-22'
status: ready
baseline_revision: ''
route: full
route_source: pinned
risk: medium
review: 'findings from the Opus and Helium code reviews of 195ca69 and 33427bd, checked against winit 0.30.13'
context: [AGENTS.md, _bmad-output/initiative-kvm-extension/tickets/epic-vnc-sources/tickets/story-control-a-vnc-machine-plan.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** E09-REQ-11

**Problem:** 195ca69 sends the character the local layout produced, but the window passes on only "one character or nothing", and "nothing" falls back to the US table. So German `´` then `e` types `=é`, AltGr is sent as Alt (Option on a Mac) while the character is typed, and Caps Lock turns Ctrl+C into Ctrl+Shift+C.

**Approach:** The window tells the sink what winit really reported, as a small enum instead of `Option<char>`. The VNC sink decides from it. CH9329 and GameStream ignore it, as now.

## Boundaries & Constraints

**Always:** a release names the keysym its press sent; a key whose press sent nothing has no release. Only VNC changes.

**Never:** guessing the script of the user's layout; remapped modifiers (`ctrl:nocaps`); following a layout switch while a key is held.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected |
|----|----------|---------------|----------|
| V1 | Dead key | German `´`, then `e` | Nothing for `´`, then `é` |
| V2 | Dead key, then Space | German `^`, then Space | `^` alone |
| V3 | Cancelled or multi-character compose | winit gives no single character for a printing key | Nothing sent, never the US character |
| V4 | AltGr, ordinary server | German AltGr+Q | ISO_Level3_Shift (0xfe03) down, `@` down and up, 0xfe03 up; never Alt_R |
| V5 | AltGr, `apple` login | UK AltGr+4 | `€` only; nothing for AltGr |
| V6 | Right Alt on a US layout | winit reports `Alt` | Alt_R (Option on a Mac), as before |
| V7 | Caps Lock and a shortcut | Caps Lock on, Ctrl+C; Ctrl+Shift+C | `c`; `C` |
| V8 | Shortcut with a Latin-1 character | German Ctrl+ö; UK Super+Shift+3 | `ö`; `£` |
| V9 | Shortcut on a non-Latin layout | Russian Ctrl+С | `c`, as before |
| V10 | Keypad, Num Lock off | Keypad 4, 7, 5, 0, decimal | KP_Left, KP_Home, KP_Begin, KP_Insert, KP_Delete (0xff95-0xff9f) |
| V11 | Keypad decimal giving a comma | German keypad `,` | KP_Separator (0xffac) |
| V12 | Plain typing | UK Shift+2, Shift+3, letters, Caps Lock on without a shortcut | As 195ca69 |

</frozen-after-approval>

## Code Map

- `windowing/src/window.rs` around `:4218` — builds the character from `event.logical_key`; `event.text` holds the composed text for Space.
- `windowing/src/input_sink.rs:52` — `key_down_with_text`. `windowing/src/vnc_sink.rs:172`. `windowing/src/vnc_keysym.rs` — `keysym_for_press`; its notes on dead keys and AltGraph are wrong and need correcting.
- `vnc_client/src/driver.rs` — `alt_to_option` (`:1263`) runs before a key is recorded as held; the `apple` flag.
- winit: a dead key is `Key::Dead(_)`; AltGr is `Key::Named(NamedKey::AltGraph)` with `KeyCode::AltRight`; Space is `Key::Named(Space)` even after a dead key.

## Tasks & Acceptance

- [x] 1. `KeyText { Char(char), Dead, NoCharacter, AltGraph, Named(NamedKey) }` and a pure `key_text(&Key, Option<&str>, KeyCode) -> KeyText` in `input_sink.rs`; the window uses it. `key_down` without text keeps the US table. V1-V3 with tests built from winit `Key` values.
- [x] 2a. `keysym_for_press` takes `Option<KeyText>`; V4, V6-V9, V12. Two files, about 150 lines.
- [x] 2b. Keypad: V10, V11. Correct the module notes. One file, about 100 lines.
- [x] 3. Driver: with an `apple` login, 0xfe03 is dropped before it is recorded as held, press and release. V5, plus a fake-server test of the `apple` wiring: Alt_L goes out and comes up as Meta_L.

**Acceptance:** all tests pass, in `vnc_client` and `windowing`.

## Change Log
