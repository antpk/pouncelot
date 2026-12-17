---
title: 'InputSink trait in windowing'
slug: inputsink-trait-in-windowing
status: ready-for-dev
created: '2026-12-16'
story_ref: epic-network-input-tickets-3.1
story_path: _bmad-output/initiative-remote-stream/tickets/epic-network-input/tickets/tickets.toml
story_key: 1
level: 3
planned_by: Amelia (bmad dev, non-interactive)
---

# InputSink trait in windowing

## Scope & strategy

Pure refactor, zero behaviour change (ticket, AC1). Risk LOW in the ticket; investigation
downgraded confidence slightly — window.rs's KVM machinery is deeply coupled to raw
`Sender<CH9329Message>` access (headroom gating, explicit button masks, cloned senders for
old-target ReleaseAll retries). Mitigation per orchestrator brief m00001: **keep the
coalescing / button-queue / click-snapshot logic exactly where it is in window.rs and have
it call the sink.** The trait is thin; the sink is a thin wrapper over `Sender`.

## Files to touch

| File | Change |
|---|---|
| `windowing/src/input_sink.rs` | NEW: trait + `Ch9329Sink` + `SinkError` + tests |
| `windowing/src/lib.rs` | add `pub mod input_sink;` |
| `windowing/src/kvm_manager.rs` | `TargetKvmState.sender` → `Box<dyn InputSink>`; `KvmManager::new` constructs `Ch9329Sink`; plumbing adjustments |
| `windowing/src/window.rs` | KVM call sites route through the sink; `get_kvm_sender` replaced by sink accessors; old-target release vec holds sinks |
| `windowing/src/kvm_gesture.rs` | **UNCHANGED** (ticket AC: triple-Ctrl gesture untouched) |
| `input_forwarder/*` | **UNCHANGED** (ticket: no protocol changes) |

## Design

### Trait surface (ticket: key down/up w/ KeyCode+mods, relative mouse move, absolute mouse
move, button down/up, scroll, release-all, set-forwarding; non-blocking, no panics)

```rust
pub trait InputSink: Send {
    /// Returns Ok(true) when the report was handed to the backend.
    fn key_down(&mut self, key_code: KeyCode, modifiers: u8) -> Result<bool, SinkError>;
    fn key_up(&mut self, _key_code: KeyCode, _modifiers: u8) -> Result<bool, SinkError>;
    fn mouse_move_relative(&mut self, dx: i8, dy: i8) -> Result<bool, SinkError>;
    fn mouse_move_absolute(&mut self, _x: u16, _y: u16, _width: u16, _height: u16) -> Result<bool, SinkError>;
    fn mouse_button_down(&mut self, button: MouseButton) -> Result<bool, SinkError>;
    fn mouse_button_up(&mut self, button: MouseButton) -> Result<bool, SinkError>;
    fn scroll(&mut self, delta: i8) -> Result<bool, SinkError>;
    fn release_all(&mut self) -> Result<bool, SinkError>;
    fn set_forwarding(&mut self, enabled: bool) -> Result<bool, SinkError>;

    /// Low-level report primitive. window.rs's retained button/motion machinery sends
    /// EXPLICIT button masks (pending button queue replays masks that may differ from the
    /// sink-tracked state), so the trait must expose mask-carrying sends.
    fn send_mouse_report(&mut self, buttons: u8, dx: i8, dy: i8, wheel: i8) -> Result<bool, SinkError>;

    /// (queued, capacity) of the underlying transport for backpressure gating.
    /// `None` = unknown → caller must not gate (future GameStreamSink).
    fn queue_load(&self) -> Option<(usize, usize)>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkError { Full, Disconnected }
```

Semantics notes:
- `Ok(false)` = dropped (e.g. CH9329CapsLock/ScrollLock skip, future no-op semantics).
- `key_up` for CH9329 maps to `Command::ReleaseKeys` regardless of key (current behaviour).
- `mouse_move_absolute`: CH9329 impl returns `Ok(false)` + no message (current behaviour:
  absolute positioning not supported; callers today don't use it). `#[allow(unused_variables)]`
  on params — no debug log (would spam per-frame; ticket only requires no-op + no panic).
- `send_mouse_report` is the primitive ALL window.rs mouse sends funnel through, guaranteeing
  message parity (same `Command::SendMouse` construction as today).
- Never panics: `try_send` only; no unwraps; structured `SinkError`.

### Ch9329Sink

```rust
pub struct Ch9329Sink { tx: Sender<CH9329Message> }
```

- Wraps today's `Sender<CH9329Message>`; stateless (button masks stay in TargetKvmState /
  window.rs exactly as today → ordering logic untouched).
- `key_down` delegates to `kvm_gesture::forward_keyboard_input` (single definition, zero
  duplication of keycode mapping / CapsLock skip); `key_up` → `ReleaseKeys`;
  `mouse_move_relative` → `SendMouse{0,dx,dy,0}`; buttons → zero-motion `SendMouse` with
  mask toggled in place; `scroll` → `SendMouse{0,0,0,wheel}`; `release_all` → `ReleaseAll`;
  `set_forwarding` → `ToggleForward`; `send_mouse_report` → `SendMouse` verbatim;
  `queue_load` → `Some((tx.len(), tx.capacity()))`.
- Send mapping mirrors the existing `try_send` three-way: Ok→Ok(true), Full→Err(Full),
  Disconnected→Err(Disconnected). Identical log lines at the call sites (window.rs keeps
  its existing `debug!`/`warn!` messages verbatim).

### KvmManager / TargetKvmState

