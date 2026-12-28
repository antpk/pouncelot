---
title: 'T9 task A2: missing captures and the restart name order'
type: task-plan
plan: _bmad-output/plan-t9-sound-player.md
task: A2
created: '2026-12-28'
status: built
baseline_revision: 'a15f2f8'
route: oneshot
review: none
---

# Task A2 — audio.rs: missing captures, the restart name order (rows N1, N4, N5, N12 first half, N13)

## Scope

`crates/core_pipeline/src/audio.rs` plus the one call in `switch_audio`
(`crates/cli_interface/src/feeds/capture_loop.rs`). Task A1
(`sound_lookup.rs`) is done and is used as it is.

## Steps

1. Tests first (next to the existing restart tests at the end of audio.rs,
   reusing `pipeline_with_fake_capture`; a recording search added beside
   `counting_failing_search`):
   - `start` opens nothing for a missing capture — tested through the small
     function the loop in `start` uses, which takes the "start one capture"
     action as a closure (so no real playback device is opened).
   - the name order of row N4, one test per step: by-hand wins and the
     lookups are not called; by-hand not found asks for no other name; USB
     name wins over the stored name; stored name used for NoSoundCardYet and
     for NotOnUsb; old detection only for NotOnUsb without a stored name;
     NoSoundCardYet without a stored name never calls the old detection and
     never searches; a late name is not stored (a second restart looks it up
     again); a missing capture is served by restart_capture.
   - `alsa_card_is_listed` with a multi-card text: number, id, id that is a
     prefix of another id, card number 1 against card 10, non-ALSA name,
     empty text.
2. Code:
   - `AudioCaptureStream` gets `by_hand_name: Option<String>`;
     `input_device_name` stays as it is today.
   - `add_capture`'s second parameter becomes the by-hand name; the shared
     construction (enabled gate, sample rate, channels, latency) lives in one
     helper used by both add functions.
   - `add_missing_capture(name, by_hand)`: same gate and settings, starts
     with `stopped_pending_restart = true`, no stream.
   - `start` skips every capture with the flag set (debug line only), through
     a `start_captures` helper that takes the start action as a closure.
   - `restart_input_name(by_hand, stored, usb, detect)`: first match wins;
     closures run only when needed; names from the USB lookup or the old
     detection are not stored.
   - `restart_capture(name, video_path)` passes the USB lookup
     (`usb_sound_card`), the old detection (`auto_detect_alsa_device`) and
     the search to `restart_capture_inner`, all injectable; no path means
     "NoSoundCardYet" and no detection. Restart conditions, the flag-stays-set
     rule and closing the old stream first are unchanged.
   - The production search checks an ALSA-form name against
     `/proc/asound/cards` (`alsa_card_is_listed`) before the slow device
     list; not listed means "not found" without reading the list. The check
     is in the production search only, so the tests' injected search is not
     affected.
   - Doc comments updated; `switch_audio` passes `card_path(device)`.
3. Verify with the container helper: filtered audio test run while iterating,
   the full five-group run before committing, clippy on both crates,
   `cargo check -p cli_interface --no-default-features`.
4. Commit by file name; set this file's status to `built`.

## Implementation Notes

- `AudioCaptureStream` gained `by_hand_name: Option<String>` (set in
  `new` to `None`, filled by the pipeline). `input_device_name` is
  unchanged: the by-hand name, else the name detected at start-up.
- The capture construction shared by both add functions lives in one
  private helper, `AudioPipeline::build_capture(device_name, by_hand)`
  (enabled gate, sample rate, channels, latency). `add_capture` and
  `add_missing_capture` both call it; the missing one sets
  `stopped_pending_restart = true` afterwards. `add_capture`'s second
  parameter is renamed to `by_hand` and remembered; it is still used
  before the `per_device` name.
- `start` now runs its capture loop through `start_captures(closure)`,
  which skips every capture with the flag set (debug line only) and hands
  the rest to the closure. The tests drive `start_captures` directly, so
  no real playback device is opened.
- `restart_input_name(by_hand, stored, usb, detect)` is a plain function;
  the USB lookup and the old detection are closures that run only when
  reached. Order: by-hand → `UsbSound::Name` → stored → old detection only
  for `NotOnUsb`. A name from the USB lookup or the detection is returned
  but not written back to the capture.
