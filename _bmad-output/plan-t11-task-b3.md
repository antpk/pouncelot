---
title: "T11 B3 — a sound fault never ends the session: the driver swallows broken sound chunks"
type: plan
ticket: t11
created: 2026-12-29
status: built
baseline_revision: cb4bdc18e915713d03ea6c527f44179d14d16161
route: oneshot
route_source: pinned
risk: med
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - "task B3 of _bmad-output/plan-t11-rdp-sound.md (finding 4, rows M1, S1, S2)"
  - "the sound channel with its 128 KiB max_message_size exists on this branch (B1): crates/rdp_client/src/sound.rs"
  - "the driver is wired with the sound sink (B2): crates/rdp_client/src/driver.rs"
  - "build and test only in the container via podman pouncelot-build-t8"
warnings: []
deferred: []
---

<plan>

<intent-contract>

## Intent

**Problem:** `ActiveStage::process` returns `Err` for a broken or oversize
chunk on a static channel (the ironrdp-svc chunk layer refuses it before the
processor sees it), and `Session::stream` maps every `Err` to an ended
session. A sound fault must never end the session.

**Approach:** `Session::new` remembers the sound channel's id
(`static_channels.get_channel_id_by_type::<SoundChannel>()`, an `Option<u16>`,
`None` when sound is off) before the set is moved into the `ActiveStageBuilder`.
A small free function does what `stream()` does now with `stage.process(..)`:
if the call fails, the sound id is `Some`, the action is X224, and the frame
decodes (`ironrdp_pdu::mcs::decode_send_data_indication`) as a send data
indication for exactly that channel id, log one `warn!` once per session and
return `Ok` with no outputs; every other error is returned as today (same
`RdpError` mapping). `stream()` calls the function. Tests S1, M1, S2 feed a
real `ActiveStage` server bytes made with the library's own encoders; no
network, no timing.

</intent-contract>

## Implementation Notes

Route `oneshot`, pinned. One free function plus two `Session` fields; the
tests pin the contract with a real stage built from a `StaticChannelSet`
holding `SoundChannel::new(sink)` attached at channel id 1004 (plus a stub
channel at 1005 so S2 can break a chunk on a channel that is not the sound
one), fed server frames the library's own encoders make:
`X224(SendDataIndication)` whose user data is an
`ironrdp_pdu::rdp::vc::ChannelPduHeader` followed by a chunk of an RDPSND
PDU. Red phase: the tests plus a stub of the function that behaves as today
(S1 and M1 fail, S2 passes as the regression guard); M1 is additionally seen
failing with `max_message_size` removed from `SoundChannel`, then put back.
No other sections: this plan is a single small slice and the task row in
`plan-t11-rdp-sound.md` carries the boundaries.

- `crates/rdp_client/src/driver.rs`: `Session::new` remembers the sound
  channel id; `Session` holds it and a log-once flag; the free function
  `process_server_pdu` wraps `stage.process`; `stream()` calls it.
- Tests first, each seen failing before its code, in the test module of
  `driver.rs`.
- Never `.unwrap()` in production code, never `println!`, no `cargo fmt`
  over existing files. `reactivate()` is task B4: leave it.

What was done: the free function is `process_server_pdu(stage, image,
sound_channel, sound_fault, action, pdu, received_at)` in `driver.rs`; on
failure it decodes the frame with
`ironrdp_pdu::mcs::decode_send_data_indication` and, when it names the
sound channel, calls `SoundFault::warn_once` (one `warn!` per session)
and returns `Ok(Vec::new())`; every other error goes through
`from_session` as before. `Session::new` reads the id with
`get_channel_id_by_type::<SoundChannel>()` before the set moves; `Session`
holds `sound_channel: Option<u16>` and `sound_fault: SoundFault`;
`stream()` calls the function. Tests `s1_…`, `m1_…`, `s2_…` in the test
module of `driver.rs`, with helpers `server_frame`, `chunk`,
`format_message`, `sound_stage` and a stub `OtherChannel` at 1005.

Surprises:

- MCS encodes `initiator_id` relative to `BASE_CHANNEL_ID = 1001` (PER),
  so a test frame with `initiator_id: 0` fails to encode with
  `PerError::Underflow`; the helpers use 1003, the user channel id.
- `StaticChannelSet::attach_channel_id` returns the *previous* id (None on
  the first attach), not a success flag; the test asserts the attachment
  through `get_channel_id_by_type`, the lookup the session itself uses.
- Red phase: with the stub, S1 and M1 failed and S2 passed, as planned.
  M1 with `max_message_size` removed from `SoundChannel` also failed —
  the 1 GiB declaration was not refused, it opened a sequence and the
  fragment came back as an empty `ResponseFrame` — then the limit was put
  back and M1 passed. `sound.rs` is unchanged in the end.

Verification: container `cargo test -p rdp_client -- --test-threads=1` —
24 lib tests (S1, M1, S2, D2 among them), 7 and 2 integration tests, all
pass; `cargo check --all` exit 0 with only the pre-existing `dirs` warning.

## Plan Change Log

## Review Triage Log

## Verification

- `podman run --rm -v pouncelot-cargo-registry:/usr/local/cargo/registry:Z -v pouncelot-cargo-git:/usr/local/cargo/git:Z -v "$PWD":/app:Z pouncelot-build-t8 cargo test -p rdp_client -- --test-threads=1` -- expected: all tests pass, the new S1/M1/S2 tests among them
- same volume setup with `cargo check --all` -- expected: exit 0, only pre-existing warnings
- `git status` shows only `driver.rs` and this plan; the untracked `moonlight_sys/` is not touched; nothing is pushed.

</plan>