- `TargetKvmState.sender: Box<dyn InputSink>` (was `Sender<CH9329Message>`).
- `TargetKvmState::new` takes `Box<dyn InputSink>`; `KvmManager::new(&[DeviceConfig])`
  constructs `Box::new(Ch9329Sink::new(tx))` with the SAME worker factory behaviour.
- `active_sender()` → `active_sink()` (returns `Option<&dyn InputSink>` / `&mut` variant);
  `switch_target`, `reset_mouse_state` unchanged semantics.
- `handle_mouse_move/button/wheel` (kvm_manager.rs:464/473/482 → handle_mouse_*) route
  through the sink's mask-tracking logic (kept verbatim, `self.sender` calls replaced).
- Existing kvm_manager tests keep assertions; construction plumbing adjusted (inject fake
  sink via `TargetKvmState::new`).

### window.rs (retained logic, thin call-site edits only)

- `get_kvm_sender()` → `get_kvm_sink_mut()` / `get_kvm_sink()` accessors on WindowManager.
- `pending_old_target_releases: Vec<ChannelSender>` → `Vec<Box<dyn InputSink>>`:
  - clone problem: `Box<dyn InputSink>` is not cloneable. Old-target retry vec keeps
    `Ch9329Sink` clones: make `Ch9329Sink: Clone` (Sender is cloneable) and store
    `Vec<Ch9329Sink>`. `same_channel` comparison needs a sink-level equivalent:
    `fn same_channel(&self, other: &Ch9329Sink) -> bool` inherent method on Ch9329Sink
    comparing sender identity (crossbeam `Sender::same_channel`). The existing
    `pending_old_target_releases` retain/same_channel dedup logic is preserved verbatim
    modulo the receiver type.
  - `retry_old_target_releases` retain() closure: same per-sink ReleaseAll try_send, same
    Ok/Full/Disconnected log lines and retain semantics.
- flush_kvm_mouse headroom gate: `sender.capacity()`/`sender.len()` →
  `sink.queue_load()` → `mouse_send_allowed(len, capacity)` unchanged (same fn, same tests).
- Keyboard press/release paths: `forward_keyboard_input(...)` call →
  `sink.key_down(code, mod_byte)` (same function under the hood); release 3-way
  try_send → `sink.key_up(...)`; `apply_key_press_supersede` untouched.
- `forward_mouse_button`, `enqueue/dequeue/clear_pending_button_mask`,
  `retry_pending_kvm_must_deliver`, `next_mouse_report`, `mouse_send_allowed`,
  `apply_key_press_supersede` — ALL kept as-is (pure/state logic unchanged); only the
  `sender.try_send(Command::SendMouse{..})` lines become `sink.send_mouse_report(..)`.
- `set_kvm_sender` legacy path: keep compiling (it feeds a raw sender); if still needed by
  tests, wrap into `Ch9329Sink` internally. No behaviour change.
- `kvm_gesture.rs` untouched: `CtrlGestureDetector` + `forward_keyboard_input` stay.

### InputSink trait placement

`windowing/src/input_sink.rs`, exported as `pub mod input_sink;` in lib.rs. Trait + impl in
the same file (one-file-per-module convention). Tests inline (`#[cfg(test)]` in same file,
matching windowing conventions).

## Implementation steps (order)

1. `windowing/src/input_sink.rs`: trait, `SinkError`, `Ch9329Sink` (+ Clone, same_channel),
   unit tests (fake-sink parity tests).
2. `windowing/src/lib.rs`: `pub mod input_sink;`.
3. `windowing/src/kvm_manager.rs`: swap sender → `Box<dyn InputSink>`; update
   `TargetKvmState::new`, `KvmManager::new`, accessors, handle_mouse_* bodies; fix tests'
   construction (assertions unchanged).
4. `windowing/src/window.rs`: migrate call sites (get_kvm_sender → sink accessors;
   pending_old_target_releases → Vec<Ch9329Sink>; raw try_send lines → sink methods);
   keep all logic/messages/log lines verbatim; fix test plumbing (fake sinks).
5. Parity tests (input_sink.rs): recording fake sink proving message-sequence parity for
   key down/up, mouse move, click (button down+up), scroll, release-all — CH9329Sink vs
   expected `Command` sequence built from today's code paths.
6. `make native-check` then `make native-test` (single-threaded; Xvfb DISPLAY=:99 if
   windowing tests need it). Read output; all pass.
7. Commit (conventional message + `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`).

## Out of scope (ticket)

- No CH9329 protocol changes, no worker thread changes, no GameStreamSink (story 3.2),
  no CH9329 configuration writes (SET_PARA_CFG) — forbidden by AGENTS.md + brief.

## Test plan

- New `input_sink.rs` tests: fake `RecordingSink` implementing InputSink; drive key
  down/up, rel move, button down/up, scroll, release-all through a `Ch9329Sink` backed by a
  `crossbeam_channel::channel()`; assert the exact `Command` sequence matches today's
  semantics (SendKeys w/ modifier byte, ReleaseKeys, SendMouse masks, ReleaseAll,
  ToggleForward).
- Absolute move: assert no message emitted, Ok(false).
- Existing windowing tests: assertions unchanged; construction adjusted to inject sinks.

## Risks / open questions

- `same_channel` definition location unconfirmed (only 2 call sites found); must locate
  before migrating `pending_old_target_releases` — if it's an inherent crossbeam method it
  exists on Sender; the sink method delegates.
- window.rs is large; edits must be surgical (grep-targeted), no whole-file rewrites.
