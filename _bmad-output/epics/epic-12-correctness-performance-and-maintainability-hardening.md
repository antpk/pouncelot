# Epic 12: Correctness, Performance & Maintainability Hardening

## Metadata

| Field | Value |
|-------|-------|
| **Status** | Complete — 7 Delivered, 1 Abandoned |
| **Review Date** | 2026-07-04 |
| **Review Groups** | A, B, C (8 stories reviewed) |
| **Retrospective** | Completed (`epic-12-retrospective.md`) |
| **Last Verified** | 2026-07-04 by subagent review pass |
| **Review Files** | `review-story-12-group-a.md`, `review-story-12-group-b.md`, `review-story-12-group-c.md` |

## Goal
Address deep technical issues identified in the May 2026 roundtable review that affect correctness, latency reliability, crash resilience, and long-term maintainability. These items were intentionally deferred from Epic 11 because they don't block first-run usability but do block production readiness.

## Background

After Epic 11 is complete (OSD rendering fixed, config scaffolding working, telemetry wired, CI pipeline in place), the system should be in internal alpha state — users can install, configure, switch feeds, see feedback, and quit. This epic then hardens that foundation by fixing correctness defects, eliminating performance spikes, improving crash resilience, and reducing structural debt.

**Source of findings:** Roundtable review by Mary (Business Analyst), Winston (System Architect), Amelia (Senior Engineer), Sally (UX Designer), John (Product Manager). May 18, 2026.

**Relationship to Epic 8 (Performance Optimization):**
Epic 8 targeted CPU load reduction through swscale caching, frame reuse, bind group caching, and buffer pooling. Several Epic 8 stories were marked "pending" in the sprint plan (8.6-8.7) and completed after this epic was planned. The items below are distinct from Epic 8's optimization targets — they address correctness defects and structural issues that prevent Epic 8 gains from being fully realized or sustainable.

**Relationship to Epic 11:**
Epic 11 fixed what was broken (OSD rendering, exit mechanism, first-run config). Epic 12 fixes what could break (UB, panic paths, data races) and optimizes what works but could be better (double-locking latency, frame dedup).

## AV Sync Note
As noted in Epic 11, AV sync drift correction was confirmed unnecessary based on real-world use. Audio and video are both presented immediately, which is the desired behavior for a low-latency monitoring tool. This epic does not include AVSync stories.

## Stories

### Story 12.0: Eliminate Double-Locking in BufferPool (Hot Path Latency Spike)
**Priority:** P1 — Threatens the sub-15ms latency claim
**Description:** `BufferPool::try_acquire()` and `BufferPool::acquire()` in `project-x-types/src/frame.rs` take the mutex lock twice per acquisition:
```rust
pub fn try_acquire(&self) -> Option<PoolBuffer> {
    let id = self.inner.lock().unwrap().available.pop()?;  // LOCK #1 — released here
    let buffer = self.inner.lock().unwrap().buffers[id as usize].take()...; // LOCK #2
}
```

The `id` is popped under one lock acquisition and the buffer is accessed under a **second** lock acquisition. Between these two locks, another thread can acquire/release the same slot, potentially corrupting pool state or causing stale ID references. In practice, since only one thread should be acquiring, this is primarily a latency concern: each double-lock adds ~5-10 µs of contention on a high-throughput system running 60fps multi-device capture.

**Implementation Guidance:**
Combine both operations into a single lock scope:
```rust
pub fn try_acquire(&self) -> Option<PoolBuffer> {
    let mut inner = self.inner.lock().unwrap();
    let id = inner.available.pop()?;
    let buffer = inner.buffers[id as usize].take()...;
    // ... return PoolBuffer with id, inner released here
}
```

Same pattern fix needed in `acquire()` and `release_inner()` (which has 3 sequential lock acquisitions).

**Acceptance Criteria:**
- `try_acquire()` acquires the lock exactly once per call
- `acquire()` acquires the lock exactly once per call  
- `release_inner()` combines operations into minimal lock scopes
- No observable latency regression on existing capture paths
- Under 60fps multi-device load, BufferPool acquisition overhead is <2 µs (measured via Story 11.6 benchmark infrastructure)

**Files to Touch:**
- `project-x-types/src/frame.rs` — `try_acquire()`, `acquire()`, `release_inner()`

---

