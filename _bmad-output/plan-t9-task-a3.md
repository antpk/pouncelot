---
title: 'T9 task A3: start-up registration of missing cards'
type: task-plan
plan: _bmad-output/plan-t9-sound-player.md
task: A3
created: '2026-12-28'
status: built
baseline_revision: '7b8af8b'
route: oneshot
review: none
---

# Task A3 — audio_start.rs: a card missing at start is registered as missing (rows N1, N2, N3, N13)

## Scope

`crates/cli_interface/src/startup/audio_start.rs` (the whole task) and one
visibility change in `crates/cli_interface/src/feeds/capture_loop.rs`:
`card_path` becomes `pub(crate)` so the start-up code uses the same rule
instead of a copy. `Registry::resolve` untouched.

## Steps

1. Tests first, in a `#[cfg(test)] mod tests` at the end of
   `audio_start.rs`, over a plain `card_entries(config, registry, detect)`
   function — detection is a closure the test counts, so no sound device,
   no `/dev/video*` and no playback device is ever opened:
   - a `by_id` path that does not exist -> missing, detection not called;
   - a `by_id` path that exists -> there, detection called once;
   - `by_id` empty with a missing `video_node` -> missing; with a present
     `video_node` -> there;
   - a present `by_id` wins over a missing `video_node`;
   - no path at all -> not missing (today's way);
   - the by-hand name reaches both registrations (missing and there);
   - a blank (`""` or spaces) `audio_input_device` is not a by-hand name;
     the per-device config of a card that is there keeps the raw value;
   - a network source and a card with its sound turned off are not in the
     list at all;
   - a card that is there without a name and without a registry mapping:
     detection not called.
   Paths come from `tempfile` folders: a written file for "there", a
   never-written path for "missing".
2. Code:
   - `CardEntry` (name, per-device `input`, `by_hand`, `missing`);
   - `by_hand_name`: `audio_input_device` filtered on non-blank text;
   - `is_missing`: `card_path(device)` exists as a path and does not
     exist on disk; no path at all is not missing;
   - `card_entry`: missing -> by-hand name or none, no detection; there ->
     today's resolution exactly (by-hand, else registry mapping's detect
     path, else none);
   - `card_entries`: the config loop with today's gates (network feeds and
     sound-off cards out), deciding every card once, before either loop;
   - `start()` now builds the entries once and uses them in both loops:
     per-device config from `entry.input`, registration with
     `add_missing_capture` for a missing card and `add_capture` for a card
     that is there, both with `entry.by_hand` (row N13). A card plugged in
     between the loops keeps one decision.

## Verification

- `cargo test --locked -p cli_interface --bin pouncelot audio_start`:
  10 passed, 0 failed (seen failing first: `card_entries` not found).
- Full suite via the container helper: all five groups pass (cards1 15,
  cards2 17, core 132+1, integ 2+3, loop 28, rest 119).
- `cargo check --locked -p cli_interface --no-default-features`: passes,
  no warnings (`card_path` is used without the audio feature too).
- `cargo clippy --locked -p cli_interface --all-targets --all-features`:
  no errors, no warning on a line of this task (the capture_loop warnings
  are the pre-existing backlog).

## Notes

- `audio_start.rs` is gated behind the `audio` feature in `main.rs`, so
  nothing new is built without it.
- The per-device config of a card that is there is unchanged, blank
  `audio_input_device` included (the task says so); only the by-hand
  parameter treats blank as unset.