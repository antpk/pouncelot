---
title: 'GameStream sound switch, and one rule for the first source'
type: bugfix
ticket: ''
created: '2026-12-30'
status: built
baseline_revision: '784933c978dcdefd75d843fae74808f3bad9d00a'
route: full
route_source: pinned
risk: medium
review: thorough
review_source: pinned
lenses_ran: [blind-hunter, edge-case-hunter, verification-gap, intent-alignment, qwen-review]
review_loop_iteration: 0
context: ['{project-root}/AGENTS.md']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** A GameStream source ignores its sound switch (`devices[].audio_enabled`, `audio.per_device`). Brightness, contrast and the triple Right Ctrl time were also reported to come from a switched-off first source.

**Approach:** The GameStream driver asks `audio_enabled_for`, like SPICE and RDP, and the session takes no sound when the answer is no. The settings page gets the same switch as the capture card. The "first source that is switched on" rule gets one shared function. Success: a failing test on the GameStream driver passes, the others stay green.

## Boundaries & Constraints

**Always:** The picture, keyboard and mouse, other sources and the computer's own sound output are unchanged. A changed sound switch needs a restart, as for every other source.

**Never:** No change to CH9329 configuration code, to `moonlight-common-c`, or to what the host is asked to do (`localAudioPlayMode`). Keep edits in `live_apply.rs` minimal (another thread works there). No `cargo fmt` over whole files.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| R1 | Sound off for the source | `audio_enabled: false`, or `per_device` off, or `audio.enabled: false` | Driver gives no sound; session wires no audio callbacks | No packets queued, so no "channel full" warnings |
| R2 | Sound on | defaults | As before | No error expected |
| R3 | Switch away and back, reconnect | stop/ended, then open again | Same answer as R1/R2 | No error expected |
| R4 | Build without `audio` | any | Session wires no audio callbacks | No error expected |
| R5 | First source switched off | disabled source first in the file | Values of the first switched-on source | All off or none: defaults |

</frozen-after-approval>

## Code Map

- `crates/cli_interface/src/feeds/gamestream_feed.rs` -- `GameStreamDriver` (`open`, `start`, `audio`); does not ask `audio_enabled_for`. See `spice_feed.rs` `open` for the pattern.
- `crates/cli_interface/src/feeds/network_feed.rs` -- `NetworkFeed::start`, `session_config`; `sync_network_audio` registers whatever the driver hands out (no change needed).
- `crates/gamestream_client/src/session.rs` -- `SessionConfig`; audio callbacks are wired before `LiStartConnection`. A null callbacks pointer makes moonlight use no-op ones (`FakeCallbacks.c` `fixupMissingCallbacks`). Unread packets today would log "audio channel full" for each one.
- `crates/gamestream_client/src/test_support.rs` -- fake GameStream host on loopback, private to that crate; expose behind a `test-support` feature.
- `crates/windowing/src/settings/remote_editor.rs` -- GameStream settings page; no sound switch. Capture editor's is in `source_editor.rs` (`audio_enabled_from_checked`).
- `crates/cli_interface/src/startup/config_start.rs:264` -- `config.devices.retain(|d| d.enabled)` before anything reads the list, so bug 2 does not happen.
- `crates/cli_interface/src/startup/window_start.rs` -- three `devices.first()` (colour range, brightness/contrast, toggle window).
- `crates/windowing/src/settings/live_apply.rs` -- `first_running` and `toggle_window_secs` pick the first switched-on source.
- `crates/pouncelot-config/src/lib.rs` -- `impl AppConfig`; home for the shared function.

## Tasks & Acceptance

**Execution:**
- [x] `gamestream_client` (`Cargo.toml`, `lib.rs`), `cli_interface/Cargo.toml` -- expose `test_support` to tests only
- [x] `gamestream_feed.rs` -- failing driver test first (fake host)
- [x] `session.rs`, `network_feed.rs`, `gamestream_feed.rs` -- pass the answer of `audio_enabled_for` into the session; no sound from the driver when off
- [x] `remote_editor.rs` -- "Enable audio" checkbox, with a test
- [x] `pouncelot-config/src/lib.rs`, `window_start.rs`, `live_apply.rs` -- `AppConfig::first_enabled_device`, with tests
- [x] `docs/configuration.md`, `_bmad-output/deferred-work.md` -- correct the text, close both entries

