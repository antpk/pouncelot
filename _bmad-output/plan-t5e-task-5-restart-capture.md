---
title: 'T5e task 5 (second half): a lost capture card's sound restarts from its own device only'
type: bugfix
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '3ded7d1'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/plan-t5e-lost-capture-card.md
  - _bmad-output/plan-t5e-task-5-stop-dead-stream.md
  - AGENTS.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** Task 5 row L of `_bmad-output/plan-t5e-lost-capture-card.md`, second half. When a capture card is lost, its sound stream is closed (`stop_capture` does not exist yet; the first half only made `AudioCaptureStream::stop()` close a dead stream). When the card is chosen again, nothing restarts its sound. A restart must open the card's OWN sound device and never the default input, because the default can be the user's microphone.

**Approach:** Add `AudioPipeline::stop_capture(name)` (closes the capture's stream, remembers it, clears `active_device` so a later `set_active_device(name)` really switches) and `AudioPipeline::restart_capture(name) -> Result<(), AudioError>` (only acts on a capture stopped this way or one whose stream died by an error; requires the capture's named input device; searches strictly — exact id match, or card number translated through `get_card_name_for_index`, or exact description-name match; never `find_device_by_name`, never `select_input_device`'s default fallback). Split `AudioCaptureStream::start()` so the post-device-selection part is a private `start_on_device(cpal::Device)`; the restart takes its device search as a parameter in a private inner function so tests inject a fake search and never touch a sound device.

</intent-contract>

## Implementation Notes

Oneshot: the orchestrator's invocation fully specified the change (file, two public functions, strict-search rules, split of `start()`, test list, limits) from task 5 and row L of `_bmad-output/plan-t5e-lost-capture-card.md`. No investigation gaps.

### Decisions

- `stop_capture` checks `stream.is_some()` BEFORE calling `stop()` and only then sets the private bool `stopped_pending_restart`, so "if there was a stream" is judged at call time.
- `restart_capture_inner` sets the bool BEFORE the first fallible step (close, name check, search, start), so every error path keeps it set — the next choice retries; it is cleared only after `start_on_device` succeeds.
- `restart_capture_inner` closes leftovers (`stop()`) before the device-name check, so no stream is left open on any exit path.
- Card-number translation in `alsa_device_matches` keeps the wanted name's own plugin prefix (`plughw:3,0` → `plughw:CARD=<name>,DEV=0`; `hw:3,0` → `hw:CARD=<name>,DEV=0`): "the same prefix with CARD=<name>,DEV=0" read as the wanted name's prefix. cpal's ALSA enumeration produces both `hw:` and `plughw:` ids (hint names plus `hw:CARD=<index>,DEV=<dev>` physical probes), so a fixed `plughw:` prefix would miss half the real devices.
- `plughw:CARD=3,DEV=0` (numeric card name from `parse_alsa_device_name` → `(-1, "3")`) is treated as a card-number form; a non-numeric card name (`plughw:CARD=UVC,DEV=0`) only matches by exact id.
- An unknown card number in the lookup matches nothing — a restart is not a discovery, and falling through could only reach the description rule, which requires a non-ALSA wanted name anyway.
- `find_strict_input_device` skips devices whose `id()`/`description()` cannot be read rather than guessing.
- The success path of `restart_capture` (real `cpal::Device`) is not unit-tested — a `cpal::Device` cannot be constructed without a host; the injected-search tests cover every path up to it, per the test list in the invocation.

### Files touched

- `core_pipeline/src/audio.rs` — private bool field on `AudioCaptureStream` + init; `start()` split into `start()` + private `start_on_device(cpal::Device)`; new `alsa_device_matches` (pure) and `find_strict_input_device`; new `AudioPipeline::stop_capture`, `AudioPipeline::restart_capture` (pub, doc-commented) and private `restart_capture_inner(name, find_device)`; 6 new tests + 2 helpers (`pipeline_with_fake_capture`, `counting_failing_search`) in the existing test module.
- `_bmad-output/plan-t5e-task-5-restart-capture.md` — this plan.

### Surprises

None. `find_device_by_name`, `select_input_device`, `AudioPlaybackStream` and `cli_interface` untouched.

## Verification

**Commands:**
- `CARGO_TARGET_DIR=target/host cargo test -p core_pipeline -- --test-threads=1` -- expected: all pass, including the new device-free tests.
- `make native-check` -- expected: clippy errors and build succeed.

## Auto Run Result

Status: built

**Summary of implemented change:** `AudioPipeline::stop_capture(name)` closes a lost card's capture stream, remembers it in a private `stopped_pending_restart` bool, and clears `active_device` when it was that capture, so a later `set_active_device` with the same name really switches. `AudioPipeline::restart_capture(name)` reopens a card's sound only when it was stopped this way or its stream died by an error, requiring the capture's own named input device and searching strictly (`alsa_device_matches` + `find_strict_input_device`: exact ALSA id, card number translated through `get_card_name_for_index`, or exact description-name match — never `find_device_by_name`, never the default input). `AudioCaptureStream::start()` was split so the post-device-selection part is a private `start_on_device(cpal::Device)`; the restart takes its device search as a parameter (`restart_capture_inner`) so tests inject a fake search. On any restart error the flag stays set (next choice retries) and no stream is left open.

**Files changed:**
- `core_pipeline/src/audio.rs` — private `stopped_pending_restart` field; `start()` split into `start()` + private `start_on_device()`; new pure `alsa_device_matches()` and `find_strict_input_device()`; new pub `stop_capture()` / `restart_capture()` + private `restart_capture_inner()`; 6 new tests and 2 test helpers (`pipeline_with_fake_capture`, `counting_failing_search`), all device-free.
- `_bmad-output/plan-t5e-task-5-restart-capture.md` — this plan.

**Review:** none, no lenses launched.

**Verification performed:**
- `CARGO_TARGET_DIR=target/host cargo test -p core_pipeline -- --test-threads=1` → `test result: ok. 107 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out` (was 101 passed before; all 6 new tests ran and passed; log `/tmp/t5e-restart-test.log`).
- `make native-check` → exit 0, `Finished dev profile [unoptimized + debuginfo] target(s)`, zero warnings on `audio.rs` (log `/tmp/t5e-restart-native-check.log`).
- Staged diff since baseline `3ded7d1` read in full and judged against the plan.

**Residual risks:**
- The successful restart path (real `cpal::Device` → `start_on_device`) is not unit-tested — a `cpal::Device` cannot be constructed without a host; the injected-search tests cover every path up to it. A real-card test belongs to the later task that wires `cli_interface`.
- `find_device_by_name` and `select_input_device` keep their loose matching and default-input fallback for the normal start, by design; a card whose id changes between boots still needs the config updated.
- `restart_capture`/`stop_capture` are not called from anywhere yet — the `cli_interface` wiring is a later task, so nothing user-visible changes in this commit.
