---
title: "T11 C1 — cli_interface: the RDP driver hands out its sound feed, and the shared sink moves to driver_feed"
type: feature
ticket: t11
created: 2026-12-29
status: built
baseline_revision: 9e0727bd5dba20233070442755d4944e91d01a24
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - "AGENTS.md"
  - "task C1 of _bmad-output/plan-t11-rdp-sound.md (rows C1-C5; that plan is context only)"
  - "crates/cli_interface/src/feeds/spice_feed.rs — the pattern to follow: the sound field, the open() gate, audio(), ended()/stop(), and the sound tests"
  - "build and test only in the container via podman pouncelot-build-t8"
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** Pouncelot connects over RDP and never hears anything: the
cli_interface RDP driver makes no sound feed, has no `audio()`, and the
sink factory `sound_sink` lives inside `spice_feed.rs` although the RDP
driver (B2 wired `RdpProvider::connect_with_sound`) needs the same one.

**Approach:** move `sound_sink` to `driver_feed.rs` as `pub(crate)`,
behind the `audio` feature, with one more parameter `kind: &'static str`
used in its log line in place of the fixed "SPICE" (callers pass
"SPICE" and "RDP"); SPICE behaviour unchanged. Give `RdpDriver` a
`sound: Option<(String, Arc<SoundFeed>)>` field (audio feature):
`open()` drops any old one first, makes a NEW `SoundFeed` only when
`ctx.config.audio_enabled_for(device)` says so, passes the sink to
`rdp_client::RdpProvider::connect_with_sound(target, sink)` (without the
audio feature: `None`), and keeps the feed under the source's name;
`audio()` returns `StreamAudio { name, sound: StreamSound::Ready(feed) }`;
`ended()` and `stop()` drop it. Tests first in `rdp_feed.rs`, each seen
failing before the code: C1 sound on gives a Ready feed under the source's
name; C2 off globally and off for the source gives none; C3 a second open
gives a different feed; C4 after `ended()` none. In tests use a source
with `certificate: None` (then no password and no keyring is touched) and
host 127.0.0.1 port 1; never the real keyring, never a sound device. C5
(the sink moves the feed, a refused format is silence) is already tested
for the shared sink in the spice_feed/incus tests; keep those passing.

</intent-contract>

## Implementation Notes

Oneshot route: the invocation fully specifies the work (task C1 of the
T11 RDP sound plan), so the plan records the invocation's boundaries and
the findings below; route and review are pinned by the invocation.

Investigation before writing (all confirmed against HEAD `9e0727b`):

- `crates/cli_interface/src/feeds/spice_feed.rs`: `sound_sink` at line 264
  (gated `audio`), called at line 144 in `open()`; the test module imports
  it at line 397 (`use crate::spice_feed::{sound_sink, SpiceDriver};`) and
  calls it at lines 526 and 535. The driver field is
  `sound: Option<(String, Arc<SoundFeed>)>` (line 59); `open()` resets it
  at the top, gates on `ctx.config.audio_enabled_for(device)` (line 141),
  stores `(device.name.clone(), feed)` after a successful start; `ended()`
  and `stop()` drop it; `audio()` returns
  `StreamAudio { name, sound: StreamSound::Ready(feed) }`.
- The invocation names "the test in incus_feed.rs" as a user of
  `sound_sink`, but `crates/cli_interface/src/feeds/incus_feed.rs` holds
  no sound/sink reference at all (grep over the whole repo: `sound_sink`
  appears only in `spice_feed.rs`). The Incus feed test
  (`an_incus_source_makes_its_feed_too`) lives inside `spice_feed.rs`'s
  test module. So the users to update are the ones in `spice_feed.rs`
  only; nothing in `incus_feed.rs` changes.
