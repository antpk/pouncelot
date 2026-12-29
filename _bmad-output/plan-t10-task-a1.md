---
title: 'T10 task A1: playback_sound.rs — SPICE playback events for a sound sink'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: 'eaef0aa5b7b10711f7a16e728579664f2b39f65a'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/plan-t10-spice-sound.md
  - AGENTS.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** A SPICE session's playback channel reports format, PCM bytes,
volume and mute through GObject signals; nothing yet turns those into events
a sound sink can consume. Task A1 of
`_bmad-output/plan-t10-spice-sound.md` (rows P1–P5) is the plain-code core:
no GObject, no unsafe, no threads.

**Approach:** A new `crates/spice_client/src/playback_sound.rs` with a public
`SoundEvent<'a>` (`Start { channels, rate }` / `Data(&[u8])` / `Stop`), a
public `SoundSink = Box<dyn FnMut(SoundEvent<'_>) + Send>`, and a
`pub(crate) PlaybackSound` that translates channel state into sink events:
validates starts (S16 only, channels ≥ 1, rate ≥ 1), reassembles packets cut
anywhere into whole 16-bit frames, applies mute (zeros) or per-channel cubic
gain `(v / 65535)^3` clamped to i16, and goes silent once closed. Tests
first, P1–P5.

</intent-contract>

## Implementation Notes

Oneshot route: the invocation supplied the full spec, so this note explains
the plan's shape rather than adding design. The module is dead code until
A2/A3 wire it, so items that would warn carry `#[allow(dead_code)]`
individually — never on the crate.

Implementation detail: `PlaybackSound::data` keeps one reusable carry buffer.
Each packet is appended to it, whole frames are transformed in place, sent to
the sink, then drained from the front. That keeps packet reassembly free of
steady-state allocation and makes cuts inside a 16-bit sample safe.

## Plan Change Log

## Review Triage Log

## Verification

**Commands** (run in the build image through the scratchpad `in-image.sh`
helper, repo at `/app`):

- `cargo test --locked -p spice_client --lib -- --test-threads=1` -- expected: every test passes (120 passed before the change, plus the new P1–P5 tests); a red run first with `data` stubbed out.
- `cargo clippy --locked -p spice_client --all-targets` -- expected: exit 0, no new warnings in the changed code.

## Auto Run Result

Status: built

Implemented `crates/spice_client/src/playback_sound.rs`: a plain, safe,
single-threaded translator from SPICE playback-channel state to
`SoundEvent`s for a sound sink. It validates S16 starts, reassembles packets
cut anywhere into whole 16-bit frames, applies mute or per-channel cubic
gain, and suppresses all events after close. `lib.rs` declares the module and
re-exports `SoundEvent` and `SoundSink`.

Files changed:

- `crates/spice_client/src/playback_sound.rs` -- new module with `PlaybackSound`,
  public event/sink types, and P1--P5 unit tests.
- `crates/spice_client/src/lib.rs` -- declares `playback_sound` and re-exports
  its public event and sink types.
- `_bmad-output/plan-t10-task-a1.md` -- this build plan and run record.

Review: none, no lenses launched.

Verification performed:

- Red run with `PlaybackSound::data` stubbed: `cargo test --locked -p
  spice_client --lib -- --test-threads=1` exited 101; the 120 pre-existing
  tests passed and all 6 new tests failed, as expected.
- `cargo test --locked -p spice_client --lib -- --test-threads=1`: exit 0;
  126 passed, 0 failed.
- `cargo clippy --locked -p spice_client --all-targets`: exit 0; no warning
  pointed at `playback_sound.rs`.

Residual risks: the module is intentionally unused until tasks A2/A3 wire it,
so integration with GObject signals, session teardown ordering, and the audio
feed remains untested here. The public event/sink API is exported but
`PlaybackSound` stays crate-private.
