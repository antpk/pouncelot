---
title: 'T5e task 7 review fixes (V1, A11, A14a)'
type: 'fix'
ticket: ''
created: '2026-12-28'
status: 'built'
baseline_revision: '5131f257031fb48efe507707ee0cc9691daaaa15'
route: 'oneshot'
route_source: 'pinned by invocation'
risk: 'low'
review: 'none'
review_source: 'pinned'
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context: 'Three findings of the T5e review (triaged in _bmad-output/plan-t5e-lost-capture-card.md, rows V1, A11, A14a of the Review Triage Log) are fixed.'
warnings: []
deferred: 'Nothing deferred. T5e rejects (A9, Q4, E3 and the rest) stay as they are.'
---

## Intent

The T5e initiative (lost capture cards) was implemented and reviewed. The review triage log accepted three findings that this plan fixes; nothing else changes and no production behaviour changes:

- **V1**: the loop tests cannot see that the capture loop stops a card's sound when the card is lost and restarts it when the card is chosen again. Both calls — `audio.stop_capture(..)` on the lost path and `audio.restart_capture(..)` in `switch_audio` in `cli_interface/src/capture_loop.rs` — can be deleted today and every test stays green.
- **A11**: `render_error_overlay` in `windowing/src/overlay.rs` paints its own full-screen dim (`Color32::from_black_alpha(128)`) over a picture that is already dimmed by `picture_stopped` (NOT_LIVE_DIM at full alpha while stopped). At every unplug the monitor disconnects a few seconds later and the picture darkens twice, then lightens again when the message expires. The dim of a dropped network source was the point of the change; doubling it is not wanted.
- **A14a**: the loop test `a_lost_card_chosen_again_while_away_fails_and_later_works` does not check that the claim file is free again after the failed open, unlike the neighbouring lost-card tests.

Frozen intent of T5e stays: the last picture of a lost card stays dimmed until a new picture arrives; choosing the card again restarts its sound only from the card's own sound device and stays silent when that device is not found.

## Change

### 1. V1 — tests that see the sound stop and restart

No production behaviour changes; only test seams are added.

- `core_pipeline/Cargo.toml`: new feature `test-support = []` with a comment that only tests of other crates use it.
- `cli_interface/Cargo.toml`: under `[dev-dependencies]` only, `core_pipeline = { path = "../core_pipeline", features = ["test-support"] }`. Never in `[dependencies]` or any feature.
- `core_pipeline/src/audio.rs`, on `AudioPipeline`, both behind `#[cfg(feature = "test-support")]`:
  - `pub fn add_test_capture(&mut self, name: &str, active: bool)` — registers (or replaces) a capture with no input device name that holds a stream which does nothing, with its active flag set as given.
  - `pub fn has_capture_stream(&self, name: &str) -> bool`.
  - The do-nothing stream is a small private struct implementing `RunningStream`, behind the same cfg. Neither function touches a sound device.
- `cli_interface/src/test_support.rs`: `TestLoop` keeps its pipeline in a field `audio` (behind `#[cfg(feature = "audio")]`), a clone of the `Arc` it already passes to the thread.
- `cli_interface/src/loop_tests.rs`, inside `mod cards`, two new tests behind `#[cfg(feature = "audio")]`, using the helpers already there (`CardPath`, `start`, `wait`, `wait_lost`, `calls`, `script()`):
  - **(a)** a card gives pictures; `add_test_capture(<device name>, true)`; the card is lost (`Video::Broken(11)`); after `wait_lost` wait until `has_capture_stream` is false. Today this fails: nothing removes the capture.
  - **(b)** after a card was lost, `add_test_capture(<name>, false)` puts a dead stream there; the path is plugged in again and the card is chosen again, as in `a_lost_card_can_be_chosen_again_when_it_is_back`; wait until `has_capture_stream` is false. The restart closes the dead stream before it looks for a device, and stops there because no device is named. Today this fails: nothing restarts.
  - Care: `script()` takes a lock that is not re-entrant; never call it twice in one statement.
- Proof: each production call (`stop_capture` on the lost path, `restart_capture` in `switch_audio`) is removed for a moment, its test fails, the call is put back.

### 2. A11 — no second dim over the stopped picture

- `windowing/src/overlay.rs`, `render_error_overlay`: while `self.picture_stopped` is true, do not paint the full-screen `Color32::from_black_alpha(128)`. The red border and the text rule stay exactly as they are.
- New test beside `picture_stopped_dim_is_not_doubled_by_the_network_dim`: with an error state of a disconnected device and a stopped picture there is exactly one full-screen dim of any strength, and the red border is still there; without the stopped picture the error's own dim is still painted. The first assertion fails before the fix.

### 3. A14a — the claim is free after the failed open

- `cli_interface/src/loop_tests.rs`, in `a_lost_card_chosen_again_while_away_fails_and_later_works`, after the failed open has shown its message: assert that `device_manager::claims::try_claim(&path.path).is_ok()`; the claim is dropped again at once. Same pattern the neighbouring lost-card tests already use.

## Limits

- No `.unwrap()` in production code; no new crates; no `git push`, no `git stash`, no `cargo fmt`.
- The repository is public: no computer names, home folders, addresses or e-mail in this file or in commit messages.
- `Cargo.lock` must not change; if it does, it is reported.

## Verification

Commands run from the repository root with `CARGO_TARGET_DIR=target/host`, output to files under /tmp:

1. `cargo test --all --no-run`
2. `cargo test -p core_pipeline -- --test-threads=1`
3. `cargo test -p cli_interface -- --test-threads=1`
4. `cargo test -p windowing -- --test-threads=1`
5. `make native-check`