- `crates/cli_interface/src/feeds/rdp_feed.rs`: `RdpDriver` currently has
  only `error: Option<RdpErrorHandle>` and `password_saved: bool`;
  `open()` builds an `RdpTarget` and calls `RdpProvider::connect(...)`;
  there is no `stop()` or `audio()` override yet (the trait defaults
  apply). With `certificate: None` the driver takes the
  `_ if !trusted => Ok(Some(Password::new("")))` arm, so no keyring is
  touched and the session proceeds to connect (which fails fast against
  127.0.0.1:1 on its own thread — none of the tests' business).
- `rdp_client::RdpProvider::connect_with_sound(target, Option<SoundSink>)`
  exists (crates/rdp_client/src/lib.rs:125, task B2); `SoundEvent` and
  `SoundSink` are re-exported from `core_pipeline` there (lib.rs:35).
- `network_feed.rs`: `StreamAudio<'a> { name: &'a str, sound: StreamSound }`
  and `StreamSound::Ready(Arc<SoundFeed>)` exist behind `audio`.
- The trait `SourceDriver` (feeds/source_driver.rs) has `fn stop(&mut
  self) {}` default and `#[cfg(feature = "audio")] fn audio(&self) ->
  Option<StreamAudio<'_>> { None }` default; SPICE overrides both — RDP
  must too.
- `driver_feed.rs` has no `core_pipeline` or `log` imports yet; the moved
  function needs `SoundFormat`/`SampleKind`/`SoundFeed`/`SoundEvent`/
  `SoundSink`/`Arc`/`warn`, all gated behind `audio`.
- Config side: `AppConfig::audio_enabled_for` (pouncelot-config
  lib.rs:1675) is the same gate SPICE uses; `AudioConfig::enabled`
  defaults true; `DeviceAudioSettings { audio_enabled, audio_input_device,
  sample_rate }` for the per-source off case.
- cli_interface `Cargo.toml`: `default = ["audio", "benchmark"]`, so
  `--no-default-features` is the no-audio build to check.

Execution plan (tests first, each seen failing before the code):

1. `crates/cli_interface/src/feeds/rdp_feed.rs` — add the four sound
   tests (C1-C4) in a `#[cfg(feature = "audio")] mod sound` following the
   spice_feed.rs pattern; config built directly with
   `ConfigDevice::with_defaults` + `device.rdp = Some(RdpConfig { host:
   "127.0.0.1", port: 1, certificate: None, ..Default::default() })` and
   `AppConfig { devices: vec![device], ..Default::default() }` (the
   rdp_e2e_tests.rs pattern, no YAML needed). Run in the container, see
   each fail.
2. `crates/cli_interface/src/feeds/driver_feed.rs` — move `sound_sink`
   here as `pub(crate)`, gated `audio`, extra `kind: &'static str`
   parameter in the log line; `spice_feed.rs` — delete the old function,
   import from `driver_feed`, pass "SPICE"; update the spice test import
   and calls. SPICE behaviour unchanged: its tests must keep passing.
3. `crates/cli_interface/src/feeds/rdp_feed.rs` — the `sound` field, the
   `open()` gate and `connect_with_sound`, `audio()`, `ended()`/`stop()`
   drops; `#[cfg(not(feature = "audio"))]` sink is `None`. See the four
   tests pass.
4. Verify: container `cargo test -p cli_interface -- --test-threads=1`,
   `cargo check --all`, `cargo check -p cli_interface --no-default-features`;
   one local commit (plan file included, as B2/B3 did); never push.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**

- container `cargo test -p cli_interface -- --test-threads=1` (podman `pouncelot-build-t8`, repo mounted at `/app`) -- expected: exit 0; the four new RDP sound tests pass; the SPICE sound tests (including `the_sink_moves_a_real_feed` and `an_incus_source_makes_its_feed_too`) still pass; totals grow by exactly the new tests
- same container, `cargo check --all` -- expected: exit 0, no errors
- same container, `cargo check -p cli_interface --no-default-features` -- expected: exit 0 (the build without audio)

If podman fails with "newuidmap", stop and report. Long output to a file; read the end.

**Result (auto run, 2026-12-29):** all three commands pass in `pouncelot-build-t8`. Red phase first: the three behaviour tests (sound on, second open, ended) failed before the production code; `sound_off_gives_no_feed` passes by design in both phases (it asserts absence). Green: 211 lib + 2 benchmark_start + 3 carry_over tests pass, 0 failed; the four new `rdp_feed::tests::sound` tests pass; the six `spice_feed::tests::sound` tests (including `the_sink_moves_a_real_feed` and `an_incus_source_makes_its_feed_too`) still pass. `cargo check --all` and `cargo check -p cli_interface --no-default-features` finish clean. Two pre-existing `unused_mut` warnings remain (core_pipeline audio.rs and the old `let mut open` closure in rdp_feed.rs); both were there before this task.