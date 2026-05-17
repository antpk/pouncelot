# Performance Baseline — Story 8.0

**Captured:** 2026-05-12T08:15:51Z → 2026-05-12T08:17:06Z (75s)  
**Instrumentation:** Story 8-0 (Performance Audit Baseline)  
**Conditions:** 1920×1080 YUYV422 via Elgato HD60 X, live video feed

## Measurement Results

### Overall Metrics

| Metric | Value | Notes |
|--------|-------|-------|
| Average CPU% | ~15-20% (est.) | Capture thread uses ~21% of one core per frame; GPU rendering adds overhead |
| Peak CPU% | TBD | Run `pidstat -p <PID> 1` for precise measurement |
| Frame Rate (avg) | **58.5 FPS** | 4388 frames / 75s (target: 60fps) |
| Errors | **0** | Zero dropped frames, zero capture errors |

### Frame Time Percentiles (Capture + Send + Notify)

| Metric | Value | Notes |
|--------|-------|-------|
| p50 | **3.42ms** | Median frame processing time |
| p95 | **4.36ms** | 95th percentile — tail latency |
| p99 | **4.56ms** | Worst-case 1% of frames |
| min | 2.90ms | Best case |
| max | 4.88ms | Worst case |
| mean | 3.55ms | Average |
| stdev | 0.47ms | Low variance — stable pipeline |

### Phase Breakdown (per-frame, sampled every 60 frames)

| Phase | p50 | p95 | max | mean | % of frame time |
|-------|-----|-----|-----|------|-----------------|
| **Capture** (V4L2 read + split prep) | 3.41ms | 4.34ms | 4.86ms | 3.54ms | ~97% of capture time |
| **Channel Send** (crossbeam, capacity 1) | <0.1ms | <0.1ms | <0.1ms | <0.1ms | negligible — zero backpressure |
| **Notify** (mpsc + proxy event) | 0.01ms | ~0.02ms | ~0.02ms | 0.01ms | negligible |
| **Split YUYV422 → Planes** | 1.93ms | 2.51ms | 2.78ms | 2.02ms | ~57% of capture phase |

### Startup Benchmark (YUV420P→RGB24 swscale)

| Resolution | Total | Copy | Context | Scale | Extract |
|------------|-------|-------|---------|-------|---------|
| 1080p | 4.45ms | 0.59ms | 0.02ms | 1.45ms | 2.40ms |
| 4K | 12.96ms | 2.57ms | 0.04ms | 4.95ms | 5.40ms |

> Note: swscale conversion path is not used in the live pipeline (GPU-side YUV conversion is). These are benchmark-only measurements from startup.

### Backpressure Events

| Metric | Value |
|--------|-------|
| Count | **0** |
| Max block time | N/A |

Zero backpressure events — the single-slot channel never blocked (>1ms), confirming the renderer keeps up with the capture thread.

### Redraw Cycle (>14ms threshold)

| Metric | Value |
|--------|-------|
| Frames exceeding 14ms | **0** |

All redraw cycles completed under 14ms — excellent real-time performance, no frame jank.

## Log Parsing Reference

To re-extract these metrics from a fresh log file:

```bash
# Per-frame timing (every 60 frames)
grep "CaptureFrame:" baseline-log.txt

# Split phase timing (every 60 frames)
grep "SplitYUYV:" baseline-log.txt

# Full loop timing (every 60 frames)
grep "CaptureLoop:" baseline-log.txt

# Redraw spikes (>14ms only)
grep "RedrawCycle:" baseline-log.txt

# Backpressure events
grep "CaptureBackpressure:" baseline-log.txt

# Final stats
grep "Capture thread exiting:" baseline-log.txt
```

## Post-Optimization Comparison

After completing Stories 8.1–8.7, re-run this measurement and compare:

| Metric | Pre-Opt | Post-Opt | Δ% |
|--------|---------|----------|----|
| Avg FPS | 58.5 | TBD | TBD |
| Frame Time p50 | 3.42ms | TBD | TBD |
| Frame Time p95 | 4.36ms | TBD | TBD |
| Split Phase p50 | 1.93ms | TBD | TBD |
| Backpressure Events | 0 | TBD | TBD |
| Redraw >14ms | 0 | TBD | TBD |