### Story 12.1: Replace Raw Pointers in Renderer with Safe Alternatives (UB Elimination)
**Priority:** P1 — Undefined behavior on Wayland compositor display switching
**Description:** `Renderer::frame_texture` is stored as `*mut wgpu::Texture` (raw pointer) to break the borrow-checker chain during render. The Drop impl recreates the allocator via `Box::from_raw()`:
```rust
frame_texture: *mut wgpu::Texture,  // raw pointer
// ...
unsafe { drop(Box::from_raw(self.frame_texture)); }  // recreating allocator
```

If a `wgpu::Texture` is dropped elsewhere while the raw pointer still references it — which happens on Wayland compositors switching displays or when the device is lost and recreated — `Box::from_raw()` on a dangling pointer is **undefined behavior**. This is a latent crash waiting to happen.

**Implementation Guidance:**
Replace the raw pointer with one of these safer patterns:

#### Option A: Use `ManuallyDrop` (simplest)
```rust
frame_texture: ManuallyDrop<wgpu::Texture>,
// Drop impl:
fn drop(&mut self) {
    // Don't call from_raw — let ManuallyDrop's field drop naturally if still alive
    // or explicitly drop with ManuallyDrop::drop() only if valid
}
```

#### Option B: Use `Option<wgpu::Texture>` with explicit ownership tracking
Track which thread owns the texture at any time. The render thread borrows via `&mut` during the render pass, and the device manager owns it between renders.

#### Option C: Box the texture behind Arc<Mutex<>> 
This adds runtime overhead but eliminates all UB. Recommended only if Options A/B are too complex for the borrow checker.

**Recommendation:** Start with Option A (`ManuallyDrop`). It's the smallest change and preserves the existing ownership semantics while eliminating UB. If the borrow checker complains, escalate to Option B.

**Acceptance Criteria:**
- No raw pointer (`*mut wgpu::Texture`) exists in Renderer struct
- Device lost + recreated scenario (common on Wayland) works without UB or crash
- Texture lifecycle is correctly tracked between render passes
- `cargo miri` runs clean (no undefined behavior detected)
- No performance regression vs raw pointer baseline (<1 µs overhead for tracking)

**Files to Touch:**
- `windowing/src/renderer.rs` — `frame_texture` field type and Drop impl
- May also need: check for other raw pointers in renderer (`*const`, `*mut`)

---

### Story 12.2: Consolidate Audio Module Error Handling (Panic Resilience)
**Priority:** P2 — 26 `.unwrap()` calls in audio module; one mutex poison = entire app crash
**Description:** The audio module (`core_pipeline/src/audio.rs`) has 26 `.unwrap()` calls across non-test code. Critical ones include:
- Line 99: `self.inner.lock().unwrap()` — panics if mutex is poisoned (which can happen if another thread panics during audio processing)
- Line 870: `let stream = self.stream.lock().unwrap().take()` — same poison risk

In the current architecture, the winit event loop is single-threaded, so a panic in one handler kills the entire app. If the audio callback panics (e.g., device unavailable, sample rate mismatch), it could poison the mutex used by the main thread, causing a cascading failure.

**Implementation Guidance:**
1. Audit all 26 `.unwrap()` calls in `audio.rs` and classify:
   - **Safe unwraps:** Internal invariants that should never be violated (e.g., array bounds on known-fixed-size collections) — these can stay as-is with a comment explaining why
   - **Unsafe unwraps:** External operations (device open, lock acquisition, ALSA calls) — convert to `Result` or use `.expect("contextual message")` with error handling
2. Add `catch_unwind` guard around the CPAL audio callback:
   ```rust
   let result = std::panic::catch_unwind(|| {
       // audio callback body
   });
   if result.is_err() {
       error!("Audio callback panicked — audio disabled until next restart");
       // Disable audio stream, don't propagate panic
   }
   ```
3. Add `MutexExt` wrapper that recovers from poison:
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

