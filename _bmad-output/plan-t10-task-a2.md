---
title: 'T10 task A2: connect playback channel signals to PlaybackSound'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: '8c8cb7b173096858d0f13e0a2d8a6566435cfb3e'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - '_bmad-output/plan-t10-spice-sound.md'
  - 'AGENTS.md'
warnings: []
deferred: []
---

<intent-contract>

## Intent

Task A2 of `_bmad-output/plan-t10-spice-sound.md` (rows F1, F2): connect a
`spice_client_glib::PlaybackChannel`'s signals to the `PlaybackSound`
translator built in task A1. This is the crate's unsafe boundary: the
`playback-data` signal has no generated safe binding, so its trampoline is
hand-written with `glib::signal::connect_raw`, and the volume notify reads a
raw pointer. Everything stays in one small file with the safety reasons
written down.

**Problem:** a SPICE playback channel exists but nothing routes its
`playback-start`, `playback-data`, `playback-stop`, volume and mute state
into `PlaybackSound`, so no sound can reach a sink (rows F1/F2 of the
initiative matrix).

**Approach:** a new `crates/spice_client/src/playback_signals.rs` with
`pub(crate) fn connect_playback(channel, sound: Rc<RefCell<PlaybackSound>>)`
that connects the four signals; every callback uses `try_borrow_mut()` and
returns with one debug line on failure. Tests on a real unconnected
`PlaybackChannel` GObject (as the cursor test in `session.rs`), covering
null/zero/negative data, start-data-stop and notify emissions.

</intent-contract>

## Implementation Notes

Oneshot route: the design is already fixed by the dispatch brief and the
frozen plan (`plan-t10-spice-sound.md`, task A2, rows F1/F2); this file only
records what the work does and how it is verified.

- New `crates/spice_client/src/playback_signals.rs` (~315 lines with tests),
  declared in `lib.rs` as `#[allow(unsafe_code)] mod playback_signals;`.
- `connect_playback(channel, sound: Rc<RefCell<PlaybackSound>>)` connects
  `playback-start`/`playback-stop` (generated safe bindings),
  `playback-data` (hand-written `unsafe extern "C"` trampoline via
  `glib::signal::connect_raw`, boxed `DataState` holding the `Rc`, freed by
  GLib's destroy notify), `notify::volume` (reads the `volume` pointer
  property through `glib::types::Pointer`, copies with `unsafe fn
  copy_volume(ptr: *const u16, count: u32) -> Vec<u16>`, null/count 0 give
  an empty vec, count capped at 255) and `notify::mute`. Volume and mute are
  also read once at connect time; safe on a fresh channel because the volume
  pointer is NULL until the server sends one.
- Every callback uses `try_borrow_mut()` and logs one debug line on failure;
  nothing that crosses into C can panic.
- Tests (3 new, all on the glib thread via the `on_thread` pattern from
  `session.rs`): F1 null pointer with size 0/-1/8 reaches nothing; F2
  start/data/stop deliver exactly Start, those bytes, Stop and
  `notify("volume")`/`notify("mute")` leave the sound unchanged;
  `copy_volume` null/0/two real values.
- `#[allow(dead_code)]` on `connect_playback` (task A3 uses it); the
  `#[allow(dead_code)]` in `playback_sound.rs` stays because `new`/`close`
  are still unused (warning verified).
- `moonlight_sys/` left untracked, not staged.

## Plan Change Log

None: the design came fixed from the dispatch brief; nothing had to change.

## Review Triage Log

None: review `none` on the oneshot route.

## Auto Run Result

Status: built

Summary: a new module connects a `PlaybackChannel`'s five signals
(`playback-start`, `playback-data`, `playback-stop`, `notify::volume`,
`notify::mute`) into an `Rc<RefCell<PlaybackSound>>` and reads volume and
mute once at connect time; `playback-data` and the volume pointer are the
crate's unsafe boundary, in this one file with the safety reasons written
down.

Files changed:
- `crates/spice_client/src/playback_signals.rs` (new): `connect_playback`,
  the `playback-data` trampoline, `copy_volume`, and the three tests.
- `crates/spice_client/src/lib.rs`: declare the module with
  `#[allow(unsafe_code)]`.
- `_bmad-output/plan-t10-task-a2.md` (new): this plan.

Review: none, no lenses launched.

Verification performed:
- `cargo test --locked -p spice_client --lib -- --test-threads=1` in the
  build image: 129 passed, 0 failed (126 before + 3 new). The 3 new tests
  were also run three times in a row: 3 passed each time.
- `cargo clippy --locked -p spice_client --all-targets`: exit 0; no warnings
  in `playback_signals.rs` or `playback_sound.rs` (the repo-wide clippy
  backlog in other files is untouched).
- The `#[allow(dead_code)]` in `playback_sound.rs` stays: removing it
  produced a dead-code warning for `new`/`close`, which task A3 uses.
- Committed locally on `feat/spice-sound`; not pushed.

Residual risks: the `playback-data` trampoline's safety argument (the
library keeps `data` valid for `size` bytes for the duration of the
emission) is reasoned from spice-gtk 0.43's `channel-playback.c`, not
exercised against a live server; a real-server end-to-end check belongs to
the initiative's integration task.

## Verification

**Commands:**
- `in-image.sh 'cargo test --locked -p spice_client --lib -- --test-threads=1'` -- expected: all spice_client lib tests pass (126 before, plus the new F1/F2 tests)
- `in-image.sh 'cargo clippy --locked -p spice_client --all-targets'` -- expected: no new warnings in the new code
- `cargo check --locked -p spice_client --no-default-features` only if the crate has that feature; otherwise skip

**Manual checks:** none (library glue, verified by tests on a real GObject without a server).

**Results:** both commands pass; see Auto Run Result.