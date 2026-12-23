---
type: epic
title: "Portable Code"
parent: initiative-windows-macos
covers: [R1, R6]
sources: [_bmad-output/initiative-windows-macos/research-platform-readiness.md]
after: []
risk: medium
---

# Portable Code

## Outcome

`make check-windows` compiles every crate, tests included, for Windows from this workstation, and Linux behaves as before.

## Requirements

- **P1-REQ-01 — Windows check:** One command shall compile and link the workspace and its tests for Windows, without changing the workstation.
- **P1-REQ-02 — V4L2 only on Linux:** V4L2 code shall be compiled only on Linux. WHEN a capture card source is selected elsewhere, the overlay shall say that capture cards do not work on this system yet.
- **P1-REQ-03 — Device claims:** Two copies of Pouncelot shall not open the same device, on every system. On Linux, old and new copies shall still see each other's locks.
- **P1-REQ-04 — Private files:** The password file and GameStream key shall be readable only by the user. IF that cannot be ensured on this system yet, THEN saving and loading shall fail with a reason.
- **P1-REQ-05 — One settings folder:** On Windows and macOS all settings shall live in one folder. Linux paths shall not change.
- **P1-REQ-06 — Clean stop:** Closing the window shall shut down cleanly on every system; SIGINT and SIGTERM keep working on Unix.
- **P1-REQ-08 — Say what is missing:** Password stores, Incus and capture cards that do not work on this system yet shall each say so, without retrying for ever.
- **P1-REQ-07 — Kept working:** The Windows check shall run on every pull request, if the owner agrees (D4).

## Design

- **Claims:** replace `libc::flock` with `std::fs::File::try_lock` (stable since Rust 1.89). On Linux std uses `flock` with the same flags, so locks stay compatible with older copies; a test must prove that against a raw `flock`. Windows locks are mandatory: another process cannot read a locked file, so the holder's pid may be unreadable there. `ClaimError::Busy { pid: None }` already covers that. The read-only probe keeps its read-only handle. Off Linux the folder is `claims` inside the settings folder, and lock names hex-encode every byte outside `A-Z a-z 0-9 - . _` and get the prefix `dev-` (so `COM3` is not a reserved name). Linux folder and names stay byte-identical.
- **Private files:** one new file, `device_manager/src/private_file.rs`, holds create-private, check-private and make-private-folder, moved from `secret_store.rs` and `identity.rs` as they are; `gamestream_client` gains a dependency on `device_manager`. Off Unix all of them return an error (fail closed). Story 2.10 writes the Windows version with an owner-only access list. Checking only the folder's location is not enough: a folder in the profile can have wider rights.
- **Settings folder off Linux:** a pure function takes the system, the base folders and the override, so all three systems are tested on Linux. `POUNCELOT_HOME` overrides the folder off Linux only; tests need it, because `XDG_CONFIG_HOME` does nothing there.
- **V4L2:** the neutral types (`TargetSpec`, `V4l2Controls`, `SupportedFormat`, `flatten_modes` and what they need) move to a new `capture_types.rs` and are re-exported from `v4l2_capture`, so Linux callers do not change. `v4l2_capture` is compiled on Linux only. `pixelformat_to_name` and the format constants it needs move too. Elsewhere `new_v4l2`, `new_v4l2_with_config`, `new_auto` and the mode query return the error; the benchmark's device probe is skipped.
- **Settings carry-over** (`carry_over_settings`) exists for Project X users, who are all on Linux. Elsewhere it does nothing, which also removes the pid check there.
- **Signals:** the signal thread is `cfg(unix)`. Windows closes through the window; Ctrl+C in a console ends the program at once, which is acceptable.
- **Tests** that need Unix (symlinks, modes) get `cfg(unix)`. They are never deleted or weakened.
- **Proof on Linux:** `make native-test` opens no real card and uses default features only. Stories that touch capture or start code also run `make ci-local`. The epic ends with an AppImage build and a real-card test for the owner's list.

## Done when

- `make check-windows` and `make ci-local` pass with no test removed, and the Linux dependency tree is unchanged except for `windowing`'s unused `glib`.
- An AppImage is built, and the owner has seen a capture card, a GameStream host and a restart work in it.

## Boundaries

- Non-goal: running on Windows or macOS (epics 2 and 3). **No test may run on Windows or macOS before stories 3 and 12 are done**: it could touch the user's real settings.
- Non-goal: `cargo fmt`, clean-ups, or a platform layer.
