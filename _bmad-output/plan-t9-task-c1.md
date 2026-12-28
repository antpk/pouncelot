---
title: 'T9 task C1: ring buffer faults (rows R1 to R6)'
type: task
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: 'b904502'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
followup_review_recommended: false
plan: _bmad-output/plan-t9-sound-player.md
---

# T9 task C1 — RingBuffer (rows R1 to R6)

Task C1 of `_bmad-output/plan-t9-sound-player.md`. File: `crates/core_pipeline/src/audio.rs`,
only `RingBuffer` and its tests.

## Scope

- `read` fills the end of `output` with silence when less sound is there than asked for (R1, R4).
- `read` clears `full` whenever it takes at least one sample, so `available()` is right after a
  partial read and the next write drops no sample too many (R2, R3).
- `new` rounds the capacity up to an even number (after the minimum of 64) so dropped samples
  stay whole stereo frames and left/right never swap.
- `read` and `write` copy in blocks (`copy_from_slice`, at most two pieces around the end), no
  allocation (R6); return values stay as today.
- New `pub fn clear(&self)`: the ring holds nothing, `available()` is 0, next read is silence (R5).
- `lock_safe`, `available`, `free_space` stay.

## Tests (written first, seen failing)

- Partial read of a full ring: `available()`, then a second read gives only the rest and zeros.
- Partial read of a full ring, then a write that fits: nothing dropped, order kept.
- Output end is zero for a read longer than the data, also when the data wraps around the end.
- Odd capacity given: capacity is even; overflowing writes of (left, right) pairs keep every read
  starting with a left sample.
- A write longer than the capacity keeps the newest samples.
- `clear()` on an empty, half-full, full and wrapped ring.
- R6: a long pseudo-random series (fixed-seed generator in the test) of writes and reads of many
  lengths, 0 included, matches a `VecDeque<i16>` reference model that drops the oldest samples.

## Verification

- Filtered run of the audio tests in the container (the container helper), single-threaded.
- Full `core_pipeline` and `cli_interface` test groups in the container.
- `cargo clippy --locked -p core_pipeline --all-targets --all-features` — no error, no new warning.
- `cargo check --locked -p cli_interface --no-default-features`.

## Implementation Notes

- `RingBuffer::new` rounds the capacity up to an even number after the minimum of 64, so the
  number of dropped samples on overflow stays even and left/right never swap.
- `read` copies in blocks (`copy_block`, at most two `copy_from_slice` pieces around the end),
  fills the rest of the output with silence, and clears `full` whenever it takes at least one
  sample. The return value is unchanged: `output.len()` for an empty ring, else samples taken.
- `write` copies in blocks; a write of at least the capacity keeps only the newest samples (the
  whole buffer is overwritten, `read_pos = write_pos`, `full = true`); a shorter write drops the
  oldest `n - free_space` samples by moving `read_pos` and copies the rest. Return value unchanged:
  all samples given. No allocation, no lock beyond the ring's.
- New `pub fn clear(&self)` resets both positions and `full`.
- `lock_safe`, `available`, `free_space`, `calc_avail` untouched.
- Tests: 7 new (the 5 behavioural ones were seen failing first — `full` surviving a partial read,
  the untouched tail, the odd capacity, the extra dropped sample, the model mismatch; the
  "keeps the newest" test passed before and after, it guards preserved behaviour). The R6 model
  test initially failed because the model expected `min(len, read)` for an empty ring; the
  contract (row R4, kept) is `output.len()` of silence there — the model was fixed, not the code.
- Surprising: nothing. Clippy: the two warnings the new tests first raised were removed; all
  remaining audio.rs warnings are pre-existing backlog outside the changed lines.
- Verification: container helper — filtered ring-buffer run 13/13 pass; full five-group run all
  exit 0 (core 156+1, cards 15+24, loop 28, rest 124, integ 2+3); clippy `--all-targets
  --all-features` no error, no new warning on changed lines; `cargo check -p cli_interface
  --no-default-features` passes.

## Auto Run Result

Status: built

Summary: `RingBuffer` fixed — `read` fills the tail of the output with silence and clears
`full` whenever it takes at least one sample; `new` rounds the capacity up to an even number so
overflow never swaps left and right; `read`/`write` copy in blocks without allocation; a write
longer than the capacity keeps the newest samples; new `clear()` empties the ring.

Files changed:
- `crates/core_pipeline/src/audio.rs` — the `RingBuffer` fixes above plus 7 new tests and the
  fixed reference-model test (rows R1 to R6).
- `_bmad-output/plan-t9-task-c1.md` — this task plan.

Review: none, no lenses launched.

Verification (all in the container, via the container helper):
- Ring-buffer filtered run: 13 passed, 0 failed (the 5 behavioural tests were seen failing first,
  for the right reasons).
- Full five-group run (core_pipeline + cli_interface): all exit 0 — core 156+1 passed, cards1 15,
  cards2 24, loop 28, rest 124, integ 2+3; 0 failed.
- `cargo clippy --locked -p core_pipeline --all-targets --all-features`: no error; no new warning
  on the changed lines (the two the new tests first raised were removed; the rest is pre-existing
  backlog).
- `cargo check --locked -p cli_interface --no-default-features`: passes.

Residual risks: none known. The capacity can now be one sample larger than requested (odd
requests round up); callers only ever ask through `available()`/`free_space()`, so nothing else
notices.