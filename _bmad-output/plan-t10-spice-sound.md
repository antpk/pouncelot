---
title: 'T10: SPICE and Incus sound'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: '8928574e1954b392d4099b9775ac25697f101ed2'
route: full
route_source: pinned
risk: medium
review: thorough
review_source: pinned
lenses_ran: [blind-hunter, edge-case-hunter, verification-gap, intent-alignment]
review_loop_iteration: 0
context:
  - '_bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md'
  - 'AGENTS.md'
  - '_bmad-output/plan-t9-sound-player.md'
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

Items 5.6, 5.7 and the SPICE part of 5.10: a SPICE source and an Incus VM have sound through T9's player, on Linux, Windows and macOS builds. Sound starts when the VM starts playing, stops cleanly, starts again and may change format while running. Switching, a pause or a lost connection is silent at once, and coming back plays nothing old. The settings for sound are respected. A server without sound works as before: a sound fault never ends the session. No microphone: the SPICE record channel stays off. 5.10 stays open: only a test that shows the delay and the loss with a fast and a slow clock.

## Boundaries & Constraints

**Always:** no `.unwrap()` in production code; unsafe code in small files with the reasons written down; no panic may cross into C (release is `panic = "abort"`); tests first, no test depends on lucky timing; tests single-threaded, no real server, sound device or `/dev/video*`.

**Never:** microphones; RDP sound (T11); CH9329; changes to the spice-gtk library build; `spice_playback_channel_set_delay`; clock correction; a new crate or a new library for the user; `cargo fmt` over whole files.

## What the spice-gtk 0.43 source says (read, not run)

1. **spice-gtk can open the microphone by itself, already today** (found by reading, not reproduced). When the guest agent offers volume sync, `channel-main.c` (`agent_sync_audio_playback`/`_record`) calls `spice_audio_get` whatever `enable-audio` says. That builds its own GStreamer audio and, to read the system volume, starts a recording pipeline with `autoaudiosrc` (`spice-gstaudio.c`, record volume finish). Builds that use the system's GStreamer plugins are affected; the AppImage hides them, the Windows zip and Mac app carry none.
2. **No setting stops it.** `enable-audio` is not looked at on that path; neither the session nor the main channel has a property for volume sync; the capability checked is the guest agent's, not ours; only the playback pipeline has an environment override. So the two elements `autoaudiosrc` and `autoaudiosink` are removed from GStreamer's registry, in memory.
3. **It fails cleanly without them.** `gst_parse_launch` reports an error, the pipeline pointer is cleared, and every later use is guarded or is a GLib `g_return_if_fail` on NULL (a "critical" log line, no crash). The volume answer is empty and is not sent. It runs once per announcement of the agent's capabilities, not in a loop. The AppImage behaves like this today.
4. **The registry cache.** `gst_registry_remove_feature` changes memory only. The display channel already initialises GStreamer on every session (`channel-display-gst.c`, `gstvideo_has_codec`), so calling `gst_init_check` first adds no cache write that does not happen today.
5. **Its own audio never attaches to a channel we connected.** `spice_gstaudio` connects only channels in state UNCONNECTED, and `spice_channel_connect` sets CONNECTING at once. We connect the playback channel inside `channel-new`, before spice-gtk's later handler.
6. **The record channel.** Channels are created only while `enable-audio` is on. It is on only until the playback channel is connected, or until the display channel opens (all channels of the list exist by then) when the server has no playback channel. We never connect a record channel; with the flag off spice-gtk does not connect one either.
7. **Format.** `playback-start(format, channels, rate)`; `playback-data(pointer, length)` carries PCM, decoded by the library if the server sent Opus. Our Linux and Mac libraries have no Opus, so the client does not announce it and the server sends raw samples. A server that sends Opus anyway gets no decoder: no `playback-start`, so silence (the library logs its own warnings).
8. **Volume and mute matter.** QEMU does not scale the samples when its audio backend takes a volume: it sends the guest's volume and mute to the client. So we apply them, with spice-gtk's own curve: gain `(v / 65535)^3`.
9. **The delay report is not used.** `set_delay` moves the session's media clock, which video streams are timed with. The picture stays exactly as today. Effect to watch when listening: lip sync.

## Design

