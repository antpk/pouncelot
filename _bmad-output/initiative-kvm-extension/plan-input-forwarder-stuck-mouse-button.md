---
title: 'Fix stuck mouse buttons: write-based suppression mask, full ReleaseAll, ACK command matching'
type: bugfix
ticket: ''
created: '2026-12-16'
status: built
baseline_revision: '84e2ef2'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context: []
---

## Intent

**Problem:** `input_forwarder` suppresses a mouse report when it carries no motion and its button mask equals `last_sent_buttons`, but that mask only advances after the device ACKs. If a press is written and its ACK times out, the mask stays stale and the following zero-motion release (buttons=0) compares equal to it and is suppressed — the mouse button stays stuck down on the target. Two related defects compound this: `ReleaseAll` sends only a keyboard all-up frame yet resets `last_sent_buttons` to 0 (so the chip may still hold a mouse button while the worker believes it is released), and ACK waits are not matched to the command sent, so a stray ACK can satisfy the wrong wait.

**Approach:** Advance `last_sent_buttons` as soon as the frame WRITE succeeds (the chip has the bytes and almost certainly applied them); on ACK timeout only log. Make `ReleaseAll` write both a keyboard all-up frame and a zeroed relative-mouse report, clearing the mask only after both writes succeed. Match ACK frames against the sent command (CH9329 response CMD = request CMD | 0x80 success, | 0xC0 error) and drain mismatched complete frames as strays instead of treating them as the ACK.

## Implementation Notes

Oneshot route: the change is a single cohesive bugfix inside one crate with a fully specified design and no cross-layer scope, so it goes straight from plan to implementation. Risk is medium: the worker is the live serial path to the CH9329 and a wrong rule here can stick or drop buttons on the user's machine — but every path is covered by MockPort unit tests, and the write-based rule's worst case (a redundant release of a button the chip never saw) is harmless, unlike the old rule's worst case (permanently stuck button).

- Design decision — write-based mask (option A of the task brief): `last_sent_buttons` updates on successful `write_frame`, not on ACK. Rationale documented in `send_mouse_frame`: the chip applies written bytes even when its ACK is lost; the inverse failure (mask ahead of chip) self-heals because the next differing report is still sent and a release of a button the chip never saw is a no-op there. The ACK-based rule could never distinguish "ACK lost" from "press lost" and chose the worse default.
- `await_ack` gains an expected-cmd parameter (`await_ack_cmd(Option<u8>)`; plain `await_ack` delegates to `None` = legacy behavior). A complete frame whose CMD byte matches neither `cmd | 0x80` nor `cmd | 0xC0` is a stray response to an earlier write: drain exactly `FRAME_HEADER_SIZE + buf[IDX_LEN] + CHECKSUM_SIZE` bytes and keep waiting until the matching frame arrives or the timeout expires. Verified against `protocol::parse_ack`'s response encoding (Success = cmd|0x80, Error = cmd|0xC0).
- `send_release_all_frame` now waits best-effort for both ACKs in write order (keyboard first, then mouse); a non-ACKing device costs at most 2×100 ms, only on toggle/disconnect.
- MockPort test fixture: `written` becomes `Arc<Mutex<Vec<u8>>>` with a `write_log()` accessor so tests can inspect bytes after the port is boxed into the Worker; `test_mock_port_fixture_round_trip` updated accordingly.
- The pre-existing `test_mouse_mask_updated_only_after_ack` asserted the old ACK-based rule and is rewritten around the new write-based rule.
- Files touched: `input_forwarder/src/worker.rs` (all production changes + tests), this plan file. `protocol.rs` needs no change — the response CMD encoding it already documents is sufficient.

## Verification

- `make native-check` — workspace compiles clean (input_forwarder checked, no warnings from the changed code).
- `make native-test` — full workspace suite, single-threaded: input_forwarder lib 93 passed / 0 failed; every other crate unchanged and green.
- Targeted regression tests (all pass):
  - `test_mouse_press_ack_timeout_then_release_still_written` — press written, ACK times out, mask still advances on the write; the following zero-motion release (buttons=0) is NOT suppressed and both frames are verified on the wire. This is the stuck-button bug reproduced against the old rule.
  - `test_release_all_sends_keyboard_and_mouse_up_frames` — ReleaseAll writes keyboard all-up THEN mouse all-up (verified byte-for-byte against the frame builders) and only then clears the mask.
  - `test_await_ack_cmd_skips_mismatched_frame` — a keyboard ACK while waiting for the mouse ACK is drained as a stray; the wait ends in AckTimeout with no matching frame behind it, and succeeds when the real mouse ACK follows the stray.
  - `test_mouse_mask_updated_with_ack`, `test_await_ack_timeout_when_device_silent`, `test_await_ack_resyncs_junk_and_parses_ack` — updated for the new `await_ack_cmd` signature, still green.
- No real serial device is opened anywhere; all tests use the in-memory `MockPort`.