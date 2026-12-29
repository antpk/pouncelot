---
title: 'T10 task A3: wire sound into the SPICE session'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: '8928574e1954b392d4099b9775ac25697f101ed2'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - '_bmad-output/plan-t10-spice-sound.md'
  - 'AGENTS.md'
warnings: []
deferred: []
---

<intent-contract>

## Intent

Task A3 of T10 (SPICE sound): wire the already-built `PlaybackSound` and `connect_playback` into the session lifecycle. The session takes an optional `SoundSink`; when present, `enable-audio` is on, the playback channel is kept and connected, and its events drive the sound. When absent, everything stays as before. A sound fault never ends the session — the picture goes on without sound.

**Problem:** `PlaybackSound` (task A1) and `connect_playback` (task A2) are built but not wired into the session. Sound does not reach the player.

**Approach:** Add `sound: Option<SoundSink>` to `open`/`start_session`/`Inner`. In `new_channel`, keep playback channel 0 when sound is present, call `connect_playback` before the library's own connect, then turn `enable-audio` off. In `channel_event`, handle playback channel errors without ending the session. In `mark_closed`, close the sound. When the display opens and no playback channel arrived, turn audio off via an idle. Tests S1-S6 verify each row.

</intent-contract>

## Tasks & Acceptance

**Execution:**
- [x] `crates/spice_client/src/session.rs` -- add `sound` field to `Inner`, wire into `open`/`start_session`/`new_channel`/`channel_event`/`mark_closed`, add tests S1-S6 -- the session lifecycle must manage the sound
- [x] `crates/spice_client/src/provider.rs` -- add `connect_with_sound`, make `connect_with_input` call it with `None`, pass `sound` to `session::open` -- the provider must accept a sound sink
- [x] `crates/spice_client/src/playback_sound.rs` -- remove `#[allow(dead_code)]` -- the code is now used
- [x] `crates/spice_client/src/playback_signals.rs` -- remove `#[allow(dead_code)]` -- the code is now used

**Acceptance Criteria:**
- S1: WHEN a sink is present and a PlaybackChannel arrives, the channel is kept, `connect_playback` runs before the library connect, and `enable-audio` is false afterwards
- S2: WHEN no sink is present and a PlaybackChannel arrives, the channel is not kept
- S3: WHEN the display channel opens and a sink is present but no playback channel arrived, `enable-audio` is false after one main loop turn
- S4: A RecordChannel is never kept, with or without a sink
- S5: WHEN the playback channel reports ErrorIo or Closed, the sink gets exactly one Stop, one warn line is logged, and the session is not ended
- S6: WHEN the session is closed (mark_closed), the sink gets Stop
- All existing tests still pass (129 before)
- `cargo clippy -p spice_client --all-targets` has no new warnings

## Implementation Notes

The order in `new_channel` matters: spice-gtk's own audio only skips a channel that is already connecting, and with the flag off no record channel is made. So: `connect_playback` first, then `ChannelExt::connect`, then `set_enable_audio(false)`.

The display-opened idle covers a server that has no playback channel: by the time the display opens, all channels of the list exist. The idle turns audio off so spice-gtk does not create a record channel.

Always use `try_borrow_mut()` for the sound, never `borrow_mut()`.

### Run notes (task A3)

Files touched: `crates/spice_client/src/session.rs` (the `sound` wiring and tests S1-S6), `crates/spice_client/src/provider.rs` (`connect_with_sound`), `crates/spice_client/src/playback_sound.rs` and `crates/spice_client/src/playback_signals.rs` (removed the now-unneeded `#[allow(dead_code)]`; refreshed the module doc that referenced it).

Decisions:
- The sound is built on the GLib thread inside `start_session` (`Rc<RefCell<PlaybackSound>>`) and `enable-audio` is set from `sound.is_some()`; `connect_with_input` delegates to the new `connect_with_sound` with `None`, so the view-only path is unchanged.
- `open` grew an eighth argument (`sound`), which trips `clippy::too_many_arguments`; it now carries `#[allow(clippy::too_many_arguments)]`, matching the sibling `start_session`.

Surprises / test-environment fix:
- A test session that is never connected cannot survive a channel handed to `new_channel`: `ChannelExt::connect` starts spice-glib's connect coroutine, which tears down against a session with no host and crashes the test process (SIGSEGV in the channel reset on the GLib thread). The sound test sessions therefore set `client-sockets` true, so `connect` takes the open-fd path and schedules no coroutine and the test objects free cleanly. Production keeps `client-sockets` false; this is test-only.
- S1/S5 end by dropping the channel and calling `session.disconnect()` so the library teardown runs before the test objects drop.

## Verification

**Commands:**
- `cargo test --locked -p spice_client --lib -- --test-threads=1` -- expected: all tests pass (129 + 6 new)
- `cargo clippy --locked -p spice_client --all-targets` -- expected: no new warnings

**Results (run in the build image):**
- `cargo test --locked -p spice_client --lib -- --test-threads=1` -- 135 passed; 0 failed (129 before + S1-S6). No crash.
- `cargo clippy --locked -p spice_client --all-targets` -- exit 0; no warning points at `session.rs`, `provider.rs`, `playback_sound.rs` or `playback_signals.rs` (the remaining `spice_client` warnings are the pre-existing backlog in other files).

## Auto Run Result

Status: built

Summary: wired the already-built `PlaybackSound`/`connect_playback` into the SPICE session lifecycle. The session takes an optional `SoundSink`; with one, `enable-audio` is on, playback channel 0 is kept and connected (signals before the library connect, then `enable-audio` off), playback channel errors close the sound without ending the session, a display open with no playback channel turns audio off via an idle, and `mark_closed` closes the sound. Without one, everything is as before and no playback channel is kept.

Files changed:
- `crates/spice_client/src/session.rs` -- `sound: Option<SoundSink>` through `open`/`start_session`/`Inner`; keep+connect playback channel 0; playback `channel_event` branch; display-opened idle; `mark_closed` closes the sound; tests S1-S6.
- `crates/spice_client/src/provider.rs` -- added `connect_with_sound`; `connect_with_input` calls it with `None`; passes `sound` to `session::open`.
- `crates/spice_client/src/playback_sound.rs` -- removed `#[allow(dead_code)]`; refreshed the module doc.
- `crates/spice_client/src/playback_signals.rs` -- removed `#[allow(dead_code)]`.

Review: none, no lenses launched.

Verification performed: `cargo test --locked -p spice_client --lib -- --test-threads=1` in the build image -- 135 passed, 0 failed. `cargo clippy --locked -p spice_client --all-targets` in the build image -- exit 0, no new warnings in the changed files.

Residual risks: none known. The sound sink is not yet supplied by any caller (`connect_with_sound` is the entry point a later task will use); until then the session runs silent, as before.
