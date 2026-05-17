# Story 8.8: Audit Orphaned frame_notify_receiver

## Story
**ID:** 8.8
**Key:** 8-8-audit-orphaned-frame-notify-receiver
**Title:** Audit orphaned frame_notify_receiver — trace and clean up unused channel receiver
**Status:** todo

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

**Estimated Impact:** Variable — could be 0% if unused, or significant if spinning.
**Complexity:** Low. Trace usage, then remove or wire.
**Risk:** Low. Pure cleanup; verify no downstream dependency.

## Acceptance Criteria
- [ ] **AC-1:** Full trace of `frame_notify_tx` and `frame_notify_rx` completed
  - Document every read/write/send/recv operation across the codebase
  - Confirm whether any code path reads from the receiver
- [ ] **AC-2:** If receiver is unused: `frame_notify_receiver` field removed from `WindowManager`
  - Remove from `run()` parameters
  - Remove from `cli_interface/src/main.rs` sender side (or repurpose)
  - Update all related type signatures
- [ ] **AC-3:** If receiver is used elsewhere: verify correct polling pattern
  - Ensure it's not being polled in a busy loop
  - If used for wake-up signaling, replace with proper winit proxy mechanism
- [ ] **AC-4:** Application still compiles and runs correctly after cleanup
- [ ] **AC-5:** `cargo test` passes

## Tasks/Subtasks

### 1. Trace frame_notify usage across the codebase
- [ ] `grep -rn "frame_notify" --include="*.rs"` to find all references
- [ ] Check if any event handler reads from the receiver
- [ - Verify whether the sender side in `main.rs` is the only producer

### 2. Determine the intended purpose
- [ ] Was this meant for a different wake-up mechanism?
- [ ] Is it a leftover from an earlier design iteration?
- [ ] Check git history for context if available

### 3. Clean up or wire properly
- [ ] **Option A (most likely):** Remove entirely — the `RedrawRequested` proxy send already handles wake-ups
- [ ] **Option B:** Wire into a proper event handler if it was intended for something
- [ ] Update all type signatures and function parameters

### 4. Verify correctness
- [ ] Run existing tests: `cargo test`
- [ ] Visual verification: application runs correctly after cleanup

## Files Modified
- `windowing/src/window.rs` — remove or wire `frame_notify_receiver`
- `cli_interface/src/main.rs` — remove sender side if receiver is unused
