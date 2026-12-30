---
title: 'Link and Emma in the app'
type: feature
ticket: ''
created: '2026-12-30'
status: in-review
baseline_revision: '727f2a4a96fc216948ad72e4cfede78009de656b'
route: full
route_source: auto
risk: low
review: thorough
review_source: pinned
lenses_ran: [blind-hunter, edge-case-hunter, verification-gap, intent-alignment]
review_loop_iteration: 0
context: ['AGENTS.md', '_bmad-output/plan-t12e-memory-session-disconnect.md']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** Only Woodsy is in the app; the README says Link and Emma are waiting for their turn.

**Approach:** A small still picture inside a message's own box: Link while Pouncelot waits or connects, Emma when something went wrong. Success: the owner sees the pictures and likes them; pages without a cat are unchanged.

## Boundaries & Constraints

**Always:** A cat stays inside the message's box and never covers picture area outside it. No cat on a page with a live picture. Left out when there is no room. Still pictures, no extra redraws. A picture that cannot be read leaves the message without a cat and writes one log line. Textures survive a new egui context. Pictures are built into the program. UI scale 1 to 2. No he or she for the cats. The owner sees pictures before a merge.

**Owner's change of 2026-12-30, after the first pictures:** while there is no picture to watch, "Connecting…" and connection errors are a box in the middle with a bigger cat. While the last picture is still shown, the message stays small in the corner. Only one of the two shows at a time, without jumping on retry or on the first picture. The box blocks no click, bar, menu or panel. The spinner stays with "Connecting…". Small windows lose the cat first, never the text.

**Never:** Animation, a new heavy package, a cat on a state that asks the user for something, a change to the welcome page's look, a change to CH9329 code.

## I/O & Edge-Case Matrix

