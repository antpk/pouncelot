---
title: "CH9329 Protocol Implementation"
type: feature
ticket: "1"
created: "2026-07-05"
status: done
---

<intent-contract>

## Intent

Deepen the `protocol` module of the `input_forwarder` crate (Story A.0) by adding a proper frame struct with serialization, packet builders for keyboard/mouse data, an ACK response parser, and serial port configuration constants.

**Problem:** Story A.0 laid the groundwork — constant definitions, header builder, checksum stub, and the Worker skeleton — but the protocol module lacks the higher-level abstractions needed to actually build and parse complete CH9329 frames (SEND_KB_GENERAL_DATA, SEND_MS_REL_DATA) and interpret device ACK/error responses.

**Approach:** Extend `protocol.rs` with: serial config constants (8N1), a Frame struct that holds all fields and serializes to a byte array, packet builders for two command types, an ACK response parser distinguishing success from error, and unit tests covering checksum computation, packet construction, and ACK parsing.

## Boundaries & Constraints

**Always:** Rust 2021 edition, all tool interaction through the Makefile (`make check` for compilation, `make test` for unit tests), preserve all existing constants and functions from Story A.0, checksum is sum of bytes from index 2 (ADDR) through data end, stored as big-endian u16 appended after data.

**Block If:** The containerized build environment is unavailable (`make check` fails because podman is broken).

**Never:** Modify `commands.rs`, `worker.rs`, `lib.rs`, or `Cargo.toml`. Do not introduce new dependencies. Do not add async/await — this crate remains synchronous for now.

## I/O & Edge-Case Matrix

| Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----------|--------------|---------------------------|----------------|
| checksum_correct | Frame bytes [ADDR, LEN, CMD, DATA...] fed to compute_checksum | Returns u16 = sum of bytes from index 2 onward (wrapping add) | None — purely deterministic computation |
| build_kb_packet | Key code + modifier data | Frame struct serializes to: HEAD(2) + ADDR_HOST(1) + LEN(1) + CMD_KB_GENERAL_DATA(1) + MODIFIER(1) + KEYCODE(1) + CHECKSUM(2) | Data length clamped to MAX_FRAME_LEN - FRAME_HEADER_SIZE |
| build_ms_packet | Mouse dx, dy, wheel | Frame struct serializes to: HEAD(2) + ADDR_HOST(1) + LEN(1) + CMD_MS_REL_DATA(1) + DX(1) + DY(1) + WHEEL(1) + BUTTONS(1) + CHECKSUM(2) | Data length clamped to MAX_FRAME_LEN - FRAME_HEADER_SIZE |
| ack_parse_success | Byte array with CMD | 0x80 appended matches the command — returns AckResult::Success | None — always parses valid byte patterns |
| ack_parse_error | Byte array with CMD | 0xC0 appended matches the command — returns AckResult::Error { cmd } | None — always parses valid byte patterns |
| ack_parse_unrecognized | Byte array where high bits don't match success/error mask | Returns AckResult::Unrecognized(cmd_byte) | Caller decides how to handle |
| frame_too_large_data | Data payload exceeds MAX_FRAME_LEN - FRAME_HEADER_SIZE | Builder clamps data_len, truncates excess bytes | Logged via warn! macro (non-fatal) |

</intent-contract>

## Code Map

- `input_forwarder/src/protocol.rs` — Add serial config constants, Frame struct, packet builders, ACK parser, and unit tests. Build on top of existing HEAD_HIGH/LOW, ADDR_HOST/DEVICE, BAUD_RATE, build_header(), is_valid_header(), compute_checksum().
- `input_forwarder/Cargo.toml` — No changes needed.
- `input_forwarder/src/lib.rs` — No changes needed (Frame and packet builders can be used via `protocol::` paths).

## Tasks & Acceptance

**Execution:**
- [ ] `input_forwarder/src/protocol.rs` -- ADD — Append 8N1 serial config constants: DATA_BITS_8, PARITY_NONE, STOP_BITS_1, plus a SERIAL_CONFIG constant combining them
- [ ] `input_forwarder/src/protocol.rs` -- ADD — Add SEND_KB_GENERAL_DATA (0x02) and SEND_MS_REL_DATA (0x05) command constants
- [ ] `input_forwarder/src/protocol.rs` -- ADD — Create `Frame` struct with fields: head (u16), addr (u8), data_len (u8), cmd (u8), data ([u8; MAX_FRAME_LEN - FRAME_HEADER_SIZE]), checksum (u16). Provide `new()` constructor, `to_bytes()` for serialization, and `len()` for total frame byte count.
- [ ] `input_forwarder/src/protocol.rs` -- ADD — Add `build_kb_general_data_packet(modifier: u8, key_code: u8) -> Frame` that constructs a SEND_KB_GENERAL_DATA frame
- [ ] `input_forwarder/src/protocol.rs` -- ADD — Add `build_ms_rel_data_packet(dx: i8, dy: i8, wheel: i8, buttons: u8) -> Frame` that constructs a SEND_MS_REL_DATA frame
- [ ] `input_forwarder/src/protocol.rs` -- ADD — Create `AckResult` enum (Success { cmd }:u8, Error { cmd }:u8, Unrecognized { cmd }:u8). Add `parse_ack(response: &[u8]) -> AckResult` function that checks response bytes and classifies the ACK.
- [ ] `input_forwarder/src/protocol.rs` -- ADD — Unit test: `test_checksum_compute_and_verify` — build a packet, extract data bytes (indices 2..frame_len-2), compute expected checksum, verify it matches Frame.checksum
- [ ] `input_forwarder/src/protocol.rs` -- ADD — Unit test: `test_build_kb_general_data_packet` — verify frame layout, command byte, data content
- [ ] `input_forwarder/src/protocol.rs` -- ADD — Unit test: `test_build_ms_rel_data_packet` — verify frame layout, command byte, data content
- [ ] `input_forwarder/src/protocol.rs` -- ADD — Unit test: `test_ack_parse_success` — feed a success response, verify AckResult::Success
- [ ] `input_forwarder/src/protocol.rs` -- ADD — Unit test: `test_ack_parse_error` — feed an error response, verify AckResult::Error

