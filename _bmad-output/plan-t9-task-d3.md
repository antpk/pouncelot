---
title: 'T9 task D3: StreamSound — ready sound from any source (rows W4, W7)'
type: task-plan
parent: _bmad-output/plan-t9-sound-player.md
ticket: ''
created: '2026-12-29'
status: done
baseline_revision: 'bb160f8ff98215830408a6c9c9b4a08aef74e10e'
route: oneshot
review: none
review_source: pinned
lenses_ran: []
followup_review_recommended: false
matrix_rows: [W4, W7]
---

# Task D3 — StreamSound: ready sound from any source

## Scope

One commit, about 200 lines with tests. `StreamAudio` becomes
`{ name: &'a str, sound: StreamSound }` with a new
`pub enum StreamSound { Opus { packets, config }, Ready(Arc<SoundFeed>) }`
behind the `audio` feature (row W4). `sync_network_audio` tells sessions
apart by the Opus channel (`same_channel`) or by the feed's identity
(`Arc::ptr_eq`), stops a `Ready` feed when its session goes, and registers
a `Ready` feed at once (row W7: only the test driver uses `Ready` — the
SPICE, VNC, Incus and RDP drivers stay untouched).

Files (only these, plus this plan):

- `crates/cli_interface/src/feeds/network_feed.rs` — `StreamSound`,
  `StreamAudio`, `NetworkAudio`, one registration helper both kinds use,
  the new `sync_network_audio`; unit tests for the kind change and the
  config-less Opus session.
- `crates/cli_interface/src/feeds/gamestream_feed.rs` — `audio()` builds
  the `Opus` variant; nothing else.
- `crates/core_pipeline/src/audio.rs` — next to `add_test_capture`, behind
  the same `test-support` feature: `add_test_playback()` installs an
  `AudioPlaybackStream` that is never started; `read_test_playback` reads
  from the ring the player has now, as the real callback does. Nothing
  else changes.
- `crates/cli_interface/src/tests/loop_tests.rs` — `Script`/`Fake` gain a
  sound per source name that `Fake::audio` hands out; the loop tests of
  rows W4 and W7.

`crates/cli_interface/src/feeds/source_driver.rs` needs no change: the
trait default `fn audio(&self) -> Option<StreamAudio<'_>> { None }` still
compiles against the new type. `git diff --stat` must not show the SPICE,
VNC, Incus or RDP drivers.

Decisions:

- `NetworkAudio` remembers `sound: StreamSound` (the channel or the feed)
  plus the Opus worker if there is one. Stale = no sound any more, kind
  changed, Opus channel another one (`same_channel`), or another feed
  (`Arc::ptr_eq`).
- Unchanged session: do nothing, take no lock, write no log line — the
  existing `if state.is_some() { return; }` after the stale branch keeps
  that, as today.
- Opus behaviour is exactly today's: wait for the config (registers
  nothing until it arrives), and the failed-worker case (state remembers
  the session, registers nothing, not retried until the session changes).
- A stale `Ready` session also tells its feed `stop()`, so a source thread
  that is still running writes nothing more; the external source is
  removed as today, so the player is silent at once, and the log line
  stays.
- `Ready` is registered through the same remove/add/set-active steps as
  Opus, in one small helper both use. Before the source calls `start` the
  feed is simply silent (its ring is empty).
- `StreamSound::Ready` is built only by tests for now (T10 and T11 will
  use it); if the compiler warns, a narrow `#[allow(dead_code)]` on the
  variant carries that reason.

## Steps (tests first)

1. `loop_tests.rs`: `Script` gains `sounds: HashMap<String,
   Arc<SoundFeed>>` (feature `audio`); `Fake::audio` hands out the
   scripted feed and records the hand-out ("{name} audio"), which also
   serves as the loop-turn counter the tests wait on. Tests:
   - a `Ready` feed is opened: started and written by the test; the
     player reads exactly these samples (16-bit 48 kHz stereo);
   - switching to another source: silence; writes into the old feed are
     not heard (it was stopped); switching back with a NEW feed plays
     only the new one's sound;
   - the same source gets a new `Arc<SoundFeed>` while it runs (a
     reconnect): the player follows it, the old one is silent;
   - an unchanged feed is not registered again: its unread sound survives
     many loop turns (waited on with the pictures counter);
   - the source ends, and the last source is removed: silence.
   No test depends on a time being long enough: every wait is on a
   condition with the helpers that are there.
2. `network_feed.rs` unit tests (no loop needed): a session that changes
   kind from Opus to Ready and back; an Opus session without a config
   registers nothing.
3. Run the new tests — they fail to compile (no `StreamSound`, no
   `add_test_playback` yet): the expected failure.
