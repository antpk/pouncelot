# Story 11.12: Competitive Analysis — Project X vs OBS

## Story
**ID:** 11.12
**Key:** 11-12-competitive-analysis-and-roadmap
**Title:** Competitive analysis comparing project-x against OBS for positioning and differentiation
**Status:** ready-for-dev
**Priority:** P2 — Positioning validated against OBS (needs real benchmark data)
**Estimated Effort:** Medium (4–8h)
**Dependencies:** 11.6 (Fix Benchmark Infrastructure — needs real benchmark data)

## Acceptance Criteria
- [ ] Feature comparison table: project-x vs OBS (and optionally VLC, ffplay, custom FFmpeg pipelines)
- [ ] Performance comparison: CPU%, latency, memory usage at equivalent resolutions/framerates
- [ ] Architecture analysis: how each tool handles V4L2 capture, frame conversion, rendering
- [ ] Identified differentiation points — where project-x is clearly superior
- [ ] Documented limitations — where OBS (or alternatives) still has advantages
- [ ] Roadmap recommendations based on competitive gaps

## Description
For beta readiness, we need to understand how project-x stacks up against established solutions — primarily OBS Studio. This analysis validates the product positioning and identifies features where we're competitive or superior. It should be grounded in actual benchmark data from Story 11.6 (Fix Benchmark Infrastructure).

### What to Compare
1. **OBS Studio** — The primary competitor. Known for low-latency V4L2 capture, multi-source mixing, recording, streaming.
2. **VLC / ffplay** — Simple players that can open V4L2 devices, useful baseline comparisons.
3. **Custom FFmpeg pipelines** — CLI-only alternatives that power users might build.

### Comparison Dimensions
| Dimension | What to Measure |
|-----------|----------------|
| CPU Usage | Measured via `top`/`htop` or perf counters at 1080p60, 1440p60 |
| Latency | Frame capture-to-render time (ms), should be <15ms per PRD |
| Memory Usage | RSS footprint during sustained operation |
| Ease of Setup | First-time user experience: install → configure → see video |
| Feature Set | Feed switching, OSD, config persistence, multi-device support |
| Reliability | Crash frequency under sustained (3+ hour) operation |

### Implementation Guidance
1. **Gather benchmark data first** — Use Story 11.6's benchmark infrastructure to collect:
   - CPU usage at various resolutions/framerates
   - Frame latency measurements (PipelineEnd timestamps from Story 11.4 telemetry)
   - Memory profiling over sustained operation
   
2. **Research OBS approach** — Study how OBS handles V4L2 capture, its frame conversion pipeline, and rendering. Key questions:
   - Does OBS use hardware decoding (NVENC/VAAPI) for MJPEG/NV12?
   - What frame format does OBS prefer internally?
   - How does OBS handle multi-device concurrent capture?

3. **Document findings** — Create a structured comparison document. This is primarily a documentation/research deliverable, not code changes.

4. **Identify differentiation** — Focus on where project-x wins:
   - Minimal footprint (single-purpose monitoring tool)
   - Sub-15ms latency (OBS is typically 50-200ms due to its architecture)
   - Decorationless display mode (kiosk/monitoring use case)
   - Rust-based performance and memory safety

### Deliverable
Create a document (`docs/competitive-analysis.md` or similar) with:
- Feature comparison table
- Performance benchmarks (with methodology section)
- Architecture comparison
- Differentiation analysis
- Recommendations for roadmap priorities

### Files to Touch
- `docs/` — create competitive analysis document
- Potentially: `baseline-performance.md` (update with new benchmark data from 11.6)
