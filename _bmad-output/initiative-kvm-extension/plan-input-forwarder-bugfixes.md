---
title: "input_forwarder bugfixes: frame truncation, HID scan codes, configurable baud, mouse release drop, .expect removal"
type: "bugfix"
ticket: ""
created: "2026-12-15"
status: "built"
baseline_revision: "94265369a9193d6a35ad59a1e4d29fb7999d7a48"
route: "oneshot"
route_source: "pinned"
risk: "medium"
context: []
---

## Intent

Fix five bugs in the `input_forwarder` crate (CH9329 serial HID bridge):

1. `Frame::new` (input_forwarder/src/protocol.rs:249) silently truncates payloads
   longer than `MAX_DATA_LEN` (12) while computing a valid checksum, so
   `build_set_config_frame` (protocol.rs:1119) can send a 50-byte SET_PARA_CFG
   config truncated. Add `Frame::try_new` returning a new
   `ProtocolError`/`KvmError::PayloadTooLong { len, max }` variant; make
   `Frame::new` `log::error!` + `debug_assert!` on truncation (signature kept);
   change `build_set_config_frame` to return `Result<Frame, ProtocolError>` via
   `try_new` — the 50-byte config is therefore always refused (intended: a real
   SET_PARA_CFG needs a larger frame limit).
2. HID scan-code constants (protocol.rs ~776-799) diverge from the USB HID
   Usage Tables: LeftArrow 0x5B→0x50, RightArrow 0x5C→0x4F, Minus missing
   (add `Minus = 0x2D`), Equals 0x2D→0x2E, Quote/apostrophe (SingleQuote)
   0x32→0x34, Left GUI 0xDB→0xE3. Fix tests that pinned wrong values.
3. Serial port always opens at `protocol::BAUD_RATE` (9600) (worker.rs:123,
   154, 263). Store `baud_rate: u32` on `Worker`; `new()` keeps the 9600
   default; add a `with_baud_rate`-style builder. Use it at every open site.
4. `send_mouse_frame` (worker.rs ~395-402) early-returns when
   dx==dy==wheel==0 && buttons==0, dropping button-release packets. Track the
   last sent button mask; skip only when nothing moved AND buttons equal the
   last mask.
5. Replace the three `.expect("Serial port must be open")` sites
   (worker.rs:292, 431, 689) with a structured `WorkerError::PortNotOpen`
   return; bounds-check the `response[5..55]` slice (~534-538) and return an
   error instead of panicking on a short read. No `.unwrap()`/`.expect()` in
   production code.

Add/adjust unit tests covering fixes 1, 2, 4.

**Out of scope**: windowing/src/kvm_manager.rs caller update (another agent),
any CH9329 device writes, commits.

## Implementation Notes

- Plan file: _bmad-output/initiative-kvm-extension/plan-input-forwarder-bugfixes.md
- Affected files: input_forwarder/src/protocol.rs, input_forwarder/src/worker.rs,
  input_forwarder/src/error.rs (new KvmError variant), plus tests inline.