4. Implementation: `network_feed.rs` (type + sync), `gamestream_feed.rs`
   (`audio()`), `audio.rs` (the two `test-support` functions).
5. Filtered test runs while iterating; then the full suites via the
   container helper, clippy on the changed crates, and
   `cargo check --locked -p cli_interface --no-default-features` before
   the commit.
6. Run the new loop tests 20 times (the repeat helper in the scratchpad
   folder named in the rules file).

## Verification

- Filtered: `cargo test --locked -p cli_interface --lib loop_tests -- --test-threads=1`
  in the container (xvfb-run where windows are needed).
- `cargo test --locked -p cli_interface --lib network_feed -- --test-threads=1`.
- Full `cli_interface` and `core_pipeline` suites via the container helper
  before the commit.
- `cargo clippy --locked -p cli_interface -p core_pipeline --all-targets --all-features`:
  no error, no new warning on the changed lines.
- `cargo check --locked -p cli_interface --no-default-features`.
- `git diff --stat` shows no SPICE, VNC, Incus or RDP driver.
- Matrix Test Audit: W4 and W7 covered by the named tests, all ran and
  passed.

## Implementation Notes

- `network_feed.rs`: `StreamAudio<'a>` is now `{ name: &'a str, sound: StreamSound }`;
  `pub enum StreamSound { Opus { packets: Receiver<Vec<u8>>, config:
  Option<OPUS_MULTISTREAM_CONFIGURATION> }, Ready(Arc<SoundFeed>) }` behind the
  `audio` feature. `NetworkAudio` remembers the `sound` it belongs to plus the
  Opus worker if there is one. `same_sound` compares an Opus session by its
  channel (`same_channel`) and a `Ready` session by `Arc::ptr_eq`.
  `sync_network_audio` treats a session as stale when there is no sound any
  more, the kind changed, the Opus channel is another one, or the feed is
  another one; stale removes the external source (player silent at once),
  logs, drops the worker, and tells a `Ready` feed `stop()` so a running source
  thread writes nothing more. Opus keeps exactly today's behaviour (wait for
  the config; the failed-worker case registers nothing and is not retried).
  `Ready` is registered through one small helper shared with Opus
  (remove/add/`set_active_device`); before the source calls `start` the feed is
  simply silent. An unchanged session takes the early `return` — no lock, no
  log line, no re-registration.
- `gamestream_feed.rs`: `audio()` only builds the `Opus` variant; nothing else.
- `core_pipeline/src/audio.rs`: `add_test_playback()` and `read_test_playback`
  added next to `add_test_capture`, behind the same `test-support` feature;
  nothing else in the file changes.
- `source_driver.rs` unchanged — the trait default `fn audio` still compiles
  against the new type. `git diff --stat` shows only the four files above plus
  this plan; no SPICE, VNC, Incus or RDP driver.

## Auto Run Result

All runs in the project container (`t9run.sh` / `t9repeat.sh`, xvfb where
windows are needed), `--test-threads=1`:

- New loop tests (`loop_tests.rs`, `#[cfg(feature = "audio")]`), each run 20×
  via the repeat helper — **20/20 ok** for all six: ready feed played,
  switching away gives silence and a new feed plays only itself, a reconnect
  with a new feed is followed, an unchanged feed is not re-registered (its
  unread sound survives many turns), the source ending gives silence, and
  removing the last source gives silence.
- `network_feed.rs` unit tests (`--bin pouncelot network_feed`): **9 passed,
  0 failed** — including the Opus→Ready→Opus kind change (config-less Opus
  registers nothing; the Ready feed is stopped and unheard once the kind goes
  back) and the unchanged-ready-session-does-nothing case.
- Full suites: `cargo test --locked -p cli_interface -p core_pipeline` —
  cli_interface bin **199 passed / 0 failed** (12 ignored), core_pipeline lib
  **243 passed / 0 failed** (1 ignored), all integration test files ok. EXIT=0.
- `cargo clippy --locked -p cli_interface -p core_pipeline --all-targets` —
  EXIT=0, no error; no new warning on the changed lines (the one audio.rs
  `mut` warning is in the pre-existing `add_test_capture`, not the added
  `add_test_playback`).
- `cargo check --locked -p cli_interface --no-default-features` — EXIT=0.
- No `println!`/`eprintln!`/`dbg!`/`todo!`/`unimplemented!` in the changed files.

Matrix Test Audit: row W4 (Opus unchanged, `Ready` type + registration) and
row W7 (`Ready` played by the player, stopped on session change, reconnected
feed followed, unchanged feed not re-registered) are covered by the named
tests above; all ran and passed.