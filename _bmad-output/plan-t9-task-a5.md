---
title: "T9 task A5: the start search never opens the default input"
type: task-plan
plan: _bmad-output/plan-t9-sound-player.md
task: A5
created: 2026-12-28
status: built
baseline_revision: a24e49c9056b5a8e1819e8cfb00bb143e8421089
route: oneshot
review: none
---

# Task A5 — the start search never opens the default input (matrix row N3)

## Scope

Files (the only ones this task may touch):

- `crates/core_pipeline/src/audio.rs` — the `alsa_device_matches` fix (commit 1)
  and the start search rework (commit 2).
- `crates/cli_interface/src/startup/audio_start.rs` — the USB sound card
  fallback of the detection and the blank-name rule (commit 2).
- `crates/cli_interface/src/feeds/capture_loop.rs` — the warning sentence of
  the last failed try uses the shared function (commit 2).

Not touched: windowing (the thread's agent does the "Input device" hint),
the playback (output) device search, documentation outside the code.

## Commit 1 — `fix(core_pipeline): ...`

`alsa_device_matches` treats the numbered and the named form of a card as the
same device. Newer ALSA lists a USB card only as `plughw:CARD=0,DEV=0` (cpal
adds that form itself), while the search asks for `plughw:CARD=HID,DEV=0`, so
the exact search never finds the card and a card that comes back stays silent.

- `alsa_card_text(device_id) -> Option<&str>`: the text after `CARD=` up to
  `,` or the end (`sysdefault:CARD=HID` has no comma), else the number right
  after `:` (`hw:3,0`); no card (`default`, `pulse`): None.
- `alsa_ids_same_card(a, b, card_name_for_index) -> bool`: same card when the
  card texts are equal, or when they are equal after a number has been turned
  into the card's id with `card_name_for_index`.
- `alsa_device_matches`: exact id equality as today; else, when both are ALSA
  names with a card: same prefix before `:`, same DEV number (missing means
  0) and same card. An unknown card number matches nothing unless the ids are
  equal. A name that is not an ALSA name: the description rule as today.

Tests first, on plain data (no device): named wanted against a numbered id and
the other way round; other card, other DEV, other prefix (hw against plughw)
do not match; card number unknown; card id that looks like a number; the
existing test cases stay as they are.

## Commit 2 — `feat: ...`

1. The start search becomes a plain function on data (`find_start_device`) so
   it can be tested without a device: from a list of
   `(id, description().to_string(), description name)` for all input devices,
   the wanted name, whether it was set by hand and `card_name_for_index`, it
   gives the index to open or None.
   a. the looser search exactly as `find_device_by_name` does it today (both
      passes, same order), but for a DETECTED name (not set by hand) only
      devices of the same card count (commit 1's helper); a name set by hand
      keeps today's search unchanged;
   b. else the exact search (`alsa_device_matches`);
   c. else None.
   An empty or blank wanted name finds nothing. A device whose description
   cannot be read is skipped in (a) and can still match by id in (b).
   `find_device_by_name` becomes the thin part that reads the device list once
   and calls it; the capture knows from `by_hand_name` whether the name was
   set by hand.
2. `select_input_device`: never `default_input_device()`. No name, or not
   found: `AudioError::NoCaptureDevice`. After this the text
   `default_input_device` must not exist anywhere in crates/.
3. One warning per card at start, in the `start_captures` closure of
   `AudioPipeline::start`: for `NoCaptureDevice` a plain sentence that names
   the card, says it stays silent and that its name can be set by hand
   (`audio_input_device`, or "Input device" in the settings of the source).
   Other errors keep today's line. The warning in `select_input_device` goes
   to debug. The sentence lives in one small public function
   (`card_sound_not_found_warning`) that takes the card's name and the error;
   capture_loop.rs uses it for the one warning after the last retry too.
4. audio_start.rs: for a card that is there and has no name set by hand, the
   detection is `auto_detect_alsa_device(path)`, and when that finds nothing,
   the sound card on the same USB device:
   `core_pipeline::sound_lookup::usb_sound_card(Path::new("/sys/class"),
   Path::new(path))` when it answers `Name`. The detection stays a closure so
   tests inject it (both steps become closures of one function). A blank
   `audio_input_device` now counts as not set everywhere (also for the
   per_device config), so such a card is detected like one without a name;
   the one A3 test that says otherwise is adjusted.
5. Update every doc comment that still speaks of the default input as a
   fallback for a card (grep for "default input" and "fall").

Tests first, on plain lists: a detected name finds its own card by the looser
search; a detected name whose id text also occurs in ANOTHER card's
description (id `Device`, a microphone called "USB PnP Sound Device") does not
take the microphone; the detected card whose id is not in its description is
found by the exact search; a name set by hand that only the looser search
finds is found; a name set by hand may name a microphone; a hand-set name
that is nowhere gives None; blank gives None; `select_input_device` without a
name gives an error (this may call `cpal::default_host()`, never enumerate);
the sentence names the card and the setting; in audio_start: the USB lookup
is used only when the detection found nothing.

## Verification

- The container helper (see the task rules) runs the filtered and the full
  test groups; every group passes before each commit.
- `cargo clippy --locked -p core_pipeline --all-targets --all-features` and
  the same for `cli_interface`: no error, no new warning in the changed lines.
- `cargo check --locked -p cli_interface --no-default-features` passes.

## Implementation Notes

- Commit 1 (4e98361): `alsa_card_text`, `number_to_card_id`,
  `alsa_ids_same_card` and `alsa_dev_number` helpers; `alsa_device_matches`
  extended (same prefix, same DEV, same card in numbered or named form);
  4 new tests, all existing cases kept.
- Commit 2: `find_start_device(devices, wanted, by_hand, card_name_for_index)`
  runs the start search on plain data (`StartDeviceInfo` list): the looser
  search as before, but a detected name only matches devices of the same
  card; the exact search (`alsa_device_matches`) follows; blank wanted finds
  nothing; an unreadable description is skipped by the looser search and can
  still match by id. `find_device_by_name` is the thin cpal part. 
  `select_input_device` never opens the default input: no name or not found
  is `AudioError::NoCaptureDevice`, its miss goes to debug. 
  `card_sound_not_found_warning` is the one shared sentence (names the card,
  says it stays silent, names `audio_input_device` and "Input device"), used
  by the `start` closure and the capture loop's last retry. In audio_start,
  the detection is `detect_card_sound(auto_detect_alsa_device, usb_sound_name,
  path)` — the USB lookup runs only when the detection found nothing — and a
  blank `audio_input_device` counts as not set (the one A3 test adjusted).
  10 new tests in audio.rs, 1 new in audio_start.rs.
- Verified with the container helper: the full test groups pass (core 146,
  cards 15+24, loop 28, rest 124, integ 2+3); `cargo clippy --locked -p
  core_pipeline --all-targets --all-features` and the same for cli_interface:
  no error, no warning in the changed lines (the needless_borrows warnings at
  audio.rs 2690-2782 are pre-existing, in `alsa_device_matches_is_exact_only`,
  unchanged since before this task); `cargo check --locked -p cli_interface
  --no-default-features` passes. The text `default_input_device` no longer
  exists anywhere in crates/.
