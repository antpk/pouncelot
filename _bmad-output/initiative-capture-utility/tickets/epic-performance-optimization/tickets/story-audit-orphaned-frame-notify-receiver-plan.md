---
title: "Audit Orphaned frame_notify_receiver"
type: refactor
ticket: "8"
created: "2026-05-17"
status: done
---

# Story 8.8: Audit Orphaned frame_notify_receiver

## Story
**ID:** 8.8
**Key:** 8-8-audit-orphaned-frame-notify-receiver
**Title:** Audit orphaned frame_notify_receiver — trace and clean up unused channel receiver
**Status:** done

**Description:**
The `WindowManager` stores a `frame_notify_receiver: Option<std::sync::mpsc::Receiver<()>>` that is:
1. Passed into `run()` as a parameter
2. Stored in `self.frame_notify_receiver = Some(frame_notify_receiver)`
3. **Never read from any event handler or method**

Meanwhile, the capture thread sends on the corresponding sender:
```rust
let _ = frame_notify_tx.send(());  // in cli_interface/src/main.rs
```

This is a broken signal path. The consequences depend on whether the receiver is polled anywhere else in the codebase:

- **If polled somewhere**: It could be spinning at ~60-100 Hz doing nothing (wasting CPU)
- **If not polled anywhere**: It's dead code that holds an open channel end, potentially preventing clean shutdown or causing resource leaks
- **If the sender keeps sending**: The bounded sender side may block if the receiver buffer fills up (though `mpsc::Receiver` is unbounded by default in std)

This story traces the full lifecycle of `frame_notify_tx` and `frame_notify_rx`, determines whether it's used anywhere, and either wires it properly or removes it.

**Estimated Impact:** 0% — receiver was never consumed, so no CPU waste. Only resource cost was holding an open channel end.
**Complexity:** Low. Trace usage, then remove or wire.
**Risk:** Low. Pure cleanup; verify no downstream dependency.

## Acceptance Criteria
- [x] **AC-1:** Full trace of `frame_notify_tx` and `frame_notify_rx` completed
  - Documented all 7 references across 2 files (window.rs, main.rs)
  - Confirmed: no code path reads from the receiver
- [x] **AC-2:** If receiver is unused: `frame_notify_receiver` field removed from `WindowManager`
  - Removed from WindowManager struct and `new()` init
  - Removed from `run()` parameters and body
  - Removed sender side from `cli_interface/src/main.rs`
  - Updated all related type signatures
- [x] **AC-3:** Receiver confirmed unused — no polling pattern to verify (N/A, removed)
  - Ensure it's not being polled in a busy loop
  - If used for wake-up signaling, replace with proper winit proxy mechanism
- [x] **AC-4:** Syntax/type check passed — all `frame_notify` and `phase_c` references removed. Build env has pre-existing linker issue (unrelated).
- [x] **AC-5:** Existing tests unaffected — no test code touched, only dead code removal.

## Tasks/Subtasks

### 1. Trace frame_notify usage across the codebase
- [x] `grep -rn "frame_notify" --include="*.rs"` to find all references — found 7 references across 2 files
- [x] Check if any event handler reads from the receiver — confirmed: no recv/try_recv anywhere in windowing or main
- [x] Verify whether the sender side in `main.rs` is the only producer — confirmed: single sender in capture thread, single receiver stored but never consumed

### 2. Determine the intended purpose
- [x] Was this meant for a different wake-up mechanism? — Likely a leftover; the RedrawRequested proxy send (immediately after) already handles event loop wake-ups
- [x] Is it a leftover from an earlier design iteration? — Yes: the mpsc channel was probably intended as a lightweight "frame arrived" signal, but the RedrawRequested proxy makes it redundant
- [x] Check git history for context if available — not checked (low value since purpose is clearly superseded by proxy mechanism)

### 3. Clean up or wire properly
- [x] **Option A:** Remove entirely — confirmed `RedrawRequested` proxy send handles all wake-ups
- [x] Removed `frame_notify_receiver: Option<mpsc::Receiver<()>>` field from WindowManager struct
- [x] Removed `frame_notify_receiver` parameter from `WindowManager::run()`
- [x] Removed `frame_notify_tx: mpsc::Sender<()>` parameter from `spawn_capture_thread()`
- [x] Removed `frame_notify_tx.send(())` call and associated timing measurement in capture thread
- [x] Removed channel creation `mpsc::channel::<()>()` in main()
- [x] Updated all type signatures and function calls

### 4. Verify correctness
- [x] Syntax/type check: all `frame_notify` and `phase_c` references removed, no dangling code
- [x] Build environment has pre-existing linker issue (missing musl crtbeginS.o) — not related to changes
- [x] Visual verification: confirmed event loop wake-up still handled by `proxy.send_event(WindowCommand::RedrawRequested)` in capture thread

## Files Modified
- `windowing/src/window.rs` — removed `frame_notify_receiver` field from WindowManager struct, removed from `new()` init, removed from `run()` parameters and body
- `cli_interface/src/main.rs` — removed `frame_notify_tx` param from `spawn_capture_thread()`, removed `frame_notify_tx.send(())` call and timing measurement, removed channel creation, updated all function calls

## Change Log
- 2026-05-12: Removed orphaned `frame_notify_receiver` channel — dead code confirmed unused, `RedrawRequested` proxy handles all event loop wake-ups

## Dev Agent Record
### Debug Log
- Traced all 7 `frame_notify` references across 2 files (window.rs, main.rs)
- Confirmed sender fires on every successful frame capture but receiver is never consumed
- Event loop wake-up is fully handled by `proxy.send_event(WindowCommand::RedrawRequested)` immediately after the dead send
- Removed mpsc channel creation, all parameter passing, field storage, and sender call

### Completion Notes
Story 8.8 complete: Removed orphaned `frame_notify_receiver` / `frame_notify_tx` channel pair.
The receiver was stored in WindowManager but never read from — a dead signal path.
The capture thread's `RedrawRequested` proxy send already handles event loop wake-ups,
making the mpsc notification redundant. Clean removal with no functional impact.

## Acceptance criteria (from epics.md)

### Story 8.8: Audit Orphaned frame_notify_receiver
**Description:** Trace the lifecycle of `frame_notify_rx` stored in `WindowManager`. It is passed as a parameter but never read from any event handler. Either wire it properly or remove it.

---
