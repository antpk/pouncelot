---
title: 'Link and Emma in the app'
type: feature
ticket: ''
created: '2026-12-30'
status: in-progress
baseline_revision: '727f2a4a96fc216948ad72e4cfede78009de656b'
route: full
route_source: auto
risk: low
review: thorough
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context: ['AGENTS.md', '_bmad-output/plan-t12e-memory-session-disconnect.md']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** Only Woodsy is in the app; the README says Link and Emma are waiting for their turn.

**Approach:** A small still picture inside a message's own box: Link while Pouncelot waits or connects, Emma when something went wrong. Success: the owner sees the pictures and likes them; pages without a cat are unchanged.

## Boundaries & Constraints

**Always:** A cat stays inside the message's box and never covers picture area outside it. No cat on a page with a live picture. Left out when there is no room. Still pictures, no extra redraws. A picture that cannot be read leaves the message without a cat and writes one log line. Textures survive a new egui context. Pictures are built into the program. UI scale 1 to 2. No he or she for the cats. The owner sees pictures before a merge.

**Never:** Animation, a new heavy package, a cat on a state that asks the user for something, a change to the welcome page's look, a change to CH9329 code.

## I/O & Edge-Case Matrix

| Scenario | State | Expected |
|---|---|---|
| Waiting | Connecting, Reconnecting, VmStopped, VmPaused, ConsoleInUse, NoPicture, Message Waiting, ErrorState::Reconnecting | Link |
| Failed | HostUnreachable, StreamFailed, ScreenBusy, ConsoleKeepsClosing, VmNotFound, IncusRefused, Message Failed, ErrorState::Disconnected, capture problem | Emma |
| Asks the user | NotPaired, PasswordNeeded, LoginRefused, PasswordLoginUnavailable, CertificateNotTrusted, EncryptionRequired, Message NeedsUser, no sources | no cat |
| Old source still plays | capture problem with a live picture | no cat |
| Narrow window | pill with cat wider than the window | no cat, pill as before |
| Short window | centred panel with cat higher than half the window | no cat, panel as before |
| Broken picture | PNG cannot be decoded | message without cat, one `warn!` |

</frozen-after-approval>

## Code Map

All paths are under `crates/windowing/`.

- `src/menus/overlay.rs` -- `network_status_color` (~l.273) sorts the states; `render_error_overlay`, `render_capture_problem`, `paint_network_pill` draw the message boxes; `set_picture_stopped` is the pattern for a new flag setter.
- `src/menus/network_status.rs` -- `NetworkFeedStatus`, `StatusTone`.
- `src/window/welcome.rs` -- `decode_icon`/`load_icon` (~l.86-127): the loading code to share. Its test at ~l.900 calls `decode_icon`.
- `src/window/window.rs` -- `picture_live` field: changes in `picture_stopped`, the config apply (~l.2637-2721) and the frame upload (~l.3183).
- `tests/overlay_states_render.rs`, `tests/support/draw.rs` -- picture tests.
- `assets/cat-link.svg`, `assets/cat-emma.svg` -- sources.

## Tasks & Acceptance

**Execution:**
- [x] `assets/cat-link.png`, `assets/cat-emma.png` -- 192 px, made once with `rsvg-convert`.
- [ ] `src/menus/cats.rs` (declare in `lib.rs`), `src/window/welcome.rs` -- one shared helper: decode embedded PNG, texture made once per egui context (kept in the context's own data), failure logged once.
- [ ] `src/menus/overlay.rs` -- Link/Emma in the network pill, left of spinner and text; pill height unchanged.
- [ ] `src/menus/overlay.rs` -- cat above the text inside the error and capture-problem panels.
- [ ] `tests/overlay_states_render.rs` -- pages with a cat, wide and narrow.
- [ ] `src/menus/overlay.rs`, `src/window/window.rs` -- overlay learns whether the picture is live; no cat on the capture-problem panel then.
- [ ] `src/menus/overlay.rs` tests -- matrix rows; a page with a cat settles (no repaint asked, no texture sent again).
- [x] `README.md` -- replace the "waiting for their turn" sentence.

**Acceptance Criteria:**
- WHEN a page with a static cat has been drawn twice, the system shall ask for no further repaint and send no new texture.
- WHEN pictures are compared with the baseline, pages without a cat shall be identical.

## Implementation Notes

## Plan Change Log

## Review Triage Log

## Design Notes

A cat inside the box meets "never outside the box" without knowing what is behind. In the pill its side is 0.75 of the pill height, so nothing stacked above moves. In a centred panel it sits above the text (side 96 × UI scale), so line breaks stay as they are.

## Verification

**Commands:**
- the `ci-local`, `check-windows` and `check-macos` commands, `scripts/check-source-kinds.sh`, the build without `audio`, new tests 30 times -- expected: pass
- picture tests with `OVERLAY_SNAPSHOT_DIR` before and after -- expected: only cat pages differ
