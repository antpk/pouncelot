---
title: 'T9 task C4: the Resampler and the rate change in ToPlayer (rows F2, F3, F9)'
type: task-plan
parent: _bmad-output/plan-t9-sound-player.md
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '399dcbe82cb86b99b788d83450c83e3ed96f105e'
route: oneshot
review: none
review_source: pinned
lenses_ran: []
matrix_rows: [F2, F3, F9]
---

# Task C4 — sound_convert.rs: Resampler, wired into ToPlayer

## Scope

Only `crates/core_pipeline/src/sound_convert.rs`. A new `pub struct
Resampler` over stereo `[f32; 2]` frames (windowed-sinc polyphase,
integer-exact position, coefficient table made once in `new`), and
`ToPlayer` uses it for every input rate that is not 48000 before the
frames become i16. Doc comments that say the rate comes later are
fixed. The internal block is flushed whenever it is full, also when one
input frame gives several output frames.

## Design

- `Resampler::new(in_rate, out_rate)`, both 8000..=192000 (callers pass
  checked rates). g = gcd, L = out/g, M = in/g. Position of output
  frame n is n*M/L input frames: `pos` (u64, += M per output) split
  into whole part `pos / L` and phase `pos % L`. u64 cannot overflow at
  any plausible rate (max M 192000 gives ~5e8 years).
- Cutoff 0.92 of the lower Nyquist: w = 0.46 * min(in, out) / in (in
  input-sample units). Taps per side T = ceil(8 / w), so the filter
  spans 16 zero crossings of the (lowered) cutoff per side and is
  wider by in/out when the rate goes down. Kaiser window, beta 8.6
  (Bessel I0 by series, computed once in f64 in `new`).
- Kernel: y = sum_k x[base + k] * s(phi - k), s(t) = 2w sinc(2w t)
  windowed; phi = phase / L. Each row normalised to sum 1.
- Table: L rows when L <= 1024 (44100 to 48000 has L = 160); else 1024
  rows at phi = i/1024 with linear interpolation between two rows
  (wrap row handled by the even kernel: row 0 shifted by one).
  Computed in f64, stored f32.
- History: double-written buffer of fixed size (2T+2 stereo frames),
  filled with silence; one output frame is one or two plain dot
  products over slices. `next` returns None until the input frames the
  filter needs (up to base + T) have been pushed, so the filter's own
  delay (about T input frames) stays in the output — under 1 ms for
  normal rates; this is said in the doc comment.
- in_rate == out_rate: `next` gives exactly the pushed frames, bit for
  bit, no delay (special case: T = 0, table one row [1], no history).
- Usage (in the doc comment): push one frame, then call next until it
  returns None. A push without next stays safe (buffer shifts, no
  panic, no index out of range).
- `ToPlayer`: format rate 48000 as now; otherwise every stereo frame
  goes through the resampler (in = format rate, out = 48000) before
  `to_player_i16`. The block flushes whenever it is full, also when one
  input frame gives several output frames.

## Tests (all in sound_convert.rs, behind `audio`)

- F2: one big push vs the same input in random splits through
  `ToPlayer::push_bytes`/`push_samples` gives the same output (also
  covers block borders making no step).
- F3 lengths: N seconds give out_rate*N frames exact to the filter's
  delay, for 44100, 32000, 96000, 192000, 8000, 11025, 44101 to 48000,
  and 48000 to 44100 and 96000; 44100 also over 10 minutes of constant
  frames if it runs under two seconds in a debug build, else shorter.
- A 1000 Hz tone keeps pitch and level (ideal sine at the output rate,
  delay taken into account): under -60 dB for 44100, 32000, 96000 to
  48000 and 48000 to 44100; under -50 dB for 44101 (interpolated
  table). Left and right carry different tones.
- No alias: a 30 kHz tone at 96000 comes out under -60 dB at 48000.
- Constant input stays constant (within 1e-4) after the start.
- Equal rates: bit for bit.
- Full-scale input does not wrap around in i16.
- Many pushes without next do not panic.

## Verification

- The container helper: filtered `cargo test -p core_pipeline --lib
  audio` while iterating; the full helper before committing.
- `cargo clippy --locked -p core_pipeline --all-targets
  --all-features` (no error, no new warning in the changed lines);
  `cargo check --locked -p cli_interface --no-default-features`.