| Scenario | State | Expected |
|---|---|---|
| Waiting | Connecting, Reconnecting, VmStopped, VmPaused, ConsoleInUse, NoPicture, Message Waiting, ErrorState::Reconnecting | Link |
| Failed | HostUnreachable, StreamFailed, ScreenBusy, ConsoleKeepsClosing, VmNotFound, IncusRefused, Message Failed, ErrorState::Disconnected, capture problem | Emma |
| Asks the user | NotPaired, PasswordNeeded, LoginRefused, PasswordLoginUnavailable, CertificateNotTrusted, EncryptionRequired, Message NeedsUser, no sources | no cat |
| Old source still plays | capture problem with a live picture | no cat |
| No picture yet, or gone | a status with a cat | box in the middle, cat 96 × UI scale |
| A picture is shown | a status with a cat | corner pill with its small cat |
| Settings or welcome open | a status with a cat | corner pill |
| Something else in the middle | countdown, notice, capture problem, error panel, no sources | corner pill |
| Picture behind a middle panel | lost card | cat 48 × UI scale |
| Narrow window | pill with cat wider than the window | no cat, pill as before |
| Short window | centred panel with cat higher than half the window | no cat, the text stays |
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
- [x] `src/menus/cats.rs` (declare in `lib.rs`), `src/window/welcome.rs` -- one shared helper: decode embedded PNG, texture made once per egui context (kept in the context's own data), failure logged once.
- [x] `src/menus/overlay.rs` -- Link/Emma in the network pill, left of spinner and text; pill height unchanged.
- [x] `src/menus/overlay.rs` -- cat above the text inside the error and capture-problem panels.
- [x] `tests/overlay_states_render.rs` -- pages with a cat, wide and narrow.
- [x] `src/menus/overlay.rs`, `src/window/window.rs` -- overlay learns whether a picture is shown; no cat on the capture-problem panel then.
- [x] `src/menus/overlay.rs` tests -- matrix rows; a page with a cat settles (no repaint asked, no texture sent again).
- [x] `src/menus/overlay.rs`, `src/window/window.rs` -- the box in the middle while there is no picture (owner's change).
- [x] `README.md` -- replace the "waiting for their turn" sentence.

**Acceptance Criteria:**
- WHEN a page with a static cat has been drawn twice, the system shall ask for no further repaint and send no new texture.
- WHEN pictures are compared with the baseline, pages without a cat shall be identical.

## Implementation Notes

- Task 1 (helper, pill, panels) by Qwen; the middle box and the review fixes by Sonnet (owner: Sonnet may build for a while).
- `picture_shown` replaces the planned `picture_live`: the window holds a frame, also a frozen or dimmed one.
- While the "Feed N" flash has the middle, neither box nor pill is drawn; the box follows.

## Plan Change Log

- 2026-12-30: the owner saw the first pictures and chose bigger cats: a box in the middle while there is no picture. Frozen block amended with their words. KEEP: the state-to-cat table, the one texture helper, the pill with its unchanged height.

## Review Triage Log

### Pass 1 (Helium: blind-hunter, edge-case-hunter, verification-gap, intent-alignment)

Verdicts: 0 high, 0 medium, low patched 13, rejected 12, deferred 0.

| Finding (lenses) | Verdict | Route | Evidence / action |
|---|---|---|---|
| Pill width check counts the left padding twice (BH, EC, VG, IA) | low | patch | Check now matches the drawn width. |
| Spinner does not fade in with box and pill (BH, EC, VG) | low | patch | Spinner takes the entrance alpha. |
| Box wrap width ignores the spinner, can go below 0 (BH, EC) | low | patch | Spinner room taken off; clamped to 0. |
| "Feed N" flash paints over the box (EC) | low | patch | Box and pill wait for the flash to end; test. |
| Error panel cats untested (BH, VG) | low | patch | Test for both states, big and small. |
| Other owners of the middle untested (VG) | low | patch | Table test. |
| `NeedsUser` without request untested (VG) | low | patch | Added to the asking list. |
| Keyboard pill gap and spinner place untested (VG) | low | patch | Test. |
| Empty source list reset untested (BH, VG) | low | patch | Window test extended. |
| Failure caching not asserted (BH, VG) | low | patch | Test reads the cached `None`. |
| Settle test warms up three draws, not two (VG, IA) | low | patch | Two draws. |
| UI scale 1 and 2 untested (BH, IA) | low | patch | Test at 1080 and 2160 high. |
| Missing newline, stale test comment (BH) | low | patch | Fixed. |
| Error panel draws a cat over a live picture (BH, IA) | false | reject | The panel shows only for a lost or recovering card, which sends no pictures; the cat is small and inside the box. |
| `picture_shown` stays true after a source is replaced or deleted (BH, EC) | false | reject | The old frame is still on screen, so the message belongs in the corner. |
| Capture-problem line has no cat after a source is replaced (EC) | low | reject | Old frame is visible; leaving the cat out is allowed. |
| Cat corners leave the rounded pill (EC) | false | reject | The picture has its own rounded corners and a 0.15 h inset; they stay inside the cap. |
| `decode_png` can panic on a wrong buffer size (BH, EC) | false | reject | An 8-bit RGBA frame has width x height x 4 bytes; the files are built in and decoded by a test. |
| Cache key is the name only (EC) | false | reject | Three constant, distinct names. |
| Cache read takes the write lock (BH) | false | reject | `get_temp` needs mutable access. |
| Texture loaded before the fit check (EC) | low | reject | One load of a built-in picture. |
| Error expiry read twice in one draw (EC) | low | reject | One draw at the 5 s edge; the fix adds state. |
| Error panel text does not wrap (BH) | low | reject | Two short fixed texts, as before this change. |
| Box width changes between two states (IA) | low | reject | The text changes, and the box stays centred. |
| Plan text of task 1 is stale (BH) | low | reject | Plan files are the record of their task. |

### Pass 2 (Qwen, on the fixed branch)

Verdicts: 0 high, 0 medium, 1 low.

| Finding | Verdict | Route | Evidence / action |
|---|---|---|---|
| A failed message that also asks for something has no cat, and no test says so | low | patch | It asks the user, so no cat; added to the test of asking pages. |


## Design Notes

A cat inside the message's own box never covers more than the message does. In the pill its side is 0.75 of the pill height, so nothing stacked above moves. In a middle panel it sits above the text, so line breaks stay as they are. "A picture is shown" means the window holds a frame: it stays through reconnects and failures, so the message does not jump between the two places.

The error panel, the capture-problem line and the status box share `paint_message_box`.

The corner pills "Disconnected" (the keyboard and mouse connection, not the picture's source) and the frame rate ("Show frame rate" on; 0 fps without pictures) are not the source's message. They stay as before and may show beside the box.

## Verification

**Commands:**
- the `ci-local`, `check-windows` and `check-macos` commands, `scripts/check-source-kinds.sh`, the build without `audio`, new tests 30 times -- expected: pass
- picture tests with `OVERLAY_SNAPSHOT_DIR` before and after -- expected: only cat pages differ
