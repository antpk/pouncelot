# Epic 8: Performance Optimization

## Goal
Reduce CPU load from ~25-28% by eliminating per-frame allocation churn, caching heavy allocations, and removing hot-path I/O.

## Background
Initial analysis identified the event loop architecture as architecturally correct — `ControlFlow::WaitUntil` with proxy-based wakeups is the right pattern for frame-paced rendering. The CPU load stems from work distribution issues:

1. **swscale context recreation** per frame (~150-300 µs/frame)
2. **FFmpeg frame allocation churn** — 4 allocs + 4 frees per conversion (~30-80 µs/frame)
3. **Double RGBA conversion** — YUV→RGB24 then RGB→RGBA in Rust (~50-150 µs/frame)
4. **Hot-path I/O** — `eprintln!` flushes blocking the render thread
5. **Per-frame Vec allocations** — RGB→RGBA, YUYV split buffers

The event loop was a red herring — switching between `Poll` and `Wait` didn't help because the bottleneck is not sleep scheduling; it's thread blocking from heavy processing that defeats the sleep window.

## Stories

| ID | Story | Est. Impact | Complexity | Risk | Dependencies |
|----|-------|-------------|------------|------|--------------|
| 8.0 | Performance Audit Baseline | N/A (measurement) | Low | None | — |
| 8.1 | Cache FFmpeg swscale Context | ~150-300 µs/frame | Low | Low | 8.0 |
| 8.2 | Direct RGBA Output via swscale | ~50-150 µs/frame | Medium | Low-Med | 8.0, 8.1 |
| 8.3 | Reuse FFmpeg Video Frames | ~30-80 µs/frame | Low-Med | Low | 8.1 |
| 8.4 | Remove Hot-Path I/O | ~5-15% CPU | Trivial | None | 8.0 |
| 8.5 | Pre-alloc RGB→RGBA Buffer | ~10-30 µs/frame | Low | Low | 8.2 |
| 8.6 | Cache wgpu Bind Groups | ~5-15 µs/frame | Med-High | Medium | 8.0 |
| 8.7 | Pool YUYV Split Buffers | ~10-20 µs/frame | Low | Low | 8.0 |
| 8.8 | Audit Orphaned frame_notify_receiver | Variable | Low | None | — |

**Total Estimated Impact:** ~245-575 µs/frame saved (~7.5-17.25 ms/s at 30fps), potentially dropping CPU from 25-28% to the low teens or below 10%.

## Execution Order

```
8.0 (baseline) ──→ 8.4 (I/O cleanup, can be done anytime)
                      │
8.1 (cache swscale) ──→ 8.3 (reuse frames) ──→ 8.5 (pre-alloc buffer)
                      │
8.2 (direct RGBA) ──→ 8.5 (depends on 8.2)
                      │
8.6 (cache bind groups) [independent]
8.7 (pool YUYV buffers) [independent]
8.8 (audit orphaned receiver) [independent, do first or last]
```

**Recommended sprint order:**
1. **8.0 + 8.4** — Baseline + quick I/O cleanup (low risk, fast wins)
2. **8.1** — Cache swscale context (biggest win, simplest change)
3. **8.2 + 8.3** — Direct RGBA + frame reuse (medium complexity, good impact)
4. **8.5 + 8.7** — Buffer pooling (low complexity, incremental gains)
5. **8.6** — Bind group caching (highest complexity, smallest win — do last)
6. **8.8** — Orphaned receiver audit (do whenever convenient)

## Verification
- After each story: `cargo test` + visual verification
- After all stories: Re-run baseline measurement from Story 8.0
- Compare before/after CPU%, frame time percentiles, allocation rate

## Notes
- All changes are additive — no architectural shifts required
- The `VideoConverter` struct (introduced in 8.1) is the central refactoring point for stories 8.1-8.5
- Thread safety: `VideoConverter` and `YuvPlanePool` are confined to the capture thread
- If any story proves more complex than estimated, defer and revisit after measuring actual impact