Real result lines are reported. The two new card tests are proven by temporarily removing each production call they cover and seeing the test fail.

## Implementation Notes

The invocation pinned the change item by item; no design work was added. Decisions and files touched:

- **V1**: `core_pipeline/Cargo.toml` gains feature `test-support = []` (commented: only tests of other crates use it). `cli_interface/Cargo.toml` gains `core_pipeline = { path = "../core_pipeline", features = ["test-support"] }` under `[dev-dependencies]` only. `core_pipeline/src/audio.rs` gains, behind `#[cfg(feature = "test-support")]`: private `TestCaptureStream` (implements `RunningStream`, `pause` does nothing, dropping closes it), `AudioPipeline::add_test_capture(&mut self, name: &str, active: bool)` (registers or replaces a capture with no input device name holding the do-nothing stream, active flag as given) and `AudioPipeline::has_capture_stream(&self, name: &str) -> bool`. Neither touches a sound device. `cli_interface/src/test_support.rs`: `TestLoop` keeps the pipeline it passes to the thread in a new `audio` field (`#[cfg(feature = "audio")]`, an `Arc` clone). `cli_interface/src/loop_tests.rs`, `mod cards`, two tests behind `#[cfg(feature = "audio")]`: `a_lost_card_stops_the_cards_sound` (register a live test capture, lose the card, the stream must be gone) and `a_lost_card_chosen_again_restarts_its_sound` (after the loss register a dead stream, choose the card again, the restart must close it and stop because no device is named). The second uses `wait_lost`, not just `wait_problem`: the loop's `stop_capture` runs before the lost message is even sent, and `wait_lost` guarantees the loop has finished with the lost card before the dead stream is registered, so no race between the two. No production code changed for V1 — `cli_interface/src/capture_loop.rs` has no diff.
- **Proof (required by the invocation)**: removing `audio.stop_capture(&device.name)` from the lost path makes `a_lost_card_stops_the_cards_sound` fail ("never happened: the card's sound to stop", exit 101); removing `audio.restart_capture(name)` from `switch_audio` makes `a_lost_card_chosen_again_restarts_its_sound` fail ("never happened: the restart to close the dead stream", exit 101). Both calls restored; all 13 `loop_tests::cards` tests pass afterwards.
- **A11**: `windowing/src/overlay.rs`, `render_error_overlay`: the full-screen `Color32::from_black_alpha(128)` is painted only while `!self.picture_stopped`; the red border and the text rule are untouched. New test `the_error_dim_is_not_painted_over_a_stopped_picture` with helper `error_dims_and_border` (counts filled rectangles covering the whole 1920x1080 viewport — any fill alpha — and finds the red border as the only `COLOR_ERROR` stroke). First assertion fails before the fix (two dims), passes after (one); the second half checks the error's own dim is still painted without a stopped picture.
- **A14a**: `cli_interface/src/loop_tests.rs`, `a_lost_card_chosen_again_while_away_fails_and_later_works`: after the failed open has shown its message, asserts `device_manager::claims::try_claim(&path.path).is_ok()` ("the lock is freed after the failed open"), the claim dropped again at once — the pattern the neighbouring lost-card tests use.
- Surprises: none. `Cargo.lock` unchanged (the dev-dependency edge adds no packages). `egui::Vec2` has no `PartialOrd`, so the viewport-cover check compares components; noted in the helper.

## Auto Run Result

Status: built

Three findings of the T5e review fixed; no production behaviour changes beyond the A11 dim fix.

Files changed:

- `core_pipeline/Cargo.toml` — new `test-support = []` feature, commented as tests-of-other-crates only.
- `cli_interface/Cargo.toml` — `core_pipeline` with `test-support` under `[dev-dependencies]`.
- `core_pipeline/src/audio.rs` — `TestCaptureStream`, `AudioPipeline::add_test_capture`, `AudioPipeline::has_capture_stream`, all behind `#[cfg(feature = "test-support")]`.
- `cli_interface/src/test_support.rs` — `TestLoop.audio` field, a clone of the `Arc` passed to the thread.
- `cli_interface/src/loop_tests.rs` — two new card tests (V1) and the claim assertion in `a_lost_card_chosen_again_while_away_fails_and_later_works` (A14a).
- `windowing/src/overlay.rs` — `render_error_overlay` skips its full-screen dim while the picture is stopped (A11); new test and helper.
- `_bmad-output/plan-t5e-task-7-review-fixes.md` — this plan.

Review: none, no lenses launched (pinned by the invocation).

Verification performed (`CARGO_TARGET_DIR=target/host`, outputs under /tmp):

- `cargo test --all --no-run` — exit 0 (`/tmp/t5e7-no-run.txt`).
- `cargo test -p core_pipeline -- --test-threads=1` — 107 passed, 1 passed; 0 failed (`/tmp/t5e7-core-pipeline.txt`).
- `cargo test -p cli_interface -- --test-threads=1` — 146 passed, 2 passed, 3 passed; 0 failed (`/tmp/t5e7-cli-interface.txt`).
- `cargo test -p windowing -- --test-threads=1` — 876, 7, 4, 7, 22 passed, 1 passed; 0 failed (`/tmp/t5e7-windowing.txt`).
- `make native-check` — exit 0 (`/tmp/t5e7-native-check.txt`).
- Item-1 proof: each production call removed in turn, its test failed, call restored (`/tmp/t5e7-proof-a-fail.txt`, `/tmp/t5e7-proof-b-fail.txt`).
- `Cargo.lock` unchanged.

Residual risks: none known. The `test-support` seam is test-only; if a normal dependency ever enables it, the two functions become part of the public API surface of `core_pipeline` — the feature's comment warns against it.