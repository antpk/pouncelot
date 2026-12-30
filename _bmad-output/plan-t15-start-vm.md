---
title: 'A "Start VM" button for a stopped Incus VM'
type: feature
ticket: ''
created: '2026-12-30'
status: built
baseline_revision: '6d57f1ba'
route: full
route_source: auto
risk: high
review: thorough
review_source: pinned
lenses_ran: [blind-hunter, edge-case-hunter, verification-gap, intent-alignment]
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

Lenses: B blind hunter, E edge-case hunter, A intent alignment, V verification gap (all four on Helium). "patch" rows are fixed on the branch.

| Id | Finding | Verdict | Route | Evidence |
|---|---|---|---|---|
| B1 | A click during `open()` leaves a wake token that cuts the failure hold short | medium | patch | `continue` left the token in the channel; drained when the click is taken |
| B2 | A start that succeeded may be followed by one more "stopped" answer | maybe-false | reject | Incus ends the operation after the VM process runs; a second click would get "already running", which counts as success. On the list for the real test |
| B3 | A start dropped on a full channel logs "RetrySource dropped" | low | patch | own log line; the button stays, another click asks again |
| B4 | Starts are applied after the batch's switches and lost on a restart of the source | low | reject | the driver sends only for the VM it waits on; a lost start is the safe direction |
| B5 | A feed switch leaves the old button until the new status arrives | low | reject | a click then reaches the new driver, which ignores another VM's name |
| B6 | The 0.5 s delay is not restarted on a new problem text or layout | low | reject | a new problem only follows "Starting…", which has no button, so the delay restarts |
| B7 | Double click, click that raises the window, unarmed Ctrl+Enter swallowed | low | patch | double click: false, a second ask finds "Starting". Raising click: a click on a button is a click, as for Quit. Swallowed key: patched |
| B8 | Corner button drawn while an error, "No sources" or a list is up | low | reject | the pill was already drawn there; a click or key does nothing with a list or settings open |
| B9 | The settings file is read again at the click; local config errors read as server answers | low | reject | same read as every console opening; needs the file to change between two polls |
| B10 | PUT outside the time limit; sync answer, 401 inside an operation, 502 | low | reject | the PUT has the request limit (10 s); a state change is always an operation; the rest ends as "could not start" with the button back |
| B11 | Single quotes, unmatched quote, harmless words with "/" in the reason | low | reject | screen only, never logged; hiding too much is the safe direction |
| B12 | A dropped source's thread polls up to 90 s | low | reject | read-only requests on a detached thread; the answer changes nothing |
| B13 | Button looks enabled before it is armed; may leave a short window | low | reject | look approved by the owner; added a picture case with a 120-character reason: fits in all four sizes |
| B14 | Failed start logs the waiting line twice | low | reject | one extra line after a failure |
| B15 | Fake server does not check body or query; missing tests | false / low | patch | the body is asserted through `puts()`; missing tests added (see V) |
| E1 | Stale wake token | medium | patch | same as B1 |
| E2 | Source dropped between taking the click and sending | low | patch | `wake` checked under the same lock |
| E3 | Click during `open()` that finds the VM paused or in use still starts it | medium | patch | kept only when the VM is still stopped; test added |
| E4 | No cancellation of a running start | low | reject | as B12 |
| E5 | `request_start` after drop sets "Starting" | low | patch | ignored when `wake` is gone |
| E6 | A click can land after the thread ended for good | low | patch | the status is cleared at the end |
| E7 | Waiting line logged twice | low | reject | as B14 |
| E8 | PUT can run past a shorter limit | low | reject | only tests pass a shorter limit |
| E9 | Operation id "." or ".." reads as "not found" | low | reject | needs a hostile server; the request is not sent |
| E10 | Status codes 104, 108, 112 treated wrongly | false | reject | 112 is an instance state, not an operation's; cancelling is followed by a final code of 400 or above |
| E11 | Certificate or config errors offer the button again | low | reject | the next poll ends the source with its own text |
| E12 | Single-quoted path with spaces partly shown | low | reject | as B11 |
| E13 | Missing remote reads as "VM not found" | low | reject | as B9 |
| E14 | A start during the reconnect wait cuts it short | false | reject | reconnecting shows no button; a waiting Incus source never ends its stream |
| E15 | Button armed at once when it comes back after control or settings | medium | patch | delay restarted on both; test added |
| E16 | Button above the pill may reach the top bar in a short window | low | reject | the bar's hints are matched before the button; long-reason pictures stay clear of the bar |
| E17 | Button beside the pill is taller than the pill | low | patch | the height handed to the pill above now includes it |
| E18 | Message box cat check ignores the button's width | false | reject | the button is far narrower than the smallest window |
| E19 | Status texts with a newline lose their cat | low | patch | wrapping applies only to the pill that may wrap |
| E20 | Unarmed Ctrl+Enter swallowed | low | patch | returns false |
| E21 | Claim: failure stays on screen | medium | patch | as B1 |
| E22 | Claim: armed after 0.5 s; pictures without the button unchanged | medium | patch | as E15 and E19 |
| A1 | Button under the text in the middle box, beside or above the pill | low | reject | agreed scope |
| A2 | Server address read at the click | low | reject | as B9 |
| A3 | A click right before a switch to a second source of the same VM starts it | low | reject | the same VM the user asked for |
| A4 | Thread lives on after drop | low | reject | as B12 |
| A5 | 403 inside an operation reads as "failed" | low | reject | Incus checks the right on the PUT itself |
| A6 | Middle box does not wrap; no hover; delay not animated | false / low | reject | it wraps (`wrap_width`, see long-reason pictures); look approved |
| A7 | "Starting…" until the next opening answers | low | reject | intended |
| A8 | Hotkey consumes unarmed presses | low | patch | as E20 |
| A9 | Seams are tested one by one, no window-to-server test | low | reject | each seam has its test; the real test with the owner covers the whole way |
| V1 | 404 on the wait untested | low | patch | fake mode `Forget` |
| V2 | Hiding during control untested | low | patch | test through `sync_top_bar` |
| V3 | Start texts untested | low | patch | test added |
| V4 | Reason kept off the log untested | low | patch | test added |
| V5 | Same-batch switch and start not exercised | low | patch | the test now sends the start right behind the switch |
| V6 | Click during `open()` and forgetting the reason untested | low | patch | two tests added |
| V7 | Hotkey consumes unarmed presses | low | patch | as E20 |
| V8 | No pictures for "not found" and "time limit" | low | patch | added |
| Q1 | (Qwen, on the fixed branch) Button drawn, though dead, while a list is open | low | patch | hidden while a list is open, and waits again when it closes; test added |
| Q2 | (Qwen) Ctrl+Enter used up when the channel is full | low | reject | needs a full command channel; the button stays and the next press asks again |

## Design Notes

- The start is sent by the Incus source's own opener thread. A dropped source takes its answer with it (R10) without epoch numbers.
- The status carries the VM's name `remote/project/instance`; the driver sends only if it is still waiting on that same VM, so a click that arrives after a switch does nothing (R10) and a second click finds "Starting" (R3).
- Incus: an already running instance fails the operation with "The instance is already running"; a second start waits on the first one's lock. The wait endpoint answers 200 with the still running operation when its timeout passes. Sources: `lxc/incus` `driver_common.go`, `operationlock.go`, `cmd/incusd/operations.go`.
- A start needs the `operator` role on the instance (`can_update_state`); a restricted certificate is limited to its projects.

## Verification

**Commands:**
- the `ci-local` commands in the build image, `check-windows`, `check-macos`, `scripts/check-source-kinds.sh`, build without `audio`, new tests 30 times
