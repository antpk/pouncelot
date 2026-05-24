# Story 12.2: Consolidate Audio Module Error Handling

## Story
**ID:** 12.2
**Key:** 12-2-consolidate-audio-module-error-handling
**Title:** Consolidate audio module error handling — 26 .unwrap() calls create panic cascade risk
**Status:** ready-for-dev
**Priority:** P2 — Mutex poison from one thread can crash the entire app
**Estimated Effort:** Medium (3–6h)
**Dependencies:** None

## Acceptance Criteria
- [ ] Audio module has ≤5 `.unwrap()` calls remaining (down from 26)
- [ ] All external-facing operations (device open, lock acquisition, ALSA calls) return `Result` or use `catch_unwind`
- [ ] Audio callback panic does not propagate to main thread
- [ ] Mutex poisoning recovers gracefully (doesn't crash the app)
- [ ] No regression to video-only capture paths when audio is enabled/disabled
- [ ] All existing tests pass

## Description
The audio module (`core_pipeline/src/audio.rs`) has 26 `.unwrap()` calls across non-test code. Critical ones include:
- Line ~99: `self.inner.lock().unwrap()` — panics if mutex is poisoned (which can happen if another thread panics during audio processing)
- Line ~870: `let stream = self.stream.lock().unwrap().take()` — same poison risk

In the current architecture, the winit event loop is single-threaded, so a panic in one handler kills the entire app. If the audio callback panics (e.g., device unavailable, sample rate mismatch), it could poison the mutex used by the main thread, causing a cascading failure.

### Implementation Guidance
1. **Audit all 26 `.unwrap()` calls** in `audio.rs` and classify:
   - **Safe unwraps:** Internal invariants that should never be violated (e.g., array bounds on known-fixed-size collections) — these can stay as-is with a comment explaining why
   - **Unsafe unwraps:** External operations (device open, lock acquisition, ALSA calls) — convert to `Result` or use `.expect("contextual message")` with error handling

2. **Add `catch_unwind` guard around the CPAL audio callback:**
   ```rust
   let result = std::panic::catch_unwind(|| {
       // audio callback body
   });
   if result.is_err() {
       error!("Audio callback panicked — audio disabled until next restart");
   }
   ```

3. **Add safe mutex locking utility:** Create a `MutexExt` wrapper that recovers from poison:
   ```rust
   pub fn lock_safe(&self) -> Result<MutexGuard<'_, T>, PoisonError> {
       match self.inner.lock() {
           Ok(g) => Ok(g),
           Err(poisoned) => {
               warn!("Audio mutex poisoned — recovering");
               Ok(poisoned.into_inner())
           }
       }
   }
   ```

4. **Update error propagation** — ensure audio errors surface gracefully rather than panicking (e.g., mute the output, log the error, continue video capture)

### Files to Touch
- `core_pipeline/src/audio.rs` — all `.unwrap()` calls, mutex usage in `RingBuffer` and `AudioPipeline`
- May need: utility module for safe mutex locking (optional P2 if it benefits other modules too)

### Known Context
- Audio is behind a feature flag (`#[cfg(feature = "audio")]`) — changes must not affect the default (no-audio) build
- CPAL handles the actual audio I/O; we're wrapping its callbacks safely
- The main concern is preventing audio-related panics from taking down video capture
