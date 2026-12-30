---
title: 'A "Resume VM" button for a paused Incus VM'
type: feature
ticket: ''
created: '2026-12-30'
status: built
baseline_revision: '519092c6'
route: full
route_source: auto
risk: high
review: thorough
review_source: pinned
lenses_ran: [blind-hunter, edge-case-hunter, verification-gap, intent-alignment]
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
- Built by the thread's own agent (Sonnet), directly.
- Pictures: all 192 from before the change are unchanged, except 19 with a moving spinner or progress bar, which also differ between two runs of the old code. 64 new "resume" pictures.
- Incus source (`main`): `cmd/incusd/instance_state.go` maps `unfreeze` to `Instance.Unfreeze`; for a VM (`driver_qemu.go`) that is QMP `cont`, which succeeds on a running VM and cannot reach a stopped one (no monitor). The right needed is that of the start.

## Plan Change Log

## Review Triage Log

Lenses: B blind hunter (BMad's adversarial lens), E edge-case hunter, V verification gap, A intent alignment, all on Helium. Verdicts: 0 high, 0 medium, the rest low or false. "patch" rows are fixed on the branch.

| Id | Finding | Verdict | Route | Evidence |
|---|---|---|---|---|
| B1 | "already running" and "busy running a start" count as done for a resume too | low | reject | Incus answers neither to `unfreeze` (no operation lock, QMP `cont`); either would only make the source look again |
| B2 | A start is sent for transitional and unknown status codes | false | patch | a VM reports only stopped, running, ready, frozen or error (`statusCode()`); tightened to 102 and 112 anyway, as it costs nothing |
| B3 | The PUT is not inside the overall time limit | low | reject | it has the request limit of 10 s; only tests pass a shorter limit |
| B4 | An error on the state read that says "already running" reads as a protocol error | false | reject | reading an instance never answers that |
| B5 | The state read does not check `type: sync` | low | reject | pinned server; a missing state code already sends nothing |
| B6 | "Resuming…" stays while the console opens after nothing was sent | low | reject | a moment, as after a success |
| B7 | A start error string counted as done is locked in by a test | low | reject | as B1 |
| B8 | Path, reason and time-limit tests only run a start | low | reject | the code has no branch on the action there |
| B9 | The fake server ignores the request body | false | reject | the tests assert the body through `puts()` |
| B10 | No second click after a refused resume; no test for a VM already running | low | patch | both added |
| B11 | Window tests only use "Start VM"; no overlap check for the wider label | low | reject | no branch on the action but the label, covered by the new-label test; long-reason pictures looked at, no overlap |
| B12 | Comments and test names still say only "start" | low | patch | reworded |
| B13 | Docs promise too much for a changed state | false | reject | with B2 the sentence holds; the gap between read and send is covered by Incus (E6) |
| E1 | As B2 | false | patch | as B2 |
| E2 | As B4 | false | reject | as B4 |
| E3 | As B3 | low | reject | as B3 |
| E4 | As B1 | low | reject | as B1 |
| E5 | As B6 | low | reject | as B6 |
| E6 | The VM changes between the read and the PUT | low | reject | needs a change within milliseconds; `unfreeze` cannot reach a stopped VM, and Incus answers a start of a paused one with "already running" and leaves it paused (`isStartableStatusCode`) |
| E7 | A dropped click leaves a wake that skips one wait | low | reject | one extra console request |
| E8 | The fake server does not decode the query | false | reject | test names need no encoding |
| E9 | As B2 | false | patch | as B2 |
| V1 | The button's label is asserted nowhere | low | patch | asserted |
| V2 | As B1 | low | reject | as B1 |
| A1 | A `GET` before the `PUT`, so two requests | low | reject | one change; the read is what "nothing is sent if the state changed" needs |
| A2 | The button's rectangle does not carry the action | low | reject | a new offer starts the 0.5 s delay again |
| A3 | Tested layer by layer, not click to server in one test | low | reject | as T15; the real test covers the whole way |
| Q1 | (Qwen, on the fixed branch; adversarial, edge-case and verification-gap lens files) The PUT is not inside the overall time limit | low | reject | as B3 |
| Q2 | (Qwen) Started elsewhere between the read and the PUT could show a failure | false | reject | `cont` succeeds on a running VM |
| Q3 | (Qwen) A failure stays up to 10 s after the VM changed elsewhere | low | reject | as for the start; a click in that time reads the state first, sends nothing and shows the new state |
| Q4 | (Qwen) A click taken by the idle branch of the capture thread is dropped | low | reject | no source, so no button; nothing is sent |
| Q5 | (Qwen) No one test from click to request; the fake server has no state of its own | low | reject | as A3 and B9 |

## Design Notes

- The check before sending is in `incus_client`, next to the PUT, so that no caller can skip it. A start is sent only for a stopped (102) VM or one in error (112), a resume only for a frozen one (110). A skipped request counts as done: the source asks for the console at once and shows what it finds.
- `VmStopped` and `VmPaused` without a VM name stay as the statuses of a session that just ended: no button, as before.

## Verification

**Commands:**
- the `ci-local` commands in the build image, `check-windows`, `check-macos`, `scripts/check-source-kinds.sh`, build without `audio`, new tests 30 times