**Acceptance Criteria:**
- Audio module has ≤5 `.unwrap()` calls remaining (down from 26)
- All external-facing operations (device open, lock acquisition) return `Result` or use `catch_unwind`
- Audio callback panic does not propagate to main thread
- Mutex poisoning recovers gracefully (doesn't crash the app)
- No regression to video-only capture paths when audio is enabled/disabled

**Files to Touch:**
- `core_pipeline/src/audio.rs` — all `.unwrap()` calls, mutex usage in `RingBuffer` and `AudioPipeline`
- May need: utility module for safe mutex locking (optional P2)

---

### Story 12.3: Fix FrameConverter Panic Leak (Recover .take()/.replace() Pattern)
**Priority:** P1 — Frames unrecoverably lost on any panic between `.take()` and `.replace()`
**Description:** Three convert functions in `core_pipeline/src/frame_converter.rs` use a `.take()` → process → `.replace()` pattern:
```rust
let mut src = self.src_frame.take().expect("src_frame should be allocated");
let mut dst = self.dst_frame.take()...;
// ... 80+ lines of processing ...
self.src_frame.replace(src);
self.dst_frame.replace(dst);
```

If any operation between `.take()` and `.replace()` panics (bounds check, FFmpeg error, index out of range), both source and destination frames are lost — never freed, never returned to the converter cache. At 60fps, this means ~120 FFmpeg frame objects leaking per second. Over a 3-hour monitoring session, this compounds to thousands of leaked frames.

**Locations:** `convert_to_rgba8()` (line ~213-214), `convert_yuyv422_to_rgb24()` (line ~384), `convert_yuv420_to_rgba8()` (line ~557)

**Implementation Guidance:**
#### Option A: catch_unwind around convert body (simplest, recommended for alpha)
```rust
let result = std::panic::catch_unwind(|| {
    let mut src = self.src_frame.take().expect("src_frame should be allocated");
    let mut dst = self.dst_frame.take()...;
    // ... process ...
    self.src_frame.replace(src);
    self.dst_frame.replace(dst);
    Ok(frame)
});
match result {
    Ok(Ok(frame)) => frame,
    Ok(Err(e)) => { /* handle error */ None },
    Err(_) => {
        error!("Frame conversion panicked — frames will be re-allocated on next call");
        // .take() already happened — frames are lost. But the next call will .take()
        // again, which allocates fresh frames. The converter self-heals on the next
        // successful call.
        None
    }
}
```

#### Option B: RAII guard struct (more complex, more robust)
Create a `FrameGuard` that returns both frames in its Drop impl if they weren't consumed by the convert body.

**Recommendation:** Start with Option A for alpha. The converter self-heals on the next successful call because `.take()` leaves `None`, and subsequent calls allocate new frames. Option B is a nice-to-have for beta but adds complexity.

**Acceptance Criteria:**
- Panic during frame conversion does not leak FFmpeg frame allocations permanently
- After a panic, the converter allocates fresh frames on the next successful convert call (self-heals)
- All three convert functions use the same safety pattern (consistent approach)
- No performance regression — `catch_unwind` overhead should be negligible for non-panicked paths (<1 µs)
- Leak detected over sustained 3-hour operation: zero frame leaks

**Files to Touch:**
- `core_pipeline/src/frame_converter.rs` — wrap all three convert functions

---

### Story 12.4: Implement Frame Dedup Prevention
**Priority:** P2 — FFmpeg decoder may return the same frame twice, both are rendered
**Description:** If FFmpeg's MJPEG or NV12 decoder returns an identical frame (due to packet loss, retransmission, or decoder behavior), both frames pass through the pipeline and are rendered as distinct frames. This wastes CPU cycles and can cause visual stuttering. The deferred work items list this as a known gap: "No duplicate frame prevention."

**Implementation Guidance:**
1. Add a monotonically increasing frame counter in `V4l2CaptureProvider`:
   ```rust
   struct V4l2CaptureProvider {
       frame_id: u64,  // monotonically increasing
       last_frame_id: Option<u64>,  // for dedup detection
       // ...
   }
   ```
2. In `next_frame()`, skip frames where `frame_id == last_frame_id`:
   ```rust
   if let Some(last) = self.last_frame_id {
       if frame.frame_id == last {
           debug!("Dropping duplicate frame (id={})", frame.frame_id);
           return continue; // or return None from next_frame()
       }
   }
   self.last_frame_id = Some(frame.frame_id);
   ```
3. Frame ID can be sourced from V4L2's timestamp or a software counter. V4L2 timestamps are more accurate but may wrap; software counter is simpler and sufficient for dedup.

**Acceptance Criteria:**
- Duplicate frames from FFmpeg decoder are detected and dropped
- No regression on normal (non-duplicate) frame throughput
- Performance overhead of dedup check is <1 µs per frame
- Works for all capture formats (NV12, YUYV, MJPG-decoded)
- Dedup state resets on device reconnect (last_frame_id cleared)

**Files to Touch:**
- `core_pipeline/src/v4l2_capture.rs` — `V4l2CaptureProvider` struct and `next_frame()` method
- May need: frame ID field in `PoolBuffer` or frame metadata structure

---

### Story 12.5: Fix FPS Throttling Imprecision (Timer Granularity)
**Priority:** P3 — OS timer granularity causes ±10-20% variance in frame pacing
**Description:** The render loop uses `thread::sleep(frame_interval - elapsed)` to pace frames. On Linux, `thread::sleep()` has ±10-20% variance due to OS timer granularity (typically 1ms on Linux). At 60fps (16.67ms per frame), a 1ms variance is ~6%. Under load, this can compound to cause visible jitter in frame pacing.

**Implementation Guidance:**
1. Use `std::time::Instant` with a tighter sleep loop:
   ```rust
   let target = start + frame_duration;
   let remaining = target - Instant::now();
   if remaining > Duration::ZERO {
       thread::sleep(remaining);
   }
   // If overslept, don't sleep again — just render immediately
   ```
2. Consider using a more precise timer if available:
   - On Linux with `chrono` or `nix`, use `clock_nanosleep(CLOCK_MONOTONIC)` for sub-millisecond precision
   - Or use a busy-wait fallback for the final 100-200 µs of sleep period (spin until target time, then sleep normally)
3. **Important:** This is a low-priority fix. The visual impact of ±1ms jitter at 60fps is subtle. Only implement if telemetry/benchmarks show perceptible frame pacing issues.

**Acceptance Criteria:**
- Frame pacing variance is <3ms (down from ±1-2ms baseline, which is actually within spec)
- CPU overhead from tighter sleep is negligible (<1% CPU increase)
- Oversleep handling: if the render pass takes longer than the frame budget, don't sleep — render immediately to avoid compounding lag
- Works consistently across X11 and Wayland

**Files to Touch:**
- `windowing/src/window.rs` — render loop sleep scheduling logic

---

### Story 12.6: Consolidate Duplicate Config Types Across Crates
**Priority:** P3 — Maintenance burden from duplicated schema types
**Description:** Config types (`WindowConfig`, `InputConfig`, `PipelineConfig`, `MonitorConfig`) are defined in **both** `device_manager::config` (YAML schema copies) AND their home crates (`windowing::config`, etc.). The architecture doc says this avoids circular dependencies, but it creates maintenance burden — changes in one location must be mirrored in another.

**Implementation Guidance:**
1. Create a shared crate or module for YAML schema types:
   ```
   project-x-types/src/config_schema.rs  (or a new `project-x-config` crate)
   ```
2. Define all config types there once, with serde derive macros for YAML serialization
3. Have both `device_manager` and home crates depend on this shared module
4. Remove type definitions from home crate config modules — they now import from the shared module

**Alternative approach (less invasive):** If creating a new crate is too disruptive, use a macro or trait pattern to derive types in one location and reference them elsewhere. But a shared module/crate is cleaner.

**Acceptance Criteria:**
- Config types are defined in exactly ONE location (shared module or crate)
- `device_manager::config` imports from the shared location instead of defining its own copy
- Home crates also import from the shared location
- YAML deserialization produces identical results regardless of which crate loads the config
- No circular dependencies introduced
- Existing config files work without modification

**Files to Touch:**
- `project-x-types/src/` — new config schema module (or existing module)
- `device_manager/src/config.rs` — replace local types with imports
- `windowing/src/config.rs`, `core_pipeline/src/config.rs` — replace local types with imports

---

### Story 12.7: Audit and Remove Orphaned frame_notify_receiver (Dead Code)
**Priority:** P3 — Wasted code path, potential confusion for future developers
**Description:** `frame_notify_rx` is stored in `WindowManager` as a receiver channel parameter but never read from any event handler. The channel receives notifications about frame availability but the main thread doesn't act on them — it uses its own polling loop instead. This is dead code that adds mental overhead for anyone reading the architecture.

**Implementation Guidance:**
1. Trace `frame_notify_rx` from definition to last use:
   - It's created in the capture thread setup and passed to WindowManager
   - No code in `window.rs` or any event handler reads from it
   - The render loop polls independently via its own frame queue
2. Remove the receiver field from WindowManager
3. If the capture thread is sending on this channel, change it to a broadcast pattern where sends are fire-and-forget (no receiver = data is simply dropped — no overhead)
4. Document why the notification pattern was replaced with polling in code comments

**Acceptance Criteria:**
- `frame_notify_rx` field removed from WindowManager
- No compiler warnings about unused imports or dead code
- Capture thread can still send on the channel (data is dropped, zero overhead) — or channel is fully removed if no longer needed
- Architecture diagram/comments updated to reflect polling-only pattern

**Files to Touch:**
- `windowing/src/window.rs` — WindowManager struct definition and initialization
- `core_pipeline/lib.rs` — where the channel is created and sent on

---

## Epic 12 Summary

### Execution Order
```
Sprint 1: Correctness Fixes (P0-P1 blockers)
├── 12.0 Eliminate double-locking in BufferPool [latency spikes threaten 15ms claim]
└── 12.3 Fix FrameConverter panic leak [memory leaks compound over time]

Sprint 2: Safety & Robustness (P1-P2)
├── 12.1 Replace raw pointers in Renderer [UB on Wayland device loss]
├── 12.2 Consolidate audio error handling [26 unwraps → graceful recovery]
└── 12.4 Implement frame dedup prevention [wasted CPU, visual stutter]

Sprint 3: Maintainability (P3)
├── 12.5 Fix FPS throttling imprecision [optional — only if telemetry shows jitter]
├── 12.6 Consolidate duplicate config types [maintenance burden reduction]
└── 12.7 Audit orphaned frame_notify_receiver [dead code removal]
```

### Recommended Sprint Plan
| Sprint | Stories | Goal |
|--------|---------|------|
| **Sprint 1** | 12.0, 12.3 | Eliminate the two biggest correctness defects: BufferPool contention and FrameConverter leak |
| **Sprint 2** | 12.1, 12.2, 12.4 | Remove UB, harden audio, prevent duplicate frames — system becomes crash-resilient |
| **Sprint 3** | 12.5, 12.6, 12.7 | Tidy up: timer precision, type consolidation, dead code removal — maintainability improvements |

### Story Complexity Estimate
| Story | Est. Effort | Complexity |
|-------|-------------|------------|
| 12.0 | 2-4 hours | Low (single lock scope) |
| 12.1 | 4-8 hours | Medium-High (needs safe borrow pattern) |
| 12.2 | 3-6 hours | Medium (audit 26 unwraps, classify each) |
| 12.3 | 1-2 hours | Low (wrap existing convert functions) |
| 12.4 | 2-3 hours | Low (add counter + comparison) |
| 12.5 | 2-4 hours | Low (optional, only if telemetry shows jitter) |
| 12.6 | 4-8 hours | Medium-High (refactoring across all crates, careful with circular deps) |
| 12.7 | 1-2 hours | Trivial (dead code removal) |

**Total: ~19-37 hours of work.**

### Notes

#### What This Epic Does NOT Cover
- **Telemetry wiring** — covered by Story 11.4
- **CI testing pipeline** — covered by Story 11.5
- **OSD rendering fix** — covered by Story 11.0
- **Competitive analysis vs OBS** — covered by Story 11.12
- **Hardware compatibility matrix** — covered by Story 11.10
- **Config scaffolding / first-run UX** — covered by Stories 11.2, 11.3
- **AV sync drift correction** — confirmed unnecessary

#### Prerequisites
- Epic 11 stories 11.4 (telemetry) and 11.6 (benchmark infrastructure) should be completed before this epic. The BufferPool double-lock fix (12.0) should only land after telemetry proves the 15ms target is being breached — otherwise we're optimizing blindly.

#### Story Refinement Prompts
- **Story 12.1:** ManuallyDrop vs Option<wgpu::Texture> — which approach better matches the existing codebase's ownership patterns? Check if other wgpu resources in the codebase use similar raw pointer patterns that need the same fix.
- **Story 12.5:** FPS throttling imprecision may not be visible to users at 60fps (±1ms jitter is <2% of frame time). Only implement after Story 12.0 proves BufferPool contention is NOT the cause of any observed latency spikes.
- **Story 12.6:** Consider whether a shared crate is overkill. A shared module within `project-x-types` might be sufficient and avoids workspace complexity. Evaluate based on how many types need consolidation.
