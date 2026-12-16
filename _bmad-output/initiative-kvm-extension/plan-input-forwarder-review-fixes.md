---
title: 'input_forwarder review fixes: remove config-write paths, harden frames, mouse mask, read_response, baud validation, mutex poisoning'
type: bugfix
ticket: ''
created: '2026-12-15'
status: in-progress
baseline_revision: '94265369a9193d6a35ad59a1e4d29fb7999d7a48'
route: 'oneshot'
route_source: 'pinned'
risk: 'medium'
review: 'none'
review_source: 'pinned'
lenses_ran: []
review_loop_iteration: 0
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

Apply the triaged findings of the three input_forwarder reviews (b1-review-opus/neon/qwen) as one
fix batch, scoped strictly to `input_forwarder/` (protocol.rs, worker.rs, error.rs, lib.rs).
Another agent is concurrently editing `windowing/`; this batch must not touch it.

**Problem:** The previous bugfix batch left eight review findings open in `input_forwarder`:
a transmittable factory-reset/config-write path (`Command::SetDefaultConfig`, `Worker::set_baud_rate`),
`Frame::new` still silently truncating >12-byte payloads in release builds, the GUI modifier key
misplaced in the 6-key array, `MAX_FRAME_LEN` off by one, `last_sent_buttons` never reset and updated
before ACK, `read_response` under-reading ACK/config frames with a resync-ordering bug, unvalidated
baud rates plus a stale `serial_path` after `cmd_connect`, and panic-prone `.expect` on mutex locks.

**Approach:** Fix each finding in place per the review evidence, add unit tests for items 2, 4, 5, 6, 7,
verify with `make native-check` and `make native-test` only (never plain cargo), and never open a real
serial device. The app must never write CH9329 configuration — config-write paths are removed, not gated.

</frozen-after-approval>

## Implementation Notes

Oneshot route: the caller pinned route=oneshot and review=none, and the findings are already
reviewed and enumerated — no planning loopback needed. Working tree is intentionally dirty with the
batch under review (caller-sanctioned); do not commit, revert, or stage.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**
- `make native-check` -- expected: clean compile of the workspace (input_forwarder changes only)
- `make native-test` -- expected: all unit tests pass, including new tests for items 2/4/5/6/7

**Manual checks (if no CLI):**
- grep confirms no `Command::SetDefaultConfig`, `cmd_set_default_config`, `set_baud_rate`, or `InputKey::GUI` references remain in the crate, and no external crate referenced them (verified: windowing/, cli_interface/, project-x-config/, core_pipeline/, device_manager/ have zero matches)