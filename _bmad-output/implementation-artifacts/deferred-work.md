# Deferred Work Items

## Deferred from: code review of story 6-2-gpu-accelerated-frame-pipeline (2026-05-05)

- **RGBA8 allocation churn** — `Renderer::create_texture()` allocates `width × height × 4` bytes per frame for RGB→RGBA conversion. At 1080p@60fps: ~500 MB/s allocation. Optimize with pre-allocated buffer pool.
- **FPS throttling imprecision** — `thread::sleep(frame_interval - elapsed)` has ±10-20% variance due to OS timer granularity. Consider using a more precise timer or frame-accurate scheduling.
- **No duplicate frame prevention** — If FFmpeg decoder returns the same frame twice, both are rendered. Add frame counter or timestamp comparison in capture thread.
- **Benchmark results not stored** — `run_benchmarks()` logs results but doesn't persist them. Consider writing to a file or storing in config for regression tracking.
