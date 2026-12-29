---
title: 'T10 task A4: the SPICE and Incus drivers make and hand out the sound feed'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: '77f3b07dc0247b8cb56582c67ef817b192efe94d'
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

Task A4 of T10 (SPICE and Incus sound): make the SPICE driver — a direct source and an Incus VM — make a `SoundFeed` per session, hand the session a sink that writes into it, and hand the feed to the capture loop through `audio()`. `spice_client` already offers `SpiceProvider::connect_with_sound(target, input, sound: Option<SoundSink>)` and `SoundEvent::{Start { channels: u32, rate: u32 }, Data(&[u8]), Stop}` (task A3, commit 77f3b07); the player side (`core_pipeline::sound_feed::SoundFeed`, feature `audio`) is built (T9). What is missing is the driver: nothing makes a feed, nothing reaches the session, and `audio()` gives `None`, so SPICE and Incus sources run silent.

**Problem:** SPICE and Incus sources have no sound path to the player: no `SoundFeed` is made at `open()`, no sink reaches the session, `audio()` gives nothing, and the settings for sound are not respected.

**Approach:** `SpiceDriver` gains `sound: Option<(String, Arc<SoundFeed>)>` (the source's name and the feed). `open()` clears it first, makes a new feed only when `ctx.config.audio_enabled_for(&device)` is true — the same call capture cards use in `startup/audio_start.rs`, covering global `audio.enabled`, the source's `audio_enabled` and `audio.per_device` — passes `sound_sink(feed)` into `SpiceProvider::connect_with_sound` in `start_direct` and through `start_incus` (new last parameter `sound: Option<SoundSink>`) into the `start_screen` closure, and stores it only when a session is really started. `ended()` and `stop()` drop it. `audio()` (feature `audio`, model: `gamestream_feed.rs`) returns `StreamAudio { name, StreamSound::Ready(Arc::clone(feed)) }` while it is set. A small `sound_sink(feed: Arc<SoundFeed>) -> SoundSink` maps Start to `SoundFormat::new(SampleKind::I16, channels, rate)` plus `feed.start` — channels is `u16` there, so `u16::try_from`; a format the player refuses gets one `log::warn!` and `feed.stop()` — Data to `feed.write`, Stop to `feed.stop()`. All sound code sits behind `#[cfg(feature = "audio")]`; without the feature the sink is `None` and the crate still compiles.

**Verification rows (parent plan C1–C7, `_bmad-output/plan-t10-spice-sound.md`):** C1 sound on: after `open`, `audio()` is `Some` with the source's name. C2 sound off globally and off per source: `audio()` is `None` and `open` made no sink. C3 open again: a different `Arc`. C4 after `ended()` and after `stop()`: `None`. C5 the Incus path gives a feed from `open` the same way. C6 `sound_sink` moves a real `SoundFeed`: Start then Data fills its ring (`ring_buffer().available() > 0`), Stop empties it, a rate of 1 Hz leaves it silent. C7 the crate compiles without the `audio` feature.

</intent-contract>

## Tasks & Acceptance

**Execution:**
- [x] `crates/cli_interface/src/feeds/spice_feed.rs` -- add the `sound_sink` helper, the `sound` field on `SpiceDriver`, the `open`/`ended`/`stop`/`audio` wiring and the `start_incus` sound parameter, with tests C1–C6 -- the drivers make the feed and hand it out
- [x] `crates/cli_interface/src/feeds/incus_feed.rs` -- change only if its tests call `start_incus` -- confirmed: no test in `incus_feed.rs` calls `start_incus`; the only test call site is inside `spice_feed.rs`'s own test module (`an_incus_remote_that_is_not_listed_is_a_vm_not_found`), updated for the new parameter. No change to `incus_feed.rs`.

**Acceptance Criteria:**
- C1: WHEN sound is enabled for the source, after `open` the driver's `audio()` gives a `Ready` feed under the source's name
- C2: WHEN sound is off globally or off for the source, `open` makes no feed and `audio()` gives `None`
- C3: WHEN the source is opened again, `audio()` gives a different feed (a new `Arc`)
- C4: WHEN the session ends (`ended()`) or is stopped (`stop()`), `audio()` gives `None`
- C5: WHEN the source is an Incus VM, `open` makes the feed the same way (no server: the empty `with_incus_dir` folder)
- C6: the sink moves a real `SoundFeed`: Start then Data fill its ring, Stop empties it, and a rate the player refuses (1 Hz) leaves it silent with one log line
- C7: `cargo check --locked -p cli_interface --no-default-features` compiles; without the feature the sink is `None`
- All existing `cli_interface` tests still pass; `cargo clippy --locked -p cli_interface --all-targets` has no new warnings in the changed code

## Implementation Notes

Route is `oneshot` because the change is pinned by the orchestrator: one crate, essentially one file (`spice_feed.rs`), built on pieces that already exist (A3's `connect_with_sound`, T9's `SoundFeed`), with the design already fixed in the parent plan.

## Plan Change Log

## Review Triage Log

## Verification

Tests in `spice_feed.rs`, in the existing test style (YAML-parsed configs through the existing `spice_config` helper, no real server, no sound device). Run everything in the build image, long output to a file in /tmp, read only errors and result lines. The test command was run once before the change to record the passing count.

**Commands:**
- `xvfb-run -a cargo test --locked -p cli_interface -- --test-threads=1` -- expected: all tests pass, including the new C1–C6 (count recorded before the change)
- `cargo clippy --locked -p cli_interface --all-targets` -- expected: no new warnings in the changed code
- `cargo check --locked -p cli_interface --no-default-features` -- expected: compiles (row C7)

**Results (run in the build image):**
- Baseline before the change: 201 passed, 12 ignored, 0 failed.
- `xvfb-run -a cargo test --locked -p cli_interface -- --test-threads=1` -- 207 passed, 12 ignored, 0 failed (201 before + the six new C1–C6 tests, all passing).
- `cargo clippy --locked -p cli_interface --all-targets` -- exit 0; no warning points at `spice_feed.rs` (the remaining warnings are the pre-existing backlog in other files).
- `cargo check --locked -p cli_interface --no-default-features` -- exit 0 (row C7).

## Auto Run Result

Status: built

Summary: the SPICE driver — a direct source and an Incus VM — now makes a `SoundFeed` per session when the settings allow it (`ctx.config.audio_enabled_for`, the same question the capture cards ask), hands the session a sink that writes the session's sound into it (`sound_sink`: Start converts the format with `u16::try_from` for the channels, a refused format logs one line and stops the feed, Data writes, Stop stops), and hands the feed to the capture loop through `audio()` under the source's name. `ended()` and `stop()` drop the feed, so a re-open or an end goes silent at once. Without the `audio` feature the sink is `None` and the crate still compiles.

Files changed:
- `crates/cli_interface/src/feeds/spice_feed.rs` -- the `sound_sink` helper; the cfg-audio `sound` field on `SpiceDriver`; `open` clears it, makes a new feed only when audio is enabled for the source and stores it only once a session really started; `start_direct` passes the sink to `SpiceProvider::connect_with_sound`; `start_incus` gains the sound parameter and passes it through the `start_screen` closure; `ended` and a new `stop` override drop the feed; `audio` returns the ready feed; tests C1–C6 in a cfg-audio `sound` test module, and the existing `start_incus` test call updated for the new parameter.
- `crates/cli_interface/src/feeds/incus_feed.rs` -- unchanged (confirmed: no test there calls `start_incus`).

Review: none, no lenses launched.

Verification performed: `xvfb-run -a cargo test --locked -p cli_interface -- --test-threads=1` in the build image -- 207 passed, 0 failed (201 before + 6 new). `cargo clippy --locked -p cli_interface --all-targets` in the build image -- exit 0, no new warnings in the changed file. `cargo check --locked -p cli_interface --no-default-features` in the build image -- exit 0.

Residual risks: none known. The feed is silent until the session reports its format (`SoundFeed::start`); the consumer side is already generic — the capture loop feeds `driver.audio()` into `sync_network_audio`, which registers and unregisters the ready feed (T9).