- `Frame::try_new` lives on Frame in protocol.rs; add `KvmError::PayloadTooLong`
  in input_forwarder/src/error.rs (crate's existing error enum) and alias a
  `ProtocolError` type in protocol.rs to it (or use KvmError directly — check
  what protocol.rs already imports; if protocol.rs currently has no error
  type, introduce `pub type ProtocolError = KvmError;`).
- `build_set_config_frame` callers inside input_forwarder: set_baud_rate
  (worker.rs:555) and cmd_set_config (worker.rs:625) — propagate as
  `CommandResult::WriteError`.
- Worker API: `Worker::new(serial_path)` unchanged (9600 default); add
  `pub fn with_baud_rate(mut self, baud_rate: u32) -> Self`. `new()` still
  returns `(Self, Sender<Command>, Receiver<WorkerError>)` — builder applies
  after tuple destructure would be awkward, so: keep `new()` returning the
  tuple with a default Worker and add `pub fn new_with_baud(serial_path: &str, baud_rate: u32) -> (Self, Sender<Command>, Receiver<WorkerError>)`, with `new()` delegating to `new_with_baud(serial_path, BAUD_RATE)`. Minimal public-API change for the windowing caller (which does not pass a baud today).
- worker.rs: `write_frame` signature changes to `Result<(), WorkerError>`;
  `read_response` returns `Result<Option<Vec<u8>>, WorkerError>`; update all
  match sites (set_baud_rate, cmd_get_config, cmd_set_config,
  cmd_set_default_config, cmd_reset).
- Last-sent button mask: new field `last_sent_buttons: Cell<u8>` (Worker is
  shared behind Arc; interior mutability needed) initialised to 0; updated
  only after a successful write; skip condition becomes
  `dx==0 && dy==0 && wheel==0 && buttons == self.last_sent_buttons.get()`.
- Scan codes verified against USB HID Usage Tables (1.22, Keyboard page 0x07):
  LeftArrow 0x50, RightArrow 0x4F, Minus/Hyphen 0x2D, Equals 0x2E,
  Quote (apostrophe) 0x34, Left GUI 0xE3. Also re-check neighbouring
  punctuation/arrow constants while editing.
- Tests: oversize payload → Err(PayloadTooLong); valid frame round-trips;
  scan-code assertions for arrows/punctuation/GUI/Minus; mouse no-op packet
  suppressed only when buttons unchanged, release packet still sent.
- Verify: `make native-check` then `make native-test` (single-threaded).
  Never open a real serial device; tests use no hardware.

## Plan Change Log

- 2026-12-15: Initial plan from pinned oneshot brief (m00001). Five fixes +
  tests, scope-limited to input_forwarder.

## Verification

- `make native-check` — compiles with no errors/warnings in input_forwarder.
- `make native-test` — all tests pass (single-threaded).

## Review Triage Log

- route=oneshot pinned, review=none: no automated review run.

## Final Summary

- 2026-12-15: Implemented as planned. Changed files (input_forwarder only):
  - `input_forwarder/src/error.rs` — added `KvmError::PayloadTooLong { len: usize, max: usize }` + Display arm.
  - `input_forwarder/src/protocol.rs` — `pub type ProtocolError = KvmError;`; `Frame::new` now `log::error!` + `debug_assert!` on oversize truncation (signature kept); new `Frame::try_new(addr, cmd, data) -> Result<Frame, ProtocolError>`; HID scan codes corrected (LeftArrow 0x50, RightArrow 0x4F, Minus 0x2D added, Equals 0x2E, SingleQuote 0x34, Left GUI 0xE3); `build_set_config_frame` returns `Result<Frame, ProtocolError>` via `try_new` and therefore always refuses the 50-byte SET_PARA_CFG payload (documented, intentional); tests updated/added.
  - `input_forwarder/src/worker.rs` — `Worker.baud_rate: u32` used at every `serialport::new` site (run loop, reconnect_port, cmd_connect); new `Worker::new_with_baud(serial_path: &str, baud_rate: u32) -> (Self, Sender<CH9329Message>, Receiver<WorkerError>)`, `Worker::new` delegates with `protocol::BAUD_RATE` (9600); `WorkerError::PortNotOpen` replaces the three `.expect("Serial port must be open")` sites (`write_frame` -> `Result<(), WorkerError>`, `read_response` -> `Result<Option<Vec<u8>>, WorkerError>`, await_ack); short config response bounds-checked (IDX_DATA+CONFIG_SIZE) returning WriteError; `send_mouse_frame` suppression now compares against `last_sent_buttons: Cell<u8>` (updated only after a successful write) so button-release packets are no longer dropped; 5 new unit tests added.
- Verification: `make native-check` clean (no warnings in input_forwarder); `make native-test` all crates pass — input_forwarder 82 passed / 0 failed (+2 doc-tests), workspace total 375 passed / 0 failed, single-threaded, no serial hardware touched.
- Public API note for the windowing caller: `Worker::new(path)` unchanged (9600); use `Worker::new_with_baud(path, baud)` for a different rate. Caller update in windowing/src/kvm_manager.rs intentionally left to another agent.