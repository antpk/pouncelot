---
title: "T11 B2 — sink through the RDP driver: connect_with_sound, spawn, connector set-up"
type: plan
ticket: t11
created: 2026-12-29
status: built
baseline_revision: 117f69ea26d39e392bdd91b988394e8c1fce9037
route: oneshot
route_source: pinned
risk: med
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - "task B2 of _bmad-output/plan-t11-rdp-sound.md (rows D1 and D2)"
  - "the sound sink and its handler exist on this branch (A1): crates/rdp_client/src/sound.rs"
  - "ironrdp-rdpsnd is pinned =0.12.0 and already a dependency"
  - "build and test only in the container via podman pouncelot-build-t8"
warnings: []
deferred: []
---

<plan>

<intent-contract>

## Intent

**Problem:** Pouncelot connects over RDP and never hears anything: the server-side RDP
sound device is never set up, so no audio ever reaches the machine. The sink and its
event handler already exist (`crates/rdp_client/src/sound.rs` from A1), and
`RdpProvider::connect` already spawns a driver thread — but nothing carries an
`Option<SoundSink>` into the connector set-up, and the `sound` module is marked
`#[allow(dead_code)]`.

**Approach:** give `RdpProvider::connect_with_sound(target, Option<SoundSink>)` a public
entry; `connect` delegates with `None`. Thread the sink through `spawn` → `run` →
`log_in` into one `add_sound(connector, sink)` helper: with a sink it sets
`audio_playback_mode = Some(Client)` and attaches `SoundChannel` as a static channel;
with `None` it changes nothing. No session work, no reactivate — those are C1/C2.

</intent-contract>

## Implementation Notes

Route `oneshot`, pinned. One small API plus a driver-thread parameter and one
connector set-up function; the tests pin the contract (a unit test for the
connector state, an end-to-end test against a fake TLS server that reads the
client's first MCS message). No other sections: this plan is a single small slice
and the task row in `plan-t11-rdp-sound.md` carries the boundaries.

- `crates/rdp_client/src/lib.rs`: `pub fn connect_with_sound(target: RdpTarget, sound: Option<SoundSink>) -> Self`; `connect` calls it with `None`; re-export `core_pipeline::{SoundEvent, SoundSink}`; remove the `#[allow(dead_code)]` on `mod sound`.
- `crates/rdp_client/src/driver.rs`: `spawn`/`run`/`log_in` take `Option<SoundSink>`; add `fn add_sound(connector: &mut ClientConnector, sink: Option<SoundSink>)` called in `log_in` after `secure()` and before `connect_finalize`. `anonymous_connector` unchanged; `enable_audio_capture` and `redirect_multiple_audio_devices` stay false.
- Tests first, each seen failing before its code: D2 (unit) and D1 (end-to-end against the `tests/certificate.rs` fake-server pattern, no real server, no timing dependence).
- Never `.unwrap()` in production code, never `println!`, no `cargo fmt` over existing files.

## Plan Change Log

- 2026-12-29 (built): implemented as planned. `connect_with_sound` and
  `add_sound` landed; the `sound` module's `#[allow(dead_code)]` is gone
  and `SoundEvent`/`SoundSink` are re-exported. D1 lives in
  `crates/rdp_client/tests/sound_announce.rs`, D2 in the test module at
  the end of `driver.rs`. One deviation worth recording: the fake server
  answers SSL (0x01), not HYBRID — the client offers TLS and CredSSP
  together, and an SSL answer skips NLA so the Connect Initial follows
  the handshake straight away; a HYBRID answer would send the client into
  the CredSSP exchange the fake server cannot finish.

## Review Triage Log

(none yet)

## Verification

- `podman run --rm -v pouncelot-cargo-registry:/usr/local/cargo/registry:Z -v pouncelot-cargo-git:/usr/local/cargo/git:Z -v "$PWD":/app:Z pouncelot-build-t8 cargo test -p rdp_client -- --test-threads=1`
- same volume setup with `cargo check --all`
- `git status` shows only `driver.rs`, `lib.rs`, the test file(s) and this plan; the untracked `moonlight_sys/` is not touched; nothing is pushed.

</plan>