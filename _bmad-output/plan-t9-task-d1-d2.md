---
title: 'T9 task D1+D2: SoundFeed and silence on switch/removal (rows W1, W2, W3, W5, W6)'
type: task-plan
parent: _bmad-output/plan-t9-sound-player.md
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: 'd956379cef32fd8aa56c404ed4a08a3972e52f3e'
route: oneshot
review: none
review_source: pinned
lenses_ran: []
followup_review_recommended: false
matrix_rows: [W1, W2, W3, W5, W6]
---

# Task D1+D2 — SoundFeed and silence on switch/removal

## Scope

**Commit 1 (D1):** new `crates/core_pipeline/src/sound_feed.rs`, declared
in `crates/core_pipeline/src/lib.rs` next to `sound_convert` behind
`#[cfg(feature = "audio")]`. `SoundFeed` is how a source (later SPICE,
Incus and RDP, from their own threads) hands over ready PCM sound:

- `new()` (and `Default`): stopped, with a ring of 200 ms of the player's
  format (48000 Hz, 2 channels; from the `sound_convert` constants).
- `start(&self, format: SoundFormat)`: the format is checked already by
  `SoundFormat::new`, so this cannot fail. While running it is a format
  change: a new converter, so no half frame and no filter history of the
  old format is left, and the ring is emptied.
- `write(&self, bytes: &[u8])`: little-endian bytes of the format in any
  lengths; converts in the caller's thread with `ToPlayer::push_bytes`
  and writes into the ring. Ignored before `start` and after `stop`.
  Never waits for the player (the ring drops the oldest sound when it is
  full), allocates nothing.
- `stop(&self)`: no converter any more and the ring is empty, so it is
  silent at once; it can be started again. Calling it twice is fine.
- `ring_buffer(&self) -> Arc<RingBuffer>`: what the pipeline plays.

Inside: `Mutex<Option<ToPlayer>>` plus the ring. `write` holds the mutex
over the conversion AND the ring write, and `stop`/`start` empty the ring
while they hold it, so a write on another thread can never put old sound
into the ring after `stop` or a format change. Lock order is always
converter, then ring; the player only ever takes the ring's lock.
Poisoned mutex: go on with the inner value, as the ring does. All methods
take `&self` (it is shared as `Arc<SoundFeed>`).

Rows: W1 (lifecycle), W2 (200 ms ring), W3 (source's thread converts
there, never blocks on the player).

**Commit 2 (D2):** `crates/core_pipeline/src/audio.rs`, `AudioPipeline`:

- `remove_external_source(name)` and `stop_capture(name)` of the ACTIVE
  source put a new empty ring into the player at once (today the player
  keeps the old ring, plays the rest of it, and for a source that goes on
  writing even its new sound). Of a source that is not active: the player
  is not touched.
- `set_active_device(name)`: when it really switches, the new source's
  ring is emptied (`clear`) BEFORE it goes into the player, so nothing old
  is played. Choosing the active source again still does nothing, so
  nothing is cleared.
- One small helper for "silence in the player", also used by
  `AudioPlaybackStream::new` for its first ring if that fits.

Rows: W5 (active source removed), W6 (switch to a source).

## Steps

### Commit 1 — D1 (tests first)

1. Tests in `sound_feed.rs` (they fail to compile: the module has no
   code yet), after declaring the module:
   - W1: before start and after stop nothing arrives; 16-bit 48 kHz
     stereo arrives bit for bit, also when split in the middle of a
     frame; a format change in the middle of a frame starts clean
     (compare with a new feed that gets only the second format) and
     drops the old sound; stop then read gives silence; start again
     works.
   - W2: the ring holds exactly 200 ms and keeps the newest sound.
   - W3: a two-thread test (one writes in a loop, the other stops after
     a handshake): after `stop` has returned the ring stays empty however
     long the writer goes on — checked with a fixed number of further
     writes counted by the writer, no sleeping.
   - 44.1 kHz mono gives about the right number of frames, left equals
     right (row F4 wiring through the feed).
2. `SoundFeed::write` added to
   `crates/core_pipeline/tests/sound_callbacks_allocate_nothing.rs`:
   after a warm-up, `start`-then-`write` of many lengths allocates
   nothing.
3. Implementation in `sound_feed.rs` as specified above.

### Commit 2 — D2 (tests first)

