---
title: 'A "Resume VM" button for a paused Incus VM'
type: feature
ticket: ''
created: '2026-12-30'
status: in-review
baseline_revision: '6dbe89d8f914c6b0f6dbd9cc6c148108d8f673f5'
route: full
route_source: auto
risk: high
review: thorough
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context: ['AGENTS.md', '_bmad-output/plan-t15-start-vm.md']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** A paused Incus VM only says "VM is paused"; it has to be resumed somewhere else.

**Approach:** A "Resume VM" button beside that message, sharing the code of "Start VM": one request, `unfreeze`, for the VM on screen. Success signal: one click resumes the VM and the picture follows without a long wait.

## Boundaries & Constraints

**Always:** A request is sent only for a click or Ctrl+Enter on a drawn button, never while controlling a source. One click, one request, for exactly the remote, project and instance on screen. The click carries the action its button showed; if the VM's state changed since, nothing is sent and the new state shows. "Resume" never starts a stopped VM and "Start" never resumes. The request runs off the window thread. Pictures without the new button stay byte for byte the same.

**Never:** Automatic resume. A pause or stop button. A second copy of the start's code. CH9329 code. A contact with a real Incus server.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| R1 | Paused | no click | "VM is paused" and button; no change request | none |
| R2 | Click | button shown | one PUT `unfreeze`; "Resuming…", no button; then the picture | none |
| R3 | Second click | while resuming | nothing sent | none |
| R4 | Already running | server says so, or the check before sending finds it | success | not an error |
| R5 | State changed | paused became stopped or running before the click was acted on | nothing sent; the new state shows | none |
| R6 | Label changed | button turns from Resume into Start under the pointer | takes no click for 0.5 s; a late "resume" click does nothing | none |
| R7 | Not allowed | 403 | "This Incus login may not resume VMs" | no button |
| R8 | Gone | 404 | "Could not resume: VM not found" | no button |
| R9 | Failed | operation failed | "Could not resume the VM: <short reason without paths>" | button back; reason not logged |
| R10 | Server gone | before or during | "The server did not answer while the VM was resuming" | button back |
| R11 | Too slow | not done in 90 s | "The VM has not resumed yet" | button back |
| R12 | Stale | source switched or removed | click and answer have no effect | none |

</frozen-after-approval>

## Code Map

- `crates/incus_client/src/api.rs` -- `StateAction` (closed list), `start_vm`, `StartError`, `start_answer`, `failed`
- `crates/incus_client/tests/fake_incus/mod.rs`, `tests/start.rs` -- fake server and request tests
- `crates/cli_interface/src/feeds/incus_feed.rs` -- `request_start`, `Opener::run` (only sender), `wait_words`
- `crates/cli_interface/src/feeds/{spice_feed,source_driver,capture_loop}.rs` -- closures, driver hook, command drain
- `crates/windowing/src/menus/{network_status,overlay}.rs` -- statuses, texts, button, arm delay
- `crates/windowing/src/window/window.rs`, `settings/live_apply.rs` -- click, Ctrl+Enter, `CaptureCommand`

`ApiError::Paused` (console says "frozen") is the only source of "VM is paused". Incus reports QEMU's `paused`, `suspended`, `save-vm` and migration states alike as Frozen.

## Tasks & Acceptance

**Execution:**
- [x] `incus_client/src/api.rs` -- `StateAction { Start, Unfreeze }` public; `start_vm` becomes `change_state(.., action)`; before the PUT, one `GET /1.0/instances/<name>`: send only if the state still calls for the action
- [x] `windowing` -- `VmAction { Start, Resume }`; statuses carry it; `VmActionable` for stopped and paused; texts; offer tracked as (VM, action)
- [x] `cli_interface` -- request and command carry the action; a click is dropped when the opening finds another state; a problem is kept only for its own action
- [x] tests (fake server, feed, window, pictures), README, `docs/configuration.md`

**Acceptance Criteria:**
- WHEN nobody clicks, the fake server shall receive no PUT.
- WHEN "Resume VM" is clicked twice, the fake server shall receive one PUT `{"action":"unfreeze"}` with the source's project and instance.
- WHEN the VM is no longer in the state the button showed, the fake server shall receive no PUT.

## Implementation Notes

- Planned from the scope the owner agreed to, as relayed by the hub thread; no separate approval stop, as for T15.
- Incus source (`main`): `cmd/incusd/instance_state.go` maps `unfreeze` to `Instance.Unfreeze`; for a VM (`driver_qemu.go`) that is QMP `cont`, which succeeds on a running VM and cannot reach a stopped one (no monitor). The right needed is that of the start.

## Plan Change Log

## Review Triage Log

## Design Notes

- The check before sending is in `incus_client`, next to the PUT, so that no caller can skip it. Start is skipped for a running (103, 113) or frozen (110) VM; resume is sent only for a frozen one (110). A skipped request counts as done: the source asks for the console at once and shows what it finds.
- `VmStopped` and `VmPaused` without a VM name stay as the statuses of a session that just ended: no button, as before.

## Verification

**Commands:**
- the `ci-local` commands in the build image, `check-windows`, `check-macos`, `scripts/check-source-kinds.sh`, build without `audio`, new tests 30 times