**Acceptance Criteria:**
- WHEN the sound switch of a GameStream source is off, the system shall play nothing from it and still show its picture.
- WHEN the first source in the file is switched off, the system shall take brightness, contrast and the triple Right Ctrl time from the first switched-on source.

## Implementation Notes

- The job message says to drive the build and report after review, so checkpoint 1 was not asked separately.
- Checked on the final code: source-kinds script, clippy and all tests (2403 passed, 59 ignored), build without `audio`, the new tests 30 times, `check-windows`, `check-macos`. Not tried then: a real Sunshine host, and whether anything is heard. Tried later by the owner with a real Sunshine host: switched off it is silent after a restart, switched on the sound is back.

## Plan Change Log

## Review Triage Log

### Pass 1: Gemini Helium (four BMad lenses)

Verdicts: high 0, medium 0, low 15, false 5, maybe-false 0.

| # | Lens | Finding | Verdict | Route | Evidence |
|---|---|---|---|---|---|
| 1 | blind, gaps | Both test sources have the same colour range | low | patch | Now `Full` on the switched-off one |
| 2 | blind, gaps | `SessionConfig::audio` never asserted | low | patch | Asserted for true and false |
| 3 | blind, gaps | Tests read `NetworkFeed::sound`, which was stored apart from the session config | low | patch | Now taken from the config given to `Session::start` |
| 4 | gaps | No test that `Session::start` passes the null pointer | low | reject | Needs a new seam or a real stream; the line is one `map_or` |
| 5 | blind | No check for `None` between stop and reopen | low | reject | `stop` and `ended` take the feed, so `audio()` cannot give any |
| 6 | blind | Test writes its config into the identity folder, uses port 1 | false | reject | Temporary folder and a refused loopback port; no bad outcome |
| 7 | blind | No log line when sound is off | low | reject | SPICE and RDP log none either |
| 8 | blind | Audio channel still made, stereo still asked for | false | reject | The plan keeps the request as it was; an unused channel costs nothing |
| 9 | blind, edge | Checkbox shows on while `audio.per_device` or `audio.enabled` mutes | low | reject | Same as the capture card's box; hand-edited files or the global switch |
| 10 | blind | No restart or host speaker hint beside the box | low | reject | The settings page already lists what needs a restart |
| 11 | blind | Doc comment of `render_stream_settings` | low | patch | Updated |
| 12 | blind | Checkbox test covers one path | low | reject | Both directions are clicked; more cases add little |
| 13 | blind | `yuv_color_range` row lacks "switched on" | false | reject | Each source has its own range (`set_device_ranges`); it is not read from the first only |
| 14 | blind | `audio_enabled` row does not repeat the override and rename rules | low | reject | The `audio` section states the override; the rename case is in deferred work |
| 15 | blind | `rcgen` and `tempfile` listed twice | false | reject | The crate's own tests need them without the feature |
| 16 | blind | `test_support` comment says unit tests only | low | patch | Updated |
| 17 | edge | Sound tests would clash when run in parallel | low | reject | The project runs tests single-threaded |
| 18 | intent | No test of a settings save with a muted GameStream source | low | reject | A save keeps the running sound value for every source kind; `audio_edits_restart` covers it |
| 19 | intent | Tests do not watch picture or host | false | reject | Neither path is changed; a real host is out of reach here |
| 20 | intent | `first_source` also takes the colour range | false | reject | It was read from the same first source before |

### Pass 2: Qwen, on the patched branch

No real bug. Verdicts: low 3.

| # | Finding | Verdict | Route | Evidence |
|---|---|---|---|---|
| 21 | Sound tests are safe only single-threaded | low | patch | A comment says so |
| 22 | Callback test checks two of five | low | patch | All five asserted |
| 23 | Docs say Pouncelot drops the sound, moonlight's no-op callbacks do | low | reject | True enough for a reader: it happens inside Pouncelot |

## Design Notes

The host still sends the sound: GameStream has no "video only" request, and moonlight-common-c always runs the audio stream. Its no-op callbacks throw the packets away, which is the smallest change and cannot affect the picture. `localAudioPlayMode=0` stays, so the host's own speakers behave as before.

Bug 2 is not real (see Code Map); the shared function only makes the rule explicit for callers that may one day get the full list.

## Verification

**Commands:**
- The `make -n ci-local`, `check-windows`, `check-macos` commands with image `pouncelot-build-t8` -- expected: pass
- `scripts/check-source-kinds.sh`, a build without `audio`, new tests 30 times -- expected: pass