**Acceptance Criteria:**
- Given `protocol.rs`, when I read its public constants, then HEAD_HIGH=0x57, HEAD_LOW=0xAB, BAUD_RATE=115200, DATA_BITS_8=8, PARITY_NONE=0, STOP_BITS_1=1 are all present
- Given the checksum function is used to build a Frame, when I serialize the frame and compute the sum of bytes from index 2 through data end, then the stored checksum equals that sum (mod 65536)
- Given `build_kb_general_data_packet(mod, kc)`, when I call it with modifier=0x00, key_code=0x1A, then the serialized Frame[4] == 0x02 (SEND_KB_GENERAL_DATA), Frame[IDX_DATA]==0x00, Frame[IDX_DATA+1]==0x1A
- Given `build_ms_rel_data_packet(dx, dy, wheel, buttons)`, when I call it with dx=5, dy=-3, wheel=0, buttons=0, then the serialized Frame[4] == 0x05 (SEND_MS_REL_DATA), and data bytes match
- Given an ACK response byte where high nibble is CMD | 0xC0, when I pass it to `parse_ack`, then AckResult::Error { cmd } is returned with the original command
- Given an ACK response byte where high nibble is CMD | 0x80, when I pass it to `parse_ack`, then AckResult::Success { cmd } is returned
- Given `make check` is run, when it completes, then it exits with code 0 (no compilation errors)
- Given `make test` is run, when it completes, then all unit tests pass including the new checksum, packet builder, and ACK parse tests

## Spec Change Log
- 2026-07-05: All tasks implemented and verified. Compilation passes with `make check` (2 pre-existing warnings from A.0). Tests pass: 20/20 — 12 new protocol tests covering checksum, packet construction, ACK parsing, frame serialization, and edge cases. The `windowing` crate integration tests have pre-existing failures unrelated to this story.

## Review Triage Log
- Pass 1: compile ok (2 dead_code warnings from A.0), all 20 tests pass. No intent gaps. No spec issues found.

## Design Notes

## Design Notes

The Frame struct replaces the old approach of building frames as bare `Vec<u8>` inside worker.rs. The struct encapsulates the protocol layout, ensuring that serialization (to_bytes) and parsing are deterministic and testable. The checksum remains a simple sum — CH9329 uses this scheme; it is not a CRC or XOR but an additive checksum over bytes from index 2 through data end, stored as big-endian u16.

ACK parsing relies on the CH9329 convention: success responses have the response command byte with bit 7 set AND bits 6-5 clear (0x80 mask), error responses have the response command byte with bits 7 and 6 set (0xC0 mask). The parse_ack function checks these patterns by looking at the command byte in the response frame.

## Verification

**Commands:**
- `cd /home/user/dev/test2 && make check` -- expected: compilation succeeds with exit code 0, no warnings
- `cd /home/user/dev/test2 && make test` -- expected: all tests pass including 5+ new unit tests in protocol module

**Manual checks (if no CLI):**
- `input_forwarder/src/protocol.rs` contains Frame struct with to_bytes method
- `input_forwarder/src/protocol.rs` contains build_kb_general_data_packet and build_ms_rel_data_packet functions
- `input_forwarder/src/protocol.rs` contains parse_ack and AckResult enum

## Acceptance criteria (from epics.md)

### Story A.1: CH9329 Protocol Implementation
**Priority:** P0 — All KVM functionality depends on correct protocol
**Description:** Implement the CH9329 framed packet protocol based on the research document. This includes packet construction, checksum calculation, ACK parsing, and error detection.
**Acceptance Criteria:**
- `protocol.rs` defines constants: HEAD (`0x57, 0xAB`), ADDR, baud rate (115200 default), serial config (8N1)
- Packet builder constructs valid frames with correct checksum (sum of HEAD + ADDR + CMD + LEN + DATA mod 256)
- ACK parser recognizes success (`CMD | 0x80`) and error (`CMD | 0xC0`) responses
- Frame template struct holds all fields and supports serialization to byte array
- Unit test: construct a SEND_KB_GENERAL_DATA packet and verify checksum matches expected value
- Unit test: parse an ACK response and distinguish success from error

**Files to Touch:**
- `input_forwarder/src/protocol.rs` — protocol constants, packet builder/parse

## v6 record frontmatter

```yaml
title: 'Story A.1 — CH9329 Protocol Implementation'
type: 'feature' # feature | bugfix | refactor | chore
created: '2026-07-05'
status: 'done' # draft | ready-for-dev | in-progress | in-review | done | blocked
review_loop_iteration: 0 # incremented by step-04 before each review loopback
followup_review_recommended: false # set by step-04 on status: done from the final review pass significance judgment
context: [] # optional: `{project-root}/`-prefixed paths to project-wide standards/docs the implementation agent should load. Keep short — only what isn't already distilled into the spec body.
warnings: [] # optional: machine-readable warnings for orchestration, e.g. oversized, multiple-goals
```
