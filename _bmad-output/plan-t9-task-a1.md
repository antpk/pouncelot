---
title: 'T9 task A1: sound_lookup.rs — the USB sound card lookup'
type: task-plan
parent: _bmad-output/plan-t9-sound-player.md
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: '966094d'
route: oneshot
review: none
review_source: pinned
lenses_ran: []
followup_review_recommended: false
matrix_rows: [N6, N7, N14]
---

# Task A1 — `core_pipeline/src/sound_lookup.rs`

Matrix rows N6 (not on USB), N7 (no sound card yet), N14 (unit tests on a fake sysfs).

## Files

- `crates/core_pipeline/src/sound_lookup.rs` (new) — `UsbSound` enum and `usb_sound_card(sys_class, video_path)`, behind `#[cfg(feature = "audio")]`.
- `crates/core_pipeline/src/lib.rs` — declare the module next to `pub mod audio;`.
- `crates/core_pipeline/Cargo.toml` — `tempfile = "3"` under `[dev-dependencies]` (tests only).
- `Cargo.lock` — core_pipeline's dev-dependency edge; committed with the change.

## Behaviour (from the plan's task text)

- `UsbSound`: `NotOnUsb`, `NoSoundCardYet`, `Name(String)`.
- Resolve `video_path` (may be a `/dev/v4l/by-id/` link); file name must be `video` + digits, else `NotOnUsb`. Unresolvable (card away): `NoSoundCardYet`.
- Canonicalize `<sys_class>/video4linux/videoN/device` → USB interface folder; parent = USB device folder. On USB only when the interface folder name contains `:` AND the parent holds `idVendor` (PCI folder names contain `:` too but lack `idVendor`). Otherwise `NotOnUsb`. Unresolvable `device` link: `NoSoundCardYet`.
- Walk `<sys_class>/sound/cardN` in ascending number order; canonicalize `cardN/device`, take parent, compare with the video node's USB device folder. Match: read `cardN/id`, trim; non-empty → `Name("plughw:CARD=<id>,DEV=0")`. Unreadable/empty id: skip.
- No match: `NoSoundCardYet`.

## Tests (row N14; unix symlinks, fake sysfs in a tempfile)

1. Not on USB: PCI-style folder `0000:01:00.0` without `idVendor` → `NotOnUsb` (N6).
2. File name not `video` + digits → `NotOnUsb`.
3. On USB, no sound card → `NoSoundCardYet` (N7).
4. Sound card on another interface (`1-4:1.2`) of the same device → `Name("plughw:CARD=…,DEV=0")`; same through a by-id style symlink (N14).
5. Sound card on another USB device → no match; also when the port name is a prefix (`1-4` vs `1-4.1`) (N14).
6. Two cards on two ports: the one on the video's device is chosen.
7. `card10` and `card2` on the same device: `card2` wins (ascending numeric order).
8. Empty `id` file: that card is skipped; the next matching card with an id wins.
9. Video node missing → `NoSoundCardYet`.
10. `video4linux` entry missing (device link unresolvable) → `NoSoundCardYet`.

## Verification

- Filtered: container helper, `cargo test --locked -p core_pipeline --lib sound_lookup -- --test-threads=1`.
- Full: the container helper's full-test script (all five groups) before committing.
- `cargo clippy --locked -p core_pipeline --all-targets --all-features` (container): no error, no new warning on my lines.
- `cargo check --locked -p cli_interface --no-default-features` (container).

## Implementation Notes

- Tests first: with the stub in place, 6 of 11 tests failed (the ones expecting `NotOnUsb` or `Name`); after the implementation all 11 pass. No sleeps, no timing, no real devices.
- The test module is behind `#[cfg(all(test, unix))]` because it builds real symlinks (`std::os::unix::fs::symlink`).
- The same-model test first gave both cards the same id, which made "the right one is chosen" unobservable (every match returns the same name); fixed to distinguishable ids (`CaptureCard1`/`CaptureCard2`), with a comment explaining why.
- Two clippy `needless_borrows_for_generic_args` warnings on the test's `symlink(&relative_to(..))` calls were removed; clippy over `core_pipeline --all-targets --all-features` now has no error and nothing on the new lines (the crate's warning backlog is untouched).
- `Cargo.lock` gained one line: `tempfile` in core_pipeline's dependency list (dev-dependency edge). Cargo wrote it from the locked 3.27.0 already in the registry cache; committed.
- `cargo check --locked -p cli_interface --no-default-features` passes; the module is entirely behind the `audio` feature, so nothing changes without it.
- Nothing calls `usb_sound_card` yet — the lookup is wired into the restart path in task A2.
- Full test run before committing: all five groups exit 0 (core 118 passed, including the 11 new ones).

## Auto Run Result

Status: built

`usb_sound_card(sys_class, video_path)` in the new `crates/core_pipeline/src/sound_lookup.rs` finds the sound card on the video node's own USB device by comparing canonical sysfs device folders, and answers `NotOnUsb`, `NoSoundCardYet` or `Name("plughw:CARD=<id>,DEV=0")`. Nothing calls it yet; task A2 wires it into the restart path.

Files changed:
- `crates/core_pipeline/src/sound_lookup.rs` (new, 417 lines) — the lookup, its helpers, and 11 unit tests on a fake sysfs with real symlinks.
- `crates/core_pipeline/src/lib.rs` — declares the module behind `#[cfg(feature = "audio")]`.
- `crates/core_pipeline/Cargo.toml` — `tempfile = "3"` dev-dependency (tests only).
- `Cargo.lock` — the one dev-dependency edge.
- `_bmad-output/plan-t9-task-a1.md` — this task plan.

Review: none, no lenses launched.

Verification:
- Tests first: stub failed 6 of 11 (the `NotOnUsb`/`Name` expectations); after implementation all 11 pass, single-threaded, no timing or real devices.
- Filtered run: `cargo test --locked -p core_pipeline --lib sound_lookup -- --test-threads=1` — 11 passed.
- Full run (container helper's test script, five groups): all exit 0; core group 118 passed, 0 failed — the matrix rows N6, N7, N14 are each covered by tests that ran and passed.
- `cargo clippy --locked -p core_pipeline --all-targets --all-features`: no error, nothing on the new lines (two needless-borrow warnings found and fixed).
- `cargo check --locked -p cli_interface --no-default-features`: passes.

Residual risks:
- The lookup is untested against a real sysfs tree; its shapes (interface folder names, `idVendor`, relative `device` links) come from the task text and are covered by the fake-sysfs tests only. First real-device check belongs to the retry path (tasks A2/A4).
- A sound card whose `id` file is unreadable for permission reasons is skipped like an empty one; no test covers that (simulating it portably is not reliable).