- `spice_client` knows nothing of the player. It takes an optional `SoundSink = Box<dyn FnMut(SoundEvent<'_>) + Send>` with `SoundEvent::{Start { channels, rate }, Data(&[u8]), Stop}`. No sink = no sound: `enable-audio` stays false and no playback channel exists. No new Cargo feature.
- `cli_interface` (feature `audio`) makes a new `SoundFeed` for every `open()`, gives the session a sink that writes into it, and returns it from `audio()`. The driver asks `Config::audio_enabled_for(device)` (global `audio.enabled`, the source's `audio_enabled`, `audio.per_device`), as capture cards do. GameStream does not look at the per-source switch (see deferred work). A change needs a restart, as for all sound settings.

## I/O & Edge-Case Matrix

| ID | Scenario | Expected | Test |
|----|----------|----------|------|
| G1 | GStreamer block runs | Named elements cannot be found or made afterwards; another element still can; a video decoder still can where one exists (else the test says why it skips) | `gst_block` tests; no element is ever started |
| G2 | GStreamer block runs twice, or GStreamer cannot start | No panic, one log line | `gst_block` tests |
| P1 | Start S16, data, stop | Sink gets Start, the bytes unchanged at full volume, Stop | `playback_sound` tests |
| P2 | Start with another format, 0 channels, rate 0 | One log line, Stop, later data ignored until a good Start | same |
| P3 | Format change while running | A second Start reaches the sink | same |
| P4 | Volume left/right, mute, mono, odd length, unknown volume | Cubic gain per channel; mute gives zeros of the same length; mono uses entry 0; a sample cut between two packets is scaled correctly; no volume yet = unchanged | same |
| P5 | Closed (session end or fault), then more events | One Stop; nothing more reaches the sink | same |
| F1 | `playback-data` with null pointer, size 0 or negative | Ignored, no crash | tests on a real `SpicePlaybackChannel` GObject without a server (as the cursor test in `session.rs`) |
| F2 | Emitted start, data, stop, `notify::volume`, `notify::mute` | Reach the sink | same |
| S1 | Session with a sink | `enable-audio` on; playback channel 0 kept and connected; then off | `session.rs` tests |
| S2 | Session without a sink | `enable-audio` off from the start; playback channel not kept | same |
| S3 | Server without sound | `enable-audio` off once the display opens; session as before | same |
| S4 | Record channel | Never kept, never connected | same |
| S5 | Playback channel error or close | Stop, one log line, session goes on | same |
| S6 | Session closed or ended | Stop; later events ignored | same |
| C1 | SPICE source, sound on | `audio()` gives a `Ready` feed under the source's name | `spice_feed` tests |
| C2 | Sound off (global or per source) | No feed, no sink | same |
| C3 | Open again | A new feed | same |
| C4 | `ended()` / `stop()` | `audio()` gives `None` | same |
| C5 | Incus VM | The same: feed made at `open()`, sink goes to the console's session | same / `incus_feed` tests |
| C6 | Sink into feed | Start/Data/Stop move the feed; a rate the player does not take = silence, one line | `spice_feed` tests |
| C7 | Build without `audio` | Compiles, no sink | `cargo check --no-default-features` |
| L1 | Source clock fast | Delay grows to 200 ms and stays; the excess is lost | `sound_feed.rs` tests, made-up time |
| L2 | Source clock slow | Delay stays near 0; short gaps of silence | same |

Switching away drops the driver's session and `sync_network_audio` (T9) stops and removes the old feed. A paused VM sends `playback-stop` or nothing: the ring holds at most 200 ms.

</frozen-after-approval>

## Code Map

- `crates/spice_client/src/glib_thread.rs` -- `thread_body`: runs once for the process, before any session (both callers wait for one handshake).
- `crates/spice_client/src/session.rs` -- `open`/`start_session` (`set_enable_audio(false)`), `new_channel`, `channel_event` (the cursor branch never ends the session), `mark_closed` (both `end` and `close`), display Opened branch, tests with `test_inner`.
- `crates/spice_client/src/provider.rs` -- `connect_with_input` calls `session::open`.
- `crates/cli_interface/src/feeds/spice_feed.rs` -- `start_direct`, `open`, `ended`, `start_incus`.
- `crates/cli_interface/src/feeds/gamestream_feed.rs` -- `audio()` as the model.

## Tasks

- [x] A0 (own first commit) `gst_block.rs` (new), `glib_thread.rs`, `lib.rs`: the GStreamer block. G1, G2.
- [x] A1 `playback_sound.rs` (new), `lib.rs`: `SoundEvent`, `SoundSink`, `PlaybackSound` (format, gain, closed). Plain code. P1-P5.
- [x] A2 `playback_signals.rs` (new), `lib.rs`: connect a playback channel's signals. Unsafe. F1, F2.
- [x] A3 `session.rs`, `provider.rs`: wire the session. S1-S6.
- [x] A4 `spice_feed.rs` (and the call in `incus_feed.rs` tests if needed): the drivers. C1-C7.
- [x] A5 `sound_feed.rs` tests: L1, L2.
- [x] A6 README, docs, initiative file (tick 5.6, 5.7; listening list in 1.6), deferred work.

## Verification

`ci-local` commands, `check-windows`, `check-macos`, `scripts/check-source-kinds.sh`, the new tests many times in a row. Manual (owner, later): initiative 1.6.

## Implementation Notes

- Built by Qwen (Pi, low thinking) with `bmad-build-auto`: A0 to A4. A5, A6 and the review fixes by the thread.
- A5 adds no new behaviour: it measures what T9's ring does, so there was no failing test first.
- Lenses: blind-hunter, edge-case-hunter and intent-alignment by Gemini Helium; verification-gap by Qwen (medium). Helium also read the fix commit.
- Checked natively (system GStreamer, plugins present): with the block taken out of the thread, `tests/gst_elements.rs` fails on `autoaudiosrc`. The build image has no audio or video plugins, so there the test says it proves nothing.

## Review Triage Log

| Finding | Verdict | Evidence | Route |
|---|---|---|---|
| The test for the microphone elements proves nothing (verification-gap: none in the image; found while fixing: another test removed them first, on every computer) | medium | A native run printed "not installed" for elements that are installed. | patch: moved to `tests/gst_elements.rs`, seen failing without the block |
| No test sees that the thread runs the block | medium | Removing the call broke no test. | patch: `tests/gst_thread.rs`, seen failing without the call |
| An absurd channel count makes the unfinished frame grow without end (blind, edge) | low | `start` only asked for `channels >= 1`; the fix is one condition. | patch: 1 to 64, test seen failing |
| Comment in `lib.rs` names two modules with unsafe code (edge) | low | There are three. | patch |
| A test helper leaks a factory reference and says it is borrowed (fix review) | low | `gst_element_factory_find` gives a reference. | patch |
| Build without `audio` is checked by no automatic gate (verification-gap) | low | No Makefile or workflow line uses `--no-default-features`; true before this change. Checked by hand here. | defer |
| `notify::volume` / `notify::mute` wiring has no test (verification-gap, intent, edge) | low | The library's property setters are empty, so no test can set a value without a server. | reject: in the listening list (1.6) |
| Volume pointer may be unaligned; property type may differ (blind) | false | The array is made with `g_new(guint16, n)`; the property is a pointer in the version we build. | reject |
| Null `user_data` or null registry (blind, edge) | false | `user_data` is the box we pass; `gst_registry_get` returns the process-wide registry after a good init. | reject |
| No `catch_unwind` in callbacks (blind) | false | Release aborts on panic anyway; the callbacks use no operation that panics. | reject |
| If GStreamer fails to start, the block is skipped while sound stays on (blind) | low | spice-gtk then makes no audio object either. A later successful start is not expected, and repeating the block adds a path nobody can test. | reject |
| `enable-audio` stays on for a short time, or turns off before the playback channel exists (blind, edge) | false | All channel creations of the list are queued before the display channel can open, and the switch-off is queued behind them. | reject |
| `ended()`/`stop()` drop the feed without stopping it (blind, edge) | false | The capture loop calls `sync_network_audio` every turn, which stops the old feed; the session's teardown sends Stop too. | reject |
| A bad format logs a line at every start; a failed borrow is silent; other channel events are ignored; a dead playback channel keeps its signals (blind, edge) | low | Needs a broken server or cannot happen on one thread; each fix adds state. | reject |
| A test removes `fakesink` for the rest of the process (blind) | low | No other test uses it. | reject |
| No test for a GStreamer that cannot start, or for log lines (edge, intent) | low | Would need a way to fake the failure. | reject |
