# Deferred Work Items

## Deferred from: code review of story 6-2-gpu-accelerated-frame-pipeline (2026-05-05)

- **RGBA8 allocation churn** — `Renderer::create_texture()` allocates `width × height × 4` bytes for RGB→RGBA conversion. At 1080p@60fps: ~500 MB/s. Optimize with pre-allocated buffer pool.
- **FPS throttling imprecision** — `thread::sleep(frame_interval - elapsed)` has ±10-20% variance from OS timer granularity. Consider a more precise timer or frame-accurate scheduling.
- **No duplicate frame prevention** — FFmpeg decoder may return the same frame twice; both are rendered. Add frame counter or timestamp comparison in capture thread.

## Deferred from: May 2026 roundtable review (Epic 11)

> **Note:** Items below have been captured as Epic 11 stories. They are deferred until those stories are picked up.

- **Benchmark results not stored** — `run_benchmarks()` logs results but doesn't persist them. → Covered by **Story 11.6** (fix benchmark infrastructure)
- **Telemetry never wired through** — `PipelineEnd` stage missing, `report_to_stdout()` dead code. → Covered by **Story 11.4** (complete telemetry FR14)
- **OSD rendering broken** — egui shapes tessellated but never submitted to GPU. → Covered by **Story 11.0** (fix OSD rendering)

## Deferred from: May 2026 roundtable review (Epic 12)

> **Note:** Items below have been captured as Epic 12 stories. They are deferred until Epic 11 is complete.

- **Double-locking in BufferPool** — latency spikes (~5-10 µs/frame on hot path). → Covered by **Story 12.0**
- **Raw pointer UB in Renderer** — `*mut wgpu::Texture` via `Box::from_raw()`. → Covered by **Story 12.1**
- **26 unwraps in audio module** — mutex poison crash risk. → Covered by **Story 12.2**
- **FrameConverter .take()/.replace() leak** — frames lost on panic (3 locations). → Covered by **Story 12.3**
- **No duplicate frame prevention** — FFmpeg may return same frame twice. → Covered by **Story 12.4**
- **FPS throttling imprecision** — ±1-2ms sleep variance at 60fps. → Covered by **Story 12.5**
- **Type duplication across crates** — config types defined in multiple locations. → Covered by **Story 12.6**
- **Orphaned frame_notify_receiver** — dead code, never read. → Covered by **Story 12.7**

## Deferred from: code review of story 11-4-complete-telemetry-implementation (2026-05-20)

- **Conditional cfg parameter creates divergent API** — `create_capture_for_feed` and `spawn_capture_thread` signatures change based on `#[cfg(feature = "telemetry")]`. Pre-existing pattern in codebase but worth considering a unified signature with `Option<T>` in follow-up.
- **Empty telemetry feature gate** — core_pipeline's `telemetry = []` is an empty feature list with no dependency protection for future additions (chrono, serde_json etc.). Fragile if someone adds a dep to the module without updating the feature gate.
- **Duplicated Stage enum drift risk** — both `core_pipeline::telemetry::Stage` and `windowing::telemetry::Stage` define identical enums. A new variant in one crate could silently diverge from the other, causing silent drops in callback matching.

## Still Open — Not Yet Captured as Epic Stories

> These were identified in the roundtable review but intentionally deferred beyond both Epics 11 and 12:
> - None at this time. All roundtable findings have been captured.

## Deferred from: code review of story 11-5-add-ci-testing-pipeline (2026-05-20)

- **wgpu/EGL compatibility in Xvfb** — Xvfb provides only X11, no Vulkan/EGL; wgpu tests may fail to find a GPU adapter. Pre-existing issue unrelated to CI pipeline changes.

---
*Last updated: 2026-05-20 (Epic 11 story 11.5 review findings added)*

