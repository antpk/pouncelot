# Story 6.4: Input Handling and Graceful Shutdown

## Story
**ID:** 6.4
**Key:** 6-4-input-handling-graceful-shutdown
**Title:** Input Handling and Graceful Shutdown
**Status:** pending

**Description:**
Implement graceful shutdown handling and finalize input event wiring for the application. This story ensures the application exits cleanly on SIGINT/SIGTERM (joining the capture thread, flushing channels, destroying the GTK window) and handles device loss without crashing.

Input handling (keyboard edge detection, feed cycling) was implemented in Story 4.2. This story wires those input events into the application flow and ensures the GTK event loop processes them correctly.

## Acceptance Criteria
- [ ] **AC-1:** SIGINT handler stops capture thread (sends shutdown signal, joins thread)
- [ ] **AC-2:** SIGTERM handler behaves identically to SIGINT
- [ ] **AC-3:** Capture thread exits cleanly when shutdown signal received (no hung threads)
- [ ] **AC-4:** GTK window destroyed before process exits (no orphaned window)
- [ ] **AC-5:** Channels flushed or dropped before process exits (no deadlocks)
- [ ] **AC-6:** Exit code 0 on clean shutdown, exit code 1 on error
- [ ] **AC-7:** Device loss → error overlay shown, application continues running (no crash)
- [ ] **AC-8:** Device recovery → error overlay cleared, video resumes (no crash)
- [ ] **AC-9:** Keyboard edge detection events processed by WindowManager (from 4.2)
- [ ] **AC-10:** Feed cycling (cycle_next/cycle_prev) works via WindowManager (from 4.2)
- [ ] **AC-11:** All existing tests still pass

## Tasks/Subtasks

### 1. Signal Handling
- [ ] Use `glib::signal::connect_local` or `tokio::signal` (if using tokio) for SIGINT/SIGTERM
- [ ] On signal received: call `App::shutdown()`
- [ ] `App::shutdown()` steps:
  1. Send shutdown signal to capture thread (via `crossbeam::channel::Sender` or `AtomicBool`)
  2. Join capture thread (`thread::JoinHandle::join()`)
  3. Drop channel senders (causes receiver to return `Err(Disconnected)`)
  4. Call `WindowManager::close()` (destroys GTK window)
  5. Exit process with code 0

### 2. Capture Thread Shutdown
- [ ] Capture thread checks shutdown flag each iteration: `if shutdown.load(Ordering::Relaxed) { break; }`
- [ ] Use `std::sync::atomic::AtomicBool` for shutdown flag (shared between threads)
- [ ] Capture thread exits within 100ms of shutdown signal (no hung threads)
- [ ] Capture thread's `VideoCapture` dropped on exit (releases FFmpeg resources)

### 3. GTK Thread Cleanup
- [ ] `WindowManager::close()` calls `window.hide()` then `window.destroy()`
- [ ] GTK event loop exits after window destroyed (`application.quit()`)
- [ ] All GTK resources freed (no memory leaks)

### 4. Device Loss Resilience
- [ ] Device monitor reports loss → `set_device_status(Lost)` → error overlay shown
- [ ] Application continues running (does not crash or exit)
- [ ] Capture thread may continue trying to read (returns EOF or error)
- [ ] If capture thread exits on device loss: GTK thread detects channel disconnect, shows overlay, continues waiting for new device

### 5. Input Event Wiring
- [ ] Input events from 4.2 flow through `InputManager::event_rx()`
- [ ] GTK thread reads events: `while let Ok(event) = input_rx.try_recv() { wm.process_input_event(event); }`
- [ ] `InputEvent::FeedSwitch` → `WindowManager::cycle_next/cycle_prev` → feed flash
- [ ] `InputEvent::EdgeGesture` → sidebar trigger (from 4.2, may be unused in single-feed mode)

### 6. Testing
- [ ] Send SIGINT → verify clean shutdown (no hung threads, no error messages)
- [ ] Send SIGTERM → verify identical behavior to SIGINT
- [ ] Disconnect device → verify error overlay, no crash
- [ ] Reconnect device → verify overlay clears, video resumes
- [ ] Rapid disconnect/reconnect cycles → verify no crashes or memory leaks
- [ ] All existing tests still pass

## Dev Notes

### Signal Handling in GTK4
GTK4 applications can handle signals using GLib's signal infrastructure:
```rust
glib::signal::connect_local::<glib::SignalHandlerId>("activate", |app| {
    // Startup
});

// For SIGINT/SIGTERM, use glib::timeout or a Unix signal watcher:
let source = glib::unix_signal_add_blocking(
    glib::Priority::DEFAULT,
    glib::UnixSignalSource::SIGINT,
    || {
        app.quit();
        glib::ControlFlow::Break
    },
);
```

### Thread Safety
- `AtomicBool` for shutdown flag: `Send + Sync`, safe to share between threads
- `crossbeam::channel`: `Sender::try_send()` non-blocking, `Receiver::try_recv()` non-blocking
- `WindowManager`: NOT `Send + Sync` — all operations must happen on GTK thread
- Capture thread: owns `VideoCapture`, runs independently of GTK thread

### Resource Cleanup Order
1. Signal received
2. Set `shutdown = true`
3. Capture thread sees flag, exits loop, drops `VideoCapture`
4. `JoinHandle::join()` — wait for capture thread
5. Drop channel senders → receiver gets `Err(Disconnected)`
6. `WindowManager::close()` → destroy GTK window
7. `application.quit()` → exit GTK event loop
8. Process exits with code 0
