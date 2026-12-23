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
- **P1-REQ-04 — Private files:** The password file and GameStream key shall be readable only by the user, on every system. IF that cannot be ensured, THEN saving shall fail with a reason.
- **P1-REQ-05 — One settings folder:** On Windows and macOS all settings shall live in one folder. Linux paths shall not change.
- **P1-REQ-06 — Clean stop:** Closing the window shall shut down cleanly on every system; SIGINT and SIGTERM keep working on Unix.
- **P1-REQ-07 — Kept working:** The Windows check shall run on every pull request, if the owner agrees (D4).

## Design

- **Claims:** replace `libc::flock` with `std::fs::File::try_lock` (stable since Rust 1.89). On Linux std uses `flock` with the same flags, so locks stay compatible with older copies; a test must prove that against a raw `flock`. Windows locks are mandatory: another process cannot read a locked file, so the holder's pid may be unreadable there. `ClaimError::Busy { pid: None }` already covers that. Folder off Unix: `dirs::data_local_dir()/pouncelot/claims`.
- **Private files on Windows:** files under the user's profile inherit access for that user, SYSTEM and administrators. That is the same protection Linux gives in practice (root can read there too). On Windows the settings folder must therefore be inside the profile; an override pointing elsewhere is refused for the password file.
- **V4L2:** the neutral types (`TargetSpec`, `V4l2Controls`, `SupportedFormat`, `flatten_modes` and what they need) move to a new `capture_types.rs` and are re-exported from `v4l2_capture`, so Linux callers do not change. `v4l2_capture` is compiled on Linux only. Elsewhere `new_v4l2_with_config`, `new_auto` and the mode query return an error.
- **Settings carry-over** (`carry_over_settings`) exists for Project X users, who are all on Linux. Elsewhere it does nothing, which also removes the pid check there.
- **Signals:** the signal thread is `cfg(unix)`. Windows closes through the window; Ctrl+C in a console ends the program at once, which is acceptable.
- **Tests** that need Unix (symlinks, modes) get `cfg(unix)`. They are never deleted or weakened.

## Done when

- `make check-windows` passes, `make native-test` passes with no test removed, and the Linux dependency tree is unchanged except for `windowing`'s unused `glib`.

## Boundaries

- Non-goal: running on Windows or macOS (epics 2 and 3).
- Non-goal: `cargo fmt`, clean-ups, or a platform layer.
