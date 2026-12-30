---
title: 'A VM paused while it is watched'
type: bugfix
ticket: ''
created: '2026-12-30'
status: in-progress
baseline_revision: 'a1efc3b779ec5eefe93863f491b88ff4aa717369'
route: full
route_source: pinned
risk: high
review: thorough
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context: ['AGENTS.md', '_bmad-output/plan-t15b-resume-vm.md']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** A VM paused from outside while watched leaves a still picture: no message, no button, nothing reacts.

**Approach:** While an Incus source's picture stands still, read the VM's state now and then; if it is paused, end the session so that the existing waiting shows "VM is paused" and "Resume VM" over the last picture. Success signal: the message appears within seconds, and after a resume picture and control go on.

## Boundaries & Constraints

**Always:** A read only for the source on screen, only while no picture arrives, at most one per 5 s, off the window and capture threads, without a log line per read. A read that fails changes nothing on screen and makes reads rarer. Control ends and returns by the existing lost-connection rules. No key or button stays held in the VM. Linux, Windows and macOS alike.

**Never:** A change on the server without a click. Any change for plain SPICE, VNC, RDP or GameStream. CH9329 code. A contact with a real Incus server.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| P1 | Paused while watched | still picture | "VM is paused" and button over the last picture; no countdown | none |
| P2 | Resumed by button or elsewhere | waiting | picture returns; keys and buttons released first | none |
| P3 | Quiet desktop | running, no pictures | nothing on screen; one read per 5 s | none |
| P4 | Pictures arriving | | no reads | none |
| P5 | State not readable | server away, 403, odd answer | nothing changes; reads 5, 10, 20, 40, 60 s apart | not logged |
| P6 | VM stops | state stopped | ends as today | none |
| P7 | Control held | paused | control ends, pointer free; returns if back in time | none |
| P8 | Source switched during a read | | answer has no effect | none |
| P9 | Picture arrives during a read | resumed meanwhile | session kept | none |
| P10 | Paused again and again | | never counts as a short session | none |

</frozen-after-approval>

## Code Map

- `crates/incus_client/src/api.rs` -- `change_state_within` reads `status_code`; reuse for `vm_is_paused` (110)
- `crates/cli_interface/src/feeds/incus_feed.rs` -- `Opener::run` (thread goes on as the watcher), `IncusProvider` end of stream, `IncusHandle`
- `crates/cli_interface/src/feeds/spice_feed.rs` -- `start_incus` closures; `SpiceDriver::ended`
- `crates/cli_interface/src/feeds/{source_driver,capture_loop}.rs` -- `SessionEnd`, `end_session`
- `crates/remote_input/src/lib.rs` -- `InputSlot` held keys; a new connection releases them
- `crates/windowing/src/window/window.rs` -- `lose_control`, `poll_control_connection`: unchanged

## Tasks & Acceptance

**Execution:**
- [x] `incus_client` -- `vm_is_paused`
- [x] `incus_feed` -- watcher after the console is sent; `paused` ends the stream
- [x] `source_driver`, `capture_loop` -- a paused end opens the next session at once, without countdown
- [x] `remote_input`, `spice_feed` -- releases that may have been lost are sent again on the next connection
- [x] tests with the fake server and fake screen; `docs/configuration.md`

**Acceptance Criteria:**
- WHEN pictures arrive, the fake server shall receive no state read.
- WHEN the picture stands still and the VM runs, the screen shall not change.
- WHEN the VM is paused, the fake server shall receive no PUT without a click.

## Implementation Notes

- Planned from the scope the owner agreed to, as relayed by the hub thread; no separate approval stop, as for T15.
- Read from the sources (main branches): SPICE has no message about a paused machine; QEMU `ui/spice-core.c` does not even stop the display for `RUN_STATE_PAUSED`; Incus's console connection stays open and only refuses a new one (`instance_console.go`, "Instance is frozen"). So the state must be read.
- QEMU `ui/input.c` drops input while the machine does not run. A key released during the pause would stay down.

## Plan Change Log

## Review Triage Log

## Design Notes

- End the session rather than lay the message over it: the waiting, the button, the control rules (the input slot goes offline) and the release of held keys at the start of a connection all exist. Keeping the connection would need each of them a second time. The console is given up, so another viewer could take it after the resume.
- Incus says "Frozen" also for a moment during a snapshot with memory or a move; a read that falls into it reconnects once.

## Verification

**Commands:**
- the `ci-local` commands in the build image, `check-windows`, `check-macos`, `scripts/check-source-kinds.sh`, build without `audio`, new tests 30 times
