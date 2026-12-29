---
title: 'T9 task C6: FromPlayer and the player stream for every PCM type (rows F6, F8, F10, F11)'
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
matrix_rows: [F6, F8, F10, F11]
---

# Task C6 — the player: FromPlayer (commit 1) and the stream build (commit 2)

## Scope

- Commit 1: `crates/core_pipeline/src/sound_convert.rs` — `pub struct
  FromPlayer` (the player's 48 kHz 16-bit stereo ring to the device's
  rate, channels and sample type) and `Resampler::input_needed`.
- Commit 2: `crates/core_pipeline/src/audio.rs` — only
  `AudioPlaybackStream` and its tests: `start` builds the stream for
  every PCM sample type through `choose_format`, the callback body is
  the plain function `play_block`, `find_output_config` goes away, and
  the list of PCM sample types lives in one macro the capture stream
  (task C7) can use too.

The capture stream is the next task; it is not touched here.

## Design — commit 1 (sound_convert.rs)

- `FromPlayer::new(channels, rate) -> Result<Self, SoundFormatError>`
  checks the SoundFormat limits (1..=64 channels, 8000..=192000 Hz)
  and makes every buffer: the pull block (512 stereo frames as
  interleaved i16) and the `Resampler` from 48000 to `rate` (equal
  rates go through the resampler's pass-through path, one frame in,
  one frame out). No allocation after `new`.
- `fill<S>(&mut self, output: &mut [S], pull: impl FnMut(&mut [i16]))`
  for `S: cpal::SizedSample + cpal::FromSample<f32>`:
  - The number of input frames is `Resampler::input_needed(output
    frames)` — computed from the integer position (`pos / L` plus the
    filter's window); equal rates: the number itself. Exactly that
    many frames are pulled, in blocks of at most 512 frames from the
    fixed buffer, so nothing old plays after a source change and no
    delay builds up. Each pulled block is pushed into the resampler
    and the finished outputs are written into `output` as they come.
  - Channels: 1 = the average of left and right; 2 = as they are;
    more = left, right, then `S::EQUILIBRIUM`. A leftover tail of
    `output` shorter than one frame stays silence.
  - Before the conversion to `S` every value is limited to
    -1.0 ..= the largest f32 below 1.0 and NaN becomes 0, because
    dasp's (cpal's) conversions to the integer types assume
    -1.0 <= s < 1.0 and the 24-bit types wrap above it.
  - i16 at 48000 Hz stereo comes out bit for bit (tested over all
    65536 values).
- `Resampler::input_needed(&self, output_frames: usize) -> usize`:
  the input frames the next `output_frames` outputs need from the
  current position — `floor((pos + (n-1)*M) / L) + taps + 1 - pushed`
  for the resampler, `n` for the equal-rate queue (which holds one
  frame, so it can only serve one output per push).

## Design — commit 2 (audio.rs)

- `pcm_sample_formats!` macro (one place, `#[macro_export]` so the
  capture stream can use it in C7): lists the twelve PCM formats cpal
  0.18.2 can name (I8, I16, I24, I32, I64, U8, U16, U24, U32, U64,
  F32, F64) and calls a callback for each with its Rust type.
- `start`: the device's `supported_output_configs` become `Offer`s,
  `choose_format(&offers, PLAYER_RATE)` picks; nothing usable stays
  `AudioError::NoPlaybackDevice`. `find_output_config` is deleted.
- One generic `build_playback_stream<S>` builds the stream; the
  macro's match arms call it for every PCM type; DSD or a future
  format is an error with a clear text, never a panic.
- The callback body is the plain function
  `play_block<S>(converter: &mut FromPlayer, ring: &RwLock<Arc<RingBuffer>>, output: &mut [S])`:
  one read lock on the ring, `converter.fill(output, |buf| ring.read(buf))`,
  nothing else — no allocation, no other lock, no log on the normal
  path. `catch_unwind` keeps its silence (`S::EQUILIBRIUM`) after a
  panic. The error callback, `play()`, `StreamErrorHandler`, `stop`
  and the start guards stay as they are; the started line names rate,
  channels and sample type.

## Tests (no sound device anywhere)

Commit 1 (sound_convert.rs):

- All 65536 i16 values at 48000 Hz stereo come out bit for bit; the
  pull count is exactly the output frame count.
- Mono is the average (i16 and f32 out); 6 channels are left, right,
  then equilibrium (i16 and f32 out).
- A 1 kHz tone through 48000 to 44100 keeps its pitch and level
  (error against the ideal sine under -55 dB after the filter's
  start-up).
- Output lengths 1, 7, 480, 4096 and random splits give the same
  stream as one long fill, at 48000 and at 44100; the pulled frames
  are exactly what `input_needed` said — the test keeps the same
  formula on its own and tracks the resampler's position, so it does
  not ask `FromPlayer` for the number it then verifies — and over a
  long run the pulled count stays within the filter's window of
  n*48000/rate — zero drift.
- `input_needed` itself: the formula over several rate pairs and
  counts, and `n` for equal rates.
- u8 silence is 128; f32 silence is 0; the 24-bit types at full
  scale (and with resampler overshoot) do not wrap.
- An output length that is not a whole number of frames leaves the
  tail silence.
- `new` rejects 0 and 65 channels and 7999 and 192001 Hz.

Commit 2 (audio.rs):

- `play_block` with a ring holding known samples: i16 48 kHz stereo
  gives the ring's samples unchanged and silence behind them; f32 and
  6 channels map through; an empty ring gives silence for u8 (128)
  and f32 (0).
- After `set_ring_buffer` to another ring the next block holds only
  the new ring's sound (48 kHz: exactly; 44.1 kHz: after the filter's
  history has passed).
- The sample-type list covers every type `choose_format` can choose
  an offer for (compared against the `SampleFormat` variants that are
  not DSD), and building for a DSD offer is an error, never a panic.

## Verification

- The container helper: filtered `cargo test -p core_pipeline --lib`
  while iterating; the full helper (all five groups) before each
  commit; `cargo clippy --locked -p core_pipeline --all-targets
  --all-features` (no error, no new warning in the changed lines);
  `cargo check --locked -p cli_interface --no-default-features`.