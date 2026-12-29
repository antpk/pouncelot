---
title: 'T12c: the sound comes back when the sound output was gone'
type: bugfix
ticket: ''
created: '2026-12-29'
status: ready-for-dev
baseline_revision: '9264ed514ed2a86606a61fdf3d8d384184e10968'
route: full
route_source: auto
risk: medium
review: thorough
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** The sound output is opened once, at program start. When the system takes it away, all sound stays off until Pouncelot is restarted. Seen by the owner on 2026-12-29: after connecting to a Windows computer over RDP again, the log says `[audio-playback] stream error: The requested audio device is not available` and nothing opens the output again.

**Approach:** The player watches its own output on a thread of its own and opens it again, with a pause between tries, for as long as the player runs.

**Works when:** Pouncelot runs on a Windows computer, the owner connects over RDP, and the sound comes by itself within a few seconds.

## Boundaries & Constraints

**Always:**
- Opening again never runs on the window's event loop, on the capture thread, or inside cpal's error callback. No lock is held while a stream is dropped: dropping joins cpal's thread, which may be waiting for `active`.
- At most one log line when the output is lost and one when it is back; the tries between are `debug`.
- After `stop()` or drop, no stream is open and none is opened, even if a try was under way.
- The new output's own rate, channels and sample type are used, chosen by the same code as at the start.

**Never:**
- Touch the capture (input) side: `AudioCaptureStream`, `open_stream_and_activate`, the input search. The default input is never opened for a capture card.
- Change `capture_loop.rs` or anything in `windowing`.
- Switch back to a named `output_device` that returns while the default plays; follow a changed default when the system reports no error.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| P1 | Output lost, none there | `DeviceNotAvailable` | Dead stream closed, tried again after 0.5 s, 1 s, 2 s, then every 4 s, without end | One error line |
| P2 | Default changed | `StreamInvalidated` | Same path; back on the first try | One error line |
| P3 | Output is back | A try succeeds | Plays the current source's ring; one info line | - |
| P4 | Old sound | The ring filled up while there was no output | It is emptied before and after the open: no burst, no added delay | - |
| P5 | Source changed while there is no output | `set_ring_buffer` during the tries | The new output plays the new source | - |
| P6 | No output at program start | First open fails | `AudioPipeline::start` still succeeds, captures start, tries go on | One warning |
| P7 | Output fails again at once | Error within 10 s of an open | The pause goes on growing, nothing more is logged above `debug` | - |
| P8 | Output worked for 10 s, then lost | - | Counts as new: 0.5 s pause, logged again | One error line |
| P9 | Stopped or dropped during the pause | - | The thread ends at once | - |
| P10 | Stopped while a try is opening | - | `stop` waits 1 s at most; a stream that opens later is dropped, not installed | - |
| P11 | News (`Xrun`, `DeviceChanged`, `RealtimeDenied`) | - | Nothing is opened again | `debug`, as today |

</frozen-after-approval>

## Code Map

- `crates/core_pipeline/src/audio.rs`
  - `AudioPlaybackStream` (`new`, `set_ring_buffer`, `start`, `stop`, `is_active`, `select_output_device`), `build_playback_stream`, `silence_ring` -- change here.
  - `StreamErrorHandler`, `error_kind_is_news`, `close_stream_and_deactivate`, `RunningStream` -- reuse. The handler is shared with the capture: its behaviour there stays the same.
  - `AudioPipeline::start` -- today `playback.start()?` ends it early, so without an output the captures do not start either and `playback` stays `None`.
  - Tests: `FakeStream`, `playback_with_fake_stream` -- reuse; they set `playback.stream` and `playback.active` directly.
- `crates/cli_interface/src/startup/shutdown.rs` -- drops the pipeline before "Restart now" replaces the program: the output must be closed by then. No change.
- cpal 0.18.2: on Windows a changed default ends the stream with `StreamInvalidated`, no default left with `DeviceNotAvailable`; the stream never comes back by itself. On macOS the default output is followed by itself (`DeviceChanged`, news); with none left the stream is paused with `DeviceNotAvailable`. On Linux (ALSA) a card that is gone gives `DeviceNotAvailable`; a sound server usually moves the stream by itself. So all three systems use the same path.

## Tasks & Acceptance

**Execution:**
- [ ] A. `crates/core_pipeline/src/output_watch.rs` (new, `#[cfg(feature = "audio")]`, private) with tests -- two small things without cpal:
  - `RetryPause`: plain values and `Instant`s passed in; answers how long to wait and whether this loss is to be logged (P1, P7, P8).
  - `OutputWatch`: runs a `FnMut() -> Duration` on a named thread, waits that long between calls, ends at once when stopped or dropped, and waits 1 s at most for the thread (P9, P10).
- [ ] B. `crates/core_pipeline/src/audio.rs` with tests -- `AudioPlaybackStream` keeps `stream`, `active` and the ring in shared state, opens through one function that tests can replace, and uses A. `AudioPipeline::start` goes on without an output (P1 to P11).
- [ ] C. `docs/configuration.md`, the initiative file (row T12c, item 5.13, owner check).

**Acceptance Criteria:**
- WHEN the output is lost and one is there again, the player shall play the current source without a restart.
- WHILE there is no output, the picture, the input and a change of source shall not wait for the tries.
- WHEN the program closes during a try, it shall not wait more than a second for it.

## Implementation Notes

- 2026-12-29: the planning thread approved the fix and its points for the owner; this plan is that list. "Changing the source ends the tries" was one of the points. The player is shared by all sources, so a change of source must not end them: the new source needs the output as well. Only the ring is swapped (P5).
- There is no volume or mute in the player, and switching sound off needs a restart, so neither needs a rule here.

## Plan Change Log

## Review Triage Log

## Design Notes

- The thread looks every 0.5 s while all is well. That is one short lock, cheaper to get right than a signal from the error callback.
- A stop flag is set under the `stream` lock, and an open installs its stream under the same lock after looking at the flag. So a late stream is never installed (P10).
- Tests use fakes and pass times in; none may depend on lucky timing.

## Verification

**Commands:**
- `CARGO_TARGET_DIR=target/host cargo test --locked -p core_pipeline --features test-support -- --test-threads=1` -- expected: all pass
- `make check-windows`, `make check-macos`, `ci-local`, `scripts/check-source-kinds.sh`, build without `audio` -- expected: no errors
- The tests of `core_pipeline` in the Windows VM over SSH.

**Manual checks:**
- Owner: start Pouncelot in the Windows VM, connect over RDP; the sound comes by itself within a few seconds.
