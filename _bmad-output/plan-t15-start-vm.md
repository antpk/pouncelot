---
title: 'A "Start VM" button for a stopped Incus VM'
type: feature
ticket: ''
created: '2026-12-30'
status: in-progress
baseline_revision: '6d57f1ba'
route: full
route_source: auto
risk: high
review: ''
review_source: ''
lenses_ran: []
review_loop_iteration: 0
context: ['AGENTS.md']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** A stopped Incus VM only says "VM is stopped"; it has to be started somewhere else.

**Approach:** A "Start VM" button beside that message sends one start request for that VM. Success signal: one click starts the VM and the picture follows without a long wait.

## Boundaries & Constraints

**Always:** A start is sent only for a click or Ctrl+Enter on a drawn button. One click, one request, for exactly the remote, project and instance of the source on screen. The request runs off the window thread. Linux, Windows and macOS alike.

**Never:** Automatic start (start-up, source pick, reconnect). A stop, restart, resume or any other change on the server. A button while the source is controlled or for a paused VM. CH9329 code. A contact with a real Incus server.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| R1 | Stopped | no click | message and button; no change request | none |
| R2 | Click | button shown | one PUT start; "Starting…", no button; then the picture | none |
| R3 | Second click | while starting | nothing sent | none |
| R4 | Already running or starting | server says so | treated as started | not an error |
| R5 | Not allowed | 403 / restricted certificate | "This Incus login may not start VMs" | no button |
| R6 | Gone | 404 | "VM not found" | no button |
| R7 | Failed | operation failed | "Could not start the VM: <short reason without paths>" | button back; reason not logged |
| R8 | Server gone | before or during | "The server did not answer while the VM was starting" | button back |
| R9 | Too slow | not done in 90 s | "The VM has not started yet" | button back |
| R10 | Stale | source switched, removed or settings changed | answer has no effect | none |

</frozen-after-approval>

## Code Map

- `crates/incus_client/src/api.rs` -- `Server::request` (bounded call), `url_for`; add `start_vm` and `StartError`
- `crates/incus_client/tests/fake_incus/mod.rs` -- fake server; add the state and operation-wait routes
- `crates/cli_interface/src/feeds/incus_feed.rs` -- `IncusProvider`, `Opener::run` (the only thread that may send the start), `IncusHandle`
- `crates/cli_interface/src/feeds/spice_feed.rs` -- `start_incus` builds the closures; `SpiceDriver::on_idle` publishes the handle's status
- `crates/cli_interface/src/feeds/source_driver.rs`, `capture_loop.rs` -- driver hook and command drain
- `crates/windowing/src/menus/network_status.rs`, `overlay.rs` -- statuses and drawing; `BarHits` carries button rects
- `crates/windowing/src/window/window.rs` -- `handle_bar_click`, `handle_keyboard_input`
- `crates/windowing/src/settings/live_apply.rs` -- `CaptureCommand`

## Tasks & Acceptance

**Execution:**
- [x] `incus_client/src/api.rs` -- `start_vm(project, instance)`: one `PUT /1.0/instances/<name>/state` `{"action":"start"}`, then `GET /1.0/operations/<id>/wait?timeout=5` until final or 90 s
- [x] `windowing` statuses -- `VmStartable { vm, problem }` and `VmStarting`; `StartProblem`
- [x] `cli_interface` feeds -- handle `request_start(vm)`; the opener sends it, keeps a failure on screen, asks again at once after success
- [x] `CaptureCommand::StartVm { vm }` -- window to driver
- [x] `windowing` overlay and window -- button in the box and by the pill, click, Ctrl+Enter, armed after 0.5 s
- [x] tests (fake server, loop, overlay pictures), README, `docs/configuration.md`

**Acceptance Criteria:**
- WHEN nobody clicks, the fake server shall receive no PUT.
- WHEN the button is clicked twice, the fake server shall receive one PUT with the source's project and instance.
- WHEN no button is offered, a drawn overlay shall be the same as before this change.

## Implementation Notes

- Planned from the owner's agreed scope as relayed by the hub thread, which asked for a build without a separate approval stop. Code map drafted by Qwen (medium), checked against the code.
- The overlay had no button on any status page, so the pattern is the top bar's: the drawing returns a rect, the window tests the click.

- Added after approval, from the owner through the hub: a "Resume VM" button follows as T15b. The request code holds the actions in a closed `StateAction` list, so a second one cannot open the way to any other change.
- Built by the thread's own agent (Sonnet), directly.
- Pictures without a button are unchanged: 128 older pictures compared with the baseline; the only differences are the moving spinner and hold progress bar.

## Plan Change Log

## Review Triage Log

## Design Notes

- The start is sent by the Incus source's own opener thread. A dropped source takes its answer with it (R10) without epoch numbers.
- The status carries the VM's name `remote/project/instance`; the driver sends only if it is still waiting on that same VM, so a click that arrives after a switch does nothing (R10) and a second click finds "Starting" (R3).
- Incus: an already running instance fails the operation with "The instance is already running"; a second start waits on the first one's lock. The wait endpoint answers 200 with the still running operation when its timeout passes. Sources: `lxc/incus` `driver_common.go`, `operationlock.go`, `cmd/incusd/operations.go`.
- A start needs the `operator` role on the instance (`can_update_state`); a restricted certificate is limited to its projects.

## Verification

**Commands:**
- the `ci-local` commands in the build image, `check-windows`, `check-macos`, `scripts/check-source-kinds.sh`, build without `audio`, new tests 30 times