- `restart_capture(name, video_path)` builds the USB lookup
  (`usb_sound_card`) and the old detection (`auto_detect_alsa_device`) from
  `video_path` (no path → `NoSoundCardYet`, no detection) and passes both,
  plus the production search `find_strict_input_device_checked`, to
  `restart_capture_inner`. The restart conditions, the flag-stays-set rule
  and closing the old stream first are unchanged.
- `find_strict_input_device_checked` is the production search: for an
  ALSA-form name it reads `/proc/asound/cards` and, when
  `alsa_card_is_listed` says the card is not there, fails "not found"
  without reading the (slow) device list. An unreadable file or a
  non-ALSA name falls through to `find_strict_input_device`. The tests
  inject their own search, so this check is not exercised by them.
- `switch_audio` passes `card_path(device)` to `restart_capture`.
- Two tests needed a capture with a *stored* name and no by-hand name;
  `pipeline_with_fake_capture` sets the by-hand name, so a small helper
  `pipeline_with_stored_capture` was added beside it.

## Auto Run Result

Built autonomously (route oneshot, review none). Tests were written first
and confirmed failing for the right reason (missing `UsbSound`,
`restart_input_name`, `alsa_card_is_listed`, `add_missing_capture`,
`start_captures`, `by_hand_name`, and the `restart_capture_inner`
arity), then the production code was added.

Matrix audit — every row of this task is covered by a test that ran:

- **N1** (missing at start-up): `add_missing_capture` registers a capture
  with the flag set and no stream; `start` skips it. Covered by
  `start_skips_a_missing_capture_and_opens_nothing`,
  `start_still_starts_a_capture_that_is_not_missing`,
  `restart_serves_a_missing_capture`.
- **N4** (name order): one test per step —
  `restart_name_by_hand_wins_and_the_lookups_do_not_run`,
  `restart_name_usb_sound_wins_over_the_stored_name`,
  `restart_name_stored_name_is_used_for_no_sound_card_yet_and_not_on_usb`,
  `restart_name_old_detection_only_for_not_on_usb_without_a_stored_name`,
  `restart_name_no_sound_card_yet_without_a_stored_name_finds_nothing`,
  `restart_uses_the_usb_sound_card_name_before_the_stored_name`,
  `restart_uses_the_stored_name_when_the_usb_lookup_finds_nothing_usable`,
  `restart_without_a_name_neither_detects_nor_searches`. The "late name is
  not stored" half is
  `a_name_from_the_usb_lookup_is_not_stored_and_is_looked_up_again`.
- **N5** (by-hand gone is not replaced): the strict search fails on the
  by-hand name and asks for no other —
  `restart_with_a_by_hand_name_that_is_gone_searches_only_that_name`.
- **N12 first half** (cheap try while the card is away):
  `alsa_card_is_listed_checks_number_and_id_exactly` tests the pure
  function over the cards-file text (number, id, prefix id, card 1 vs 10,
  non-ALSA name, empty text). Its wiring into the production search
  (`find_strict_input_device_checked`) is not unit-tested, by design: the
  tests inject their own search (task item 7).
- **N13** (by-hand remembered, used first): the by-hand name is stored in
  `by_hand_name` and searched first — asserted in
  `restart_with_a_by_hand_name_that_is_gone_searches_only_that_name` and
  covered by the N4 by-hand tests.

Verification (container helper):

- `cargo test --locked -p core_pipeline --lib audio` — 39 passed, 0 failed.
- Full suite (build + all groups): core 132, cards1 15, cards2 17, loop 28,
  rest 109, integ 5 — all passed, 0 failed.
- `cargo clippy --locked -p core_pipeline --all-targets --all-features` —
  exit 0, no errors; the warnings are the known backlog and none point at
  the new code.
- `cargo clippy --locked -p cli_interface --all-targets --all-features` —
  exit 0, no errors; no warning in the `switch_audio` edit region.
- `cargo check --locked -p cli_interface --no-default-features` — passes.

Surprises: two of the new tests first failed because the shared helper
`pipeline_with_fake_capture` sets the *by-hand* name, which wins over the
USB name; they were switched to a new `pipeline_with_stored_capture`
helper so they exercise the stored-name path. One struct edit dropped a
trailing comma, caught by the first compile.

No real sound device is touched: every restart test injects the search,
the USB lookup and the old detection; `cpal::default_host()` is called but
never enumerated or opened.