1. Tests in the `audio.rs` test module (helpers `pipeline_with_playback`
   and `playback_ring` are there; they fail against today's code):
   - W5: after removing the active source the player's ring is another,
     empty one, and sound written to the removed ring afterwards is not
     heard; the same for `stop_capture` of the active capture (a fake
     stream, `pipeline_with_fake_capture`); removing an inactive source
     leaves the player's ring as it is.
   - W6: old sound in a ring is gone after switching to it, sound written
     after the switch is heard; choosing the active source again keeps
     its sound; switching A to B to A plays nothing from A's first time.
2. Implementation: the `silence_ring` helper (also used by
   `AudioPlaybackStream::new`), the three `AudioPipeline` changes.

## Verification

- Container helper (filtered): `cargo test --locked -p core_pipeline
  --lib sound -- --test-threads=1` and the audio tests; the full
  `core_pipeline` and `cli_interface` suites via the container helper
  before each commit.
- `cargo clippy --locked -p core_pipeline --all-targets --all-features`
  in the container: no error, no new warning on the changed lines.
- `cargo check --locked -p cli_interface --no-default-features` in the
  container.

## Implementation Notes

- D1 (commit 5c6b50b): `crates/core_pipeline/src/sound_feed.rs` —
  `SoundFeed { converter: Mutex<Option<ToPlayer>>, ring: Arc<RingBuffer> }`.
  `RING_MS = 200`, `RING_SAMPLES = PLAYER_RATE * PLAYER_CHANNELS * RING_MS / 1000`
  = 19200 interleaved samples (9600 stereo frames = 200 ms). `write`
  holds the mutex over the conversion AND the ring
  write; `start`/`stop` empty the ring while they hold the mutex, so a
  writer on another thread can never put old sound in after a stop or a
  format change. Lock order: converter, then ring; the player only ever
  takes the ring's lock. Poisoned mutex: `lock_safe` logs via `log::warn!`
  and goes on with the inner value, as `RingBuffer` does.
- D2 (commit 2): one free helper `fn silence_ring() -> Arc<RingBuffer>` in
  `crates/core_pipeline/src/audio.rs` (960 samples = 10 ms at 48 kHz
  stereo), used by `AudioPlaybackStream::new` for its first ring and by
  `AudioPipeline` for "silence in the player": `remove_external_source` and
  `stop_capture` of the ACTIVE source put a new empty ring in at once; of an
  inactive source the player is not touched. `set_active_device` clears the
  new source's ring (`ring.clear()`) BEFORE `set_ring_buffer` when it really
  switches; re-choosing the active source still returns early and clears
  nothing.
- Tests: 8 in `sound_feed.rs` (W1 lifecycle incl. mid-frame split and
  format-change-clean; W2 ring size/newest-kept; W3 two-thread stop with a
  counted writer and no sleeping; stopping twice), 1 added to
  `tests/sound_callbacks_allocate_nothing.rs` (`sound_feed_write_allocates_nothing`),
  7 in `audio.rs` (W5: 4 — remove/stop active swaps the ring and the old
  ring is dead; remove/stop inactive untouched; W6: 3 — switch clears old
  sound, re-choose keeps sound, A→B→A plays nothing old).

## Auto Run Result

Status: built

Summary of implemented change: `SoundFeed` (crates/core_pipeline/src/sound_feed.rs)
lets a source's thread hand over ready PCM — convert-then-ring under one
mutex, 200 ms ring, silent at once on stop, clean on format change;
`AudioPipeline` goes silent at once when the active source is removed or
stopped and clears the incoming ring on a real switch (rows W1, W2, W3,
W5, W6 of the T9 matrix).

Files changed:
- crates/core_pipeline/src/sound_feed.rs — new: SoundFeed + 8 tests
- crates/core_pipeline/src/lib.rs — module declaration behind `audio`
- crates/core_pipeline/tests/sound_callbacks_allocate_nothing.rs — +1 test
- crates/core_pipeline/src/audio.rs — `silence_ring` helper, the three
  AudioPipeline changes, +7 tests
- _bmad-output/plan-t9-task-d1-d2.md — this plan

Review: none, no lenses launched.

Verification performed:
- Matrix Test Audit: W1 → `writes_before_start_are_ignored`,
  `stereo_48k_arrives_bit_for_bit_also_when_split`,
  `a_format_change_starts_clean_and_drops_the_old_sound`,
  `mono_44k_gives_about_the_right_frames_with_both_sides_equal`,
  `stop_gives_silence_and_start_again_works`, `stopping_twice_is_fine`;
  W2 → `the_ring_holds_200ms_and_keeps_the_newest_sound`;
  W3 → `after_stop_the_ring_stays_empty_while_a_writer_goes_on`,
  `sound_feed_write_allocates_nothing`;
  W5 → `removing_the_active_external_source_gives_the_player_a_new_empty_ring`,
  `stopping_the_active_capture_gives_the_player_a_new_empty_ring`,
  `removing_an_inactive_source_leaves_the_player_ring_alone`,
  `stopping_an_inactive_capture_leaves_the_player_ring_alone`;
  W6 → `switching_to_a_source_clears_its_ring_before_the_player_gets_it`,
  `choosing_the_active_source_again_keeps_its_sound`,
  `switching_a_to_b_to_a_plays_nothing_from_as_first_time`.
  Every test above ran and passed in the container (core_pipeline lib
  suite: 243 passed, 1 ignored; integration suites all exit 0) before
  each commit.
- Full suites via the container helper before each commit: all groups exit 0.
- `cargo clippy --locked -p core_pipeline --all-targets --all-features`:
  no errors; no new warnings on the changed lines (the remaining warnings
  are the known backlog).
- `cargo check --locked -p cli_interface --no-default-features`: OK.

Residual risks: none known. The two-thread test uses bounded spin loops
with a safety bound, so it cannot hang; the ring capacity constants are
shared with the player, so a future rate change moves the 200 ms ring with
it.