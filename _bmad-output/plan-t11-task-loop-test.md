---
title: 'T11 task: tests that run Session::stream and Session::reactivate'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: '0d996c2'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - '_bmad-output/plan-t11-rdp-sound.md'
  - 'AGENTS.md'
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** The T11 sound tests in `crates/rdp_client/src/driver.rs` call `process_server_pdu` and `reactivation_step_read` directly. Nothing runs `Session::stream` or `Session::reactivate`, so replacing the calls there with the old `self.stage.process` / `single_sequence_step_read`, or losing the `sound_channel` lookup in `Session::new`, would keep every test green while sound PDUs end the session again.

**Approach:** Two tests that build a real `Session` with `Session::new` over a TLS pair on 127.0.0.1 (rcgen certificate, `ConnectionResult` built by hand, `StaticChannelSet` holding `SoundChannel` at id 1004) and drive `stream` / `reactivate` against a fake server, ordered by reads, never by sleeps. Each test must fail when the production routing it guards is reverted.

</intent-contract>

## Implementation Notes

Oneshot run: the intent is a review gap on T11 (plan-t11-rdp-sound.md, findings 4 and 7), test code only.

Two tests live in a new file `crates/rdp_client/src/driver_sound_tests.rs`, wired into
`driver.rs` with `#[cfg(test)] #[path = "driver_sound_tests.rs"] mod driver_sound_tests;`. They
reuse the existing `sink` / `server_frame` / `chunk` / `format_message` helpers (made `pub(super)`).
Each test builds a real `Session` with `Session::new` over a TLS pair on 127.0.0.1: an rcgen
self-signed "localhost" certificate, a `TestVerifier` that lets it through (signatures are still
checked, only the trust anchor is skipped), a `ConnectionResult` built by hand, and a
`StaticChannelSet` holding `SoundChannel` at id 1004. A 60 s outer timeout only catches a hang;
everything is ordered by reading bytes, never by sleeps.

- **Test A** (`stream_answers_sound_and_ends_on_the_closed_connection`): the fake server writes a
  broken sound chunk (a last fragment with no first) and then a good format message, reads until the
  client's reply lands on the sound channel, then closes. Asserts the reply arrived and that
  `Session::stream` ended with `ConnectionLost` — not a `Protocol` error from the broken chunk.
- **Test B** (`reactivate_answers_sound_and_ends_on_the_closed_connection`): the server sends a good
  format message; `Session::reactivate` must answer it while the activation is still waiting, then
  end with a connection error when the server closes — not a decode error.

One wire detail decided the shape of the fake server: the client's sound reply is an MCS
`SendDataRequest` (the client-to-server direction), **not** the `SendDataIndication` the server
sends. A server that only decodes indications never sees the reply and waits forever. The helper
`sound_reply_channel` therefore decodes `X224<McsMessage>` generically and matches the channel id on
either direction.

## Verification

**Commands:**
- `podman run --rm -v pouncelot-cargo-registry:/usr/local/cargo/registry:Z -v pouncelot-cargo-git:/usr/local/cargo/git:Z -v "$PWD":/app:Z pouncelot-build-t8 cargo test -p rdp_client -- --test-threads=1` -- expected: all rdp_client tests pass, including the two new ones.
- Red phase, then restore: with the `Event::Server` arm of `Session::stream` calling `self.stage.process(...)` directly, test A fails; with `Session::reactivate` using `single_sequence_step_read`, test B fails. `git diff` after restoring must show only test code.

## Auto Run Result

Status: built

- Summary: two tests now run `Session::stream` and `Session::reactivate` over a real TLS pair on the
  loopback address, so rewiring the sound routing in `Session::new`, the stream loop, or
  `reactivate` back to `self.stage.process` / `single_sequence_step_read` fails them even though the
  per-PDU unit tests stay green. Test code only; no production line changed.
- Files changed:
  - `crates/rdp_client/src/driver_sound_tests.rs` (new) — the TLS harness (`TestVerifier`,
    `server_config`, `client_config`, `connection_result`, `sound_reply_channel`,
    `read_until_sound_reply`) and the two tests.
  - `crates/rdp_client/src/driver.rs` — the `#[cfg(test)] #[path = ...] mod driver_sound_tests;`
    declaration and the four shared helpers made `pub(super)`.
- Verification: `cargo test -p rdp_client -- --test-threads=1` in the build container — 29 lib tests
  pass (27 existing plus the 2 new), plus 7 certificate and 2 sound_announce integration tests.
- Red phase: with the `Event::Server` arm calling `self.stage.process(...)` directly, test A fails on
  "the server received the client's reply on the sound channel"; with `Session::reactivate` using
  `single_sequence_step_read`, test B fails on "the server received the sound reply while reactivate
  was waiting". Production restored from a pre-edit copy; `git diff` shows only the test wiring.