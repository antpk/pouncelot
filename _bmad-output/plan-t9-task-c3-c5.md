---
title: 'T9 task C3+C5: formats and the device choice (rows F1, F4, F5, F7, F8)'
type: task-plan
parent: _bmad-output/plan-t9-sound-player.md
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '644bca57f13ff7af20ea33252d4478e9cc157cdd'
route: oneshot
review: none
review_source: pinned
lenses_ran: []
followup_review_recommended: false
matrix_rows: [F1, F4, F5, F7, F8]
---

# Task C3+C5 — sound_convert.rs: formats, ToPlayer, choose_format

## Scope

New file `crates/core_pipeline/src/sound_convert.rs`, declared in
`crates/core_pipeline/src/lib.rs` next to `sound_lookup` behind
`#[cfg(feature = "audio")] pub mod sound_convert;`. No threads, no locks,
nothing calls it yet (`audio.rs` is untouched; the resampler is C4).
Two commits: C3 (formats + `ToPlayer`), then C5 (`choose_format`).

Rows: F1 (`SoundFormat` limits), F4 (channels), F5 (bytes/samples, any
lengths, bit-for-bit 16-bit 48 kHz stereo), F7 (`choose_format` order),
F8 (the 48 kHz stereo i16 case matches today's `find_config`).

## Steps

### Commit 1 — C3

1. Tests first, in `sound_convert.rs` (they fail to compile: the module
   has no code yet):
   - F1: channels 1 and 64 and rates 8000 and 192000 accepted; 0 and 65
     channels, 7999 and 192001 Hz rejected, the error names the bad
     value and is an `Error`.
   - F5: all 65536 i16 values bit for bit through `push_bytes` and
     through `push_samples`; f32 bytes over 1, under -1, NaN, infinity;
     the same input split at every byte position and in 200 random
     splits (fixed-seed xorshift) gives the same output as one piece;
     an unfinished frame alone gives no output; u8 (silence 128), i32
     and f64 samples through `push_samples`; empty input.
   - F4: mono to both sides; 6 channels use the first two.
2. Code:
   - `SampleKind { I16, F32 }`; `SoundFormat` with private fields and
     `new` checking 1..=64 channels and 8000..=192000 Hz;
     `SoundFormatError` (Display + Error, names the bad value);
     constants `PLAYER_RATE` (48000) and `PLAYER_CHANNELS` (2).
   - `ToPlayer::new(format)`; `push_bytes` (little endian, any lengths,
     unfinished sample and frame kept) and `push_samples<S>` (every cpal
     PCM type: `S: cpal::SizedSample`, `f32: cpal::FromSample<S>`);
     one frame builder to stereo `[f32; 2]` in -1..1 (mono to both
     sides, more than 2 channels: first two, rest skipped); back to i16
     by times 32768, rounded, limited, NaN to 0.
   - Output blocks (at most 512 frames) come from a block buffer made
     in `new`; `push_*` allocates nothing, hands out whole frames only,
     and hands out everything finished before it returns.
   - The rate is stored only; the doc comment says C4 adds the rate
     change.

### Commit 2 — C5

1. Tests first (rows F7, F8): each rule alone (rate exact/nearest with
   the higher-rate tie, channels 2 then more-fewer-first then 1, sample
   i16 then f32 then others more-bits-first, first-in-list as the last
   tie); DSD, 0 channels, min > max and rates outside 8000..=192000
   never count; the nearest rate is searched inside those limits;
   nothing usable gives `None`; all orders of a small list give the
   same choice except full ties (first in list wins); a list with a
   48 kHz stereo i16 offer chooses it (row F8).
2. Code: `Offer`, `Chosen`, `choose_format(offers, wanted_rate)`.

## Verification

- The container helper: filtered
  `cargo test --locked -p core_pipeline --lib sound_convert -- --test-threads=1`
  while iterating; the full test script (core_pipeline + cli_interface
  groups) before each commit.
- `cargo clippy --locked -p core_pipeline --all-targets --all-features`
  — no error, no new warning on these lines.
- `cargo check --locked -p cli_interface --no-default-features`.

## Implementation Notes

### C3 (commit 1)

- Built as planned. New file `crates/core_pipeline/src/sound_convert.rs`
  (code plus its inline `mod tests`, like `audio.rs` and
  `sound_lookup.rs`); `lib.rs` declares it next to `sound_lookup`
  behind `#[cfg(feature = "audio")]`.
- Tests first: the 16 new tests were seen failing (52 "cannot find"
  compile errors for `SampleKind`, `SoundFormat`, `ToPlayer`,
  `PLAYER_RATE`, `PLAYER_CHANNELS`) before the code existed; all pass
  after.
- `ToPlayer` keeps one frame builder for both pushes: source samples go
  into a `[f32; channels]` frame in -1..1, a full frame becomes a
  stereo `[f32; 2]` frame (mono to both sides, more than two channels
  use the first two), and the stereo frame is converted to i16 (times
  32768, rounded, limited; NaN to 0) into the pre-allocated block
  buffer. `push_bytes` keeps unfinished bytes in a `Vec<u8>` with
  capacity 4 made in `new` (a sample is at most 4 bytes, so it never
  grows); nothing in either push allocates.
- Output: blocks of at most 512 stereo frames come from the block
  buffer; the block is handed out when full and everything finished is
  handed out (in blocks of at most 512 frames) before the push returns.
- The rate is stored only; the `ToPlayer` doc comment says C4 adds the
  rate change.
- Verification so far: filtered `sound_convert` tests green (16 passed);
  full script all six groups pass (177+15+24+28+124+2+3, 0 failed);
  `cargo clippy --locked -p core_pipeline --all-targets --all-features`
  exit 0 with no warning on these lines (the 73/107 lib and lib-test
  warnings are the known backlog, none in `sound_convert.rs`);
  `cargo check --locked -p cli_interface --no-default-features` passes.

### C5 (commit 2)

- Built as planned. `Offer`, `Chosen` and `choose_format` in the same
  file; tests first: the 17 new tests were seen failing (26 "cannot
  find" compile errors for `choose_format` and `Offer`) before the code
  existed; all pass after.
- `choose_format` scores each offer against the wanted rate and keeps
  the best: an offer that holds the wanted rate wins; else the nearest
  allowed rate, a tie preferring the higher rate; then channels (2,
  then more with fewer first, then 1); then sample type (i16, f32,
  other PCM more bits first — I24/U24 count as 24 bits although stored
  in four bytes); then the first position in the list.
- DSD (`SampleFormat::is_dsd()`), zero channels, impossible ranges and
  ranges with no rate inside 8000..=192000 never count; the nearest
  rate is searched inside those limits only.
- One fix during the work: `cpal::SampleFormat` is `#[non_exhaustive]`,
  so the bits table ends in a wildcard arm instead of listing every
  variant; and one `clone` on a `Copy` offer in a test was removed
  after clippy flagged it.
- Verification: filtered `sound_convert` tests green (33 passed);
  full script all six groups pass (194+15+24+28+124+2+3, 0 failed);
  clippy exit 0 with no warning on these lines; `cargo check --locked
  -p cli_interface --no-default-features` passes.

## Auto Run Result

- Status: built
- Summary: `crates/core_pipeline/src/sound_convert.rs` holds `SampleKind`,
  `SoundFormat` (1..=64 channels, 8000..=192000 Hz, the error names the
  bad value), `ToPlayer` (any accepted format to 48 kHz 16-bit stereo,
  any lengths, unfinished samples and frames kept, blocks of at most 512
  frames from a buffer made in `new`, neither push allocates, every i16
  value survives bit for bit), and `choose_format` over device `Offer`s
  (rate first, then 2 channels then more then 1, then i16 then f32 then
  other PCM more bits first, then first in the list; DSD, zero channels,
  impossible ranges and rates outside the limits never count).
- Files changed: `crates/core_pipeline/src/sound_convert.rs` (new, code
  and its inline tests); `crates/core_pipeline/src/lib.rs` (the module
  declaration behind `#[cfg(feature = "audio")]`);
  `_bmad-output/plan-t9-task-c3-c5.md` (this task plan).
- Review: none, no lenses launched (pinned by the invocation).
- Verification: filtered `sound_convert` tests green (33 passed, all
  seen failing for the right reason first); the full script passes all
  six groups (194+15+24+28+124+2+3, 0 failed); clippy on
  `core_pipeline` all-targets/all-features has no error and no warning
  on these lines (the lib and lib-test backlog warnings are pre-existing,
  none in `sound_convert.rs`); `cargo check --locked -p cli_interface
  --no-default-features` passes. Rows F1, F4, F5, F7 and F8 are covered
  by the new tests, including all 65536 i16 values bit for bit and the
  48 kHz stereo i16 offer winning every list order that holds it.
- Residual risks: none known. Nothing calls the module yet (C4 adds the
  rate change, C6/C7 wire it in); the rate stored in `SoundFormat` and
  `ToPlayer` is unused until then.