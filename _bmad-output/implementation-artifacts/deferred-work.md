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

## Still Open — Not Yet Captured as Epic Stories

> These were identified in the roundtable review but intentionally deferred beyond both Epics 11 and 12:
> - None at this time. All roundtable findings have been captured.

---
*Last updated: 2026-05-18 (Epic 11 review-driven stories added)*
