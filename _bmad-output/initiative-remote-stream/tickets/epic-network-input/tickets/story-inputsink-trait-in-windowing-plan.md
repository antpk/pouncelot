---
title: 'InputSink trait in windowing'
slug: inputsink-trait-in-windowing
status: built
followup_review_recommended: false
deferred:
  - summary: >-
      Production mouse input reaches sinks only as CH9329-shaped send_mouse_report calls; the semantic button, scroll and absolute-move methods have no production caller yet.
    evidence: |-
      window.rs and kvm_manager.rs keep their mask/coalescing logic in place, as this story's intent requires. GameStreamSink (story 3.2) must route or translate these; a note was added to ticket entry 2.
    location: >-
      windowing/src/window.rs, windowing/src/kvm_manager.rs
    severity: medium
review: quick
review_source: pinned
lenses_ran: [quick]
baseline_revision: 9417e496e3fc6684a9828dd886ee234c8992d468
route: full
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
7. Do not commit: the parent workflow commits after review.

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


## Dispatch constraints (from the orchestrator; binding, override the design above on conflict)

- Read `AGENTS.md` at the repo root first and obey it.
- Pure refactor, zero behaviour change for CH9329. `Ch9329Sink` emits exactly the same
  `CH9329Message` sequence as today, including what is sent on Full/Disconnected and the retry
  behaviour. Where moving logic is risky, leave the logic in place and have it call the sink.
- `KvmManager` / `TargetKvmState` hold `Box<dyn InputSink>`. `InputSink: Send`.
- The design section above was written before implementation and is unproven (e.g. how a
  cloneable old-target sink is obtained from a `Box<dyn InputSink>`, and `forward_keyboard_input`
  returning `bool` while swallowing Full/Disconnected). Verify against the code; choose the
  smallest correct mechanism and report any departure.
- Never add or alter CH9329 SetConfig / SET_PARA_CFG calls or the config-sync code path.
- Existing test assertions stay unchanged (construction plumbing may change).
- Add recording-fake-sink parity tests for: key, mouse move, click, scroll, release-all. "Recording
  fake sink" = a test `InputSink` impl that records calls, used to prove the KvmManager/window
  call sites route the right calls; plus channel-backed tests proving `Ch9329Sink` emits the exact
  messages.
- Must keep working: the KVM fixes documented in `_bmad-output/initiative-kvm-extension/plan-kvm-*.md`
  and `plan-fix-kvm-mouse-coalescing.md` (coalescing, button queue, click snapshot, stuck-button).
- No `.unwrap()` in production code; `log` not `println!`; non-blocking event loop; avoid new
  per-event heap allocation on the hot path.

## Verification

- `make native-check` passes.
- `make native-test` passes (single-threaded; check the Makefile for how windowing tests get a
  display, some need Xvfb `DISPLAY=:99`). Read the output; every test binary must report ok.

## Implementation Notes

- `release_keys()` added to the trait: ReleaseKeys retry paths no longer know the key code.
- Old-target retries are `Vec<Box<dyn InputSink>>`, via `clone_sink` / `same_channel` / `as_any`.
- `Ch9329Sink` tracks the last accepted button mask for its mask-less methods (not stateless as
  first planned); `send_mouse_report` sends its argument verbatim.
- `active_sender()` keeps its name (now returns a sink) so existing assertions stay unchanged.
- Key press/release blocks moved into two `WindowManager` methods for testability.
- Left a note on entry 2 (GameStreamSink) about mouse routing.

## Review Triage Log

### 2026-12-17 — Review pass
- verdicts: 5 findings — high 0, medium 1, low 4, false 0, maybe-false 0
- findings:
  - `[low]` `[reject]` Cloned `Ch9329Sink` does not share its tracked button mask — real but latent: no production caller uses the mask-less methods; fixing needs shared state.
  - `[low]` `[patch]` Trait doc for `Ok(false)` disagrees with callers that treat `Ok(_)` as delivered — documented that the four retried methods must return `Err(Full)` when not accepted.
  - `[medium]` `[defer]` Semantic mouse methods have no production caller — intent keeps the mouse logic in place for this pure refactor; routing belongs to story 3.2. Deferred and noted on entry 2.
  - `[low]` `[patch]` `switch_feed` boxed a sink clone on every switch — guarded with `!pending_old_target_releases.is_empty()`.
  - `[low]` `[reject]` `active_sender` log lines fire at a different frequency — real, diagnostic lookup logs only (incl. the out-of-range warn no longer firing on idle ticks); preserving it needs a second accessor path.

## Auto Run Result

Status: built

- Summary: introduced `InputSink` and `Ch9329Sink`; KvmManager targets and WindowManager send through `Box<dyn InputSink>`. No intended CH9329 behaviour change.
- Files changed:
  - `windowing/src/input_sink.rs` — new trait, CH9329 implementation, recording fake, tests
  - `windowing/src/kvm_manager.rs` — targets hold a boxed sink; routing tests
  - `windowing/src/window.rs` — call sites go through the sink; routing tests
  - `windowing/src/lib.rs` — module export
  - `tickets.toml` (epic-network-input) — note on entry 2
- Review: 2 patched (both low), 1 deferred (medium), 2 rejected (low; reasons in the triage log).
- Follow-up review recommended: false.
- Verification: after the patches, `make native-check` and `make native-test` both exit 0 (140 windowing unit tests). The implementing subagent also reported an old-vs-new differential run with identical messages before the two review patches; that temporary test was not kept or re-run.
- Residual risks: not tried on real CH9329 hardware (the ticket's manual no-regression check is outstanding). Focus-loss, window-destroyed and shutdown handlers have no direct test.