## Deferred from: code review of story 11-7-fix-v4l2-g-control-ioctl-number (2026-05-20)
- **No integration test coverage for get_ext_control/set_ext_control** — Tests cover ctrl_class_for_id in isolation but never verify actual ioctl construction with correct ctrl_class. Pre-existing issue not caused by this change.

## Deferred from: code review of story 11-7 and 11.8 (2026-05-21)

**[Review][Defer] get_ext_control() does not check v4l2_ext_control.error field after successful ioctl** — A successful VIDIOC_G_EXT_CTRLS ioctl doesn't guarantee the kernel wrote back a valid value; individual controls may silently fail while returning success. Requires the Rust bindings to expose the `error` field of `v4l2_ext_control` (the local struct definition was recently updated with this field, so this can be revisited after bindings are regenerated). Pre-existing issue not caused by stories 11-7/11.8.

**[Review][Defer] Copy loop source range not bounds-checked against yuv_data.len()** — The destination side of copy_from_slice uses saturating_sub for safety, but the source slice `&yuv_data[src_start..src_start + copy_len]` could panic if stride values exceed actual buffer size. Pre-existing issue.

**[Review][Defer] ensure_frames partial failure leaves converter in inconsistent state** — If src.alloc() succeeds but dst.alloc() panics/fails, the converter is left with one allocated and one None frame. Violates the invariant that both frames are either allocated or both deallocated. Low practical risk (OOM during frame alloc is extremely rare). Pre-existing issue.

**[Review][Defer] No sustained-operation leak test under panic=abort mode** — The FrameGuard pattern cannot prevent frame loss under `panic="abort"` since abort panics don't run Drop. The bounds-checking defense is sound in theory but untested for real-world corrupted/MJPEG failure scenarios. Should be tested with continuous capture + hardware disconnect stress. Pre-existing requirement gap from Epic 11 spec.

## Deferred from: code review of story 12-0 (2026-05-21)

- **try_acquire() race condition** (pre-existing bug): The old two-lock pattern in `try_acquire()` could panic under concurrent access if another thread released the same buffer ID between Lock#1 release and Lock#2 acquisition. FIXED by this change — single lock scope makes pop-and-take atomic.
- **release_inner() gap** (pre-existing bug): Between setting `buffers[id]` and pushing to `available`, there was a theoretical interleaving window where concurrent acquire could find inconsistent state. FIXED by this change — all 3 ops now under single lock.

## Deferred from: code review of story 12-3-fix-frameconverter-panic-leak (2026-05-21)
- `FrameGuard::drop` empty body — could use doc comment explaining why `mem::forget` is used (Blind Hunter finding: "Empty Drop vs spec language")
- No test for double-take / double-restore (defense-in-depth) — Rust borrow checker prevents actual misuse but no unit test exercises this path (Blind Hunter BUG-7 + Edge Case Hunter #3)
- Frame stride underflow in YUYV422 copy — could panic on rare FFmpeg configs where stride < expected buffer size (Edge Case Hunter #6)
- Integer overflow risk on 32-bit targets with large dimensions in `convert_yuyv422_to_yuv420p` (Edge Case Hunter #7)
- Memory waste from oversized frames after error path — 9999×9999 conversion allocates ~300MB that persists for subsequent small conversions (Edge Case Hunter #8)

## Deferred from: code review of story 12-5-fix-fps-throttling-imprecision (2026-05-21)
- **`errors > 10` count never resets on success** — pre-existing bug; single error early in thread lifetime counts toward the 11-error death threshold for all future errors. Should reset `errors = 0` on successful capture.
- **fps=1 edge case** — at 1fps target interval is 1000ms; a single fast frame gives ~950ms of sleep credit which is meaningless for real-time video pacing. Tests only cover 30/60/120fps.
- **Sub-ms precision loss at non-standard frame rates** — `Duration::from_secs_f64(1/fps)` truncates nanosecond remainder on every cycle; over 10,000 frames this accumulates into measurable timing bias. Inherent to Duration approach but worth documenting.
