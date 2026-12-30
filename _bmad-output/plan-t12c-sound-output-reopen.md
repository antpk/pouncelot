---
title: 'T12c: the sound comes back when the sound output was gone'
type: bugfix
ticket: ''
created: '2026-12-29'
status: done
baseline_revision: '9264ed514ed2a86606a61fdf3d8d384184e10968'
route: full
route_source: auto
risk: medium
review: thorough
review_source: pinned
lenses_ran: [adversarial, edge-case-hunter, verification-gap]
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
- [x] A. `crates/core_pipeline/src/output_watch.rs` (new, `#[cfg(feature = "audio")]`, private) with tests -- two small things without cpal:
  - `RetryPause`: plain values and `Instant`s passed in; answers how long to wait and whether this loss is to be logged (P1, P7, P8).
  - `OutputWatch`: runs a `FnMut() -> Duration` on a named thread, waits that long between calls, ends at once when stopped or dropped, and waits 1 s at most for the thread (P9, P10).
- [x] B. `crates/core_pipeline/src/audio.rs` with tests -- `AudioPlaybackStream` keeps `stream`, `active` and the ring in shared state, opens through one function that tests can replace, and uses A. `AudioPipeline::start` goes on without an output (P1 to P11).
- [x] C. `docs/configuration.md`, the initiative file (row T12c, item 5.13, owner check).

**Acceptance Criteria:**
- WHEN the output is lost and one is there again, the player shall play the current source without a restart.
- WHILE there is no output, the picture, the input and a change of source shall not wait for the tries.
- WHEN the program closes during a try, it shall not wait more than a second for it.

## Implementation Notes

- 2026-12-29: the planning thread approved the fix and its points for the owner; this plan is that list. "Changing the source ends the tries" was one of the points. The player is shared by all sources, so a change of source must not end them: the new source needs the output as well. Only the ring is swapped (P5).
- 2026-12-30, the owner's test in a Windows 11 VM: with Pouncelot running, the sound came back by itself in both directions between the VM's own console and RDP. From the log: RDP to console, "The requested audio device is not available", back after 9 s; console to RDP, "Failed to get current padding" (OS error -2004287484, the device was invalidated), back after 1 s.
- **Not explained:** on the first start of the new build that morning there was no sound on the console, and none after connecting over RDP. After a restart it worked, and a repeat of the same steps worked. The restart replaced that run's log. Shortly before, an older copy had overloaded the VM (T12e); whether that was the cause is not known. Watched for in 1.6 and 1.7 of the initiative.
- There is no volume or mute in the player, and switching sound off needs a restart, so neither needs a rule here.

- 2026-12-30: built by Qwen (low thinking) in five tasks, one behaviour each: A1, A2, B1, B2, B3 (`plan-t12c-task-*.md`). Task B was split in three.
- A changed default output, a headset pulled or a Remote Desktop connection all reach the player as a stream error on the three systems; only the RDP case was seen on a real computer.

## Plan Change Log

## Review Triage Log

Lenses: adversarial (`bmad-review/references/lens-adversarial.md`, Gemini Helium, high), edge-case-hunter (`bmad-build/review-prompts/edge-case-hunter.md`, Gemini Helium, high), verification-gap (`bmad-build/review-prompts/verification-gap.md`, Qwen, medium, after the fixes of the first two, so it read them too). Gemini Helium (medium) read the last one-line fix.

Patched in `fe81ccb` and `b6949ae`; `556cfdb` only clears clippy warnings in the new code.

Adversarial (A) and edge-case (E) findings:

| # | Finding | Verdict | Route and evidence |
|---|---|---|---|
| A1, E9 | A named output device is looked for on a thread where COM was not set up (Windows) | medium | Patched: cpal's `Devices::new` does not set COM up, `default_output_device` does, so it is asked first. |
| A2 | cpal can panic on Windows while a device disappears, and more calls now run | low | Rejected: the default output, the usual case, takes no property read; the calls are cpal's, the same as at program start. |
| A3, E4 | The ring can be read between `play` and the emptying after it | low | Patched: emptied right before `play` as well. |
| A4, E1, E2 | A try that outlives `stop` can write `active` of a later `start` | low | Rejected: no caller starts a stopped player again (`AudioPipeline::start` makes a new one). |
| A5 | The same for the dead stream it takes out | low | Rejected: same reason. |
| E3 | A stop just before the opener still opens a device | low | Rejected: the stream is dropped unused; nothing else happens. |
| A6, E6 | "The sound output is back" even if the stream died while opening | low | Rejected: errors come from the stream's own thread after `play`, so the check would rarely see them; not counting the open would stop the pauses from growing. |
| A7, E7 | The 10 s count from before a slow open | low | Patched for "worked 10 s" (`opened` gets the time after the open). The quiet window of the handler still starts before the open: at most one extra error line. |
| A8, E8 | No stream and no watch thread if the thread cannot be started | low | Rejected: not met in practice, and a warning says so. |
| A9 | The "back" line does not name the device | low | Rejected: the device and format are logged at `debug`. |
| A10 | "Restart now" while a detached thread holds the device | false | Restart replaces the program; the system closes its devices. |
| A11, E5 | The dead and the late stream are not paused before the drop, unlike `stop` | low | Patched, with two assertions that failed first. |
| A12 | The late-stream test does not check that nothing was installed | low | Patched: assertion added. |
| E10 | cpal's device enumerator is shared across threads in single-threaded COM apartments | maybe-false | Settled 2026-12-30: the owner's test in a Windows 11 VM shows the output opened again from the new thread. |
| E11 | No time limit on Windows' device activation, so a try could wait for ever | maybe-false | Deferred: Windows always calls the completion handler; passing a limit would also change ALSA's behaviour. `stop` waits 1 s at most either way. |

Verification-gap (V) findings:

| # | Finding | Verdict | Route and evidence |
|---|---|---|---|
| V1 | No test drops a started player without `stop` | low | Patched: test added. Its demonstration was not right: `OutputWatch`'s own `Drop` ends the thread too. |
| V2 | The first open still counts the 10 s from before the open | low | Patched in `start`. |
| V3 | The handler's quiet window starts before the open | low | Rejected: a reopen takes milliseconds; at most one extra error line. |
| V4 | `is_active` is true while a slow open runs | low | Rejected: no production code asks during a try; the capture side does the same. |
| V5 | No test sends `RealtimeDenied` | false | The news rule is older than this change and has its own test. |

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
