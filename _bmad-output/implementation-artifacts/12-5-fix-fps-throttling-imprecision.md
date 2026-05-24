# Story 12.5: Fix FPS Throttling Imprecision

## Story
**ID:** 12.5
**Key:** 12-5-fix-fps-throttling-imprecision
**Title:** Fix FPS throttling imprecision — improve frame pacing accuracy
**Status:** ready-for-dev
**Priority:** Low — Optional, only if telemetry shows jitter issues
**Estimated Effort:** Low (2–4h)
**Dependencies:** None

## Acceptance Criteria
- [ ] Frame pacing variance reduced below 1ms at target framerate
- [ ] Configurable target FPS respected within ±0.5ms tolerance
- [ ] No regression to frame throughput — frames still arrive as fast as the pipeline allows (throttling only caps, doesn't cap below)
- [ ] Tested with telemetry data from Story 11.4/11.6

## Description
The current FPS throttling mechanism may have imprecision that causes frame pacing jitter. At 60fps, frames should arrive every ~16.67ms ±1ms. If the current implementation has larger variance (e.g., ±2-3ms), this manifests as subtle visual stuttering even when the average framerate is correct.

### Context from Epic 12
"This is optional — only implement after Story 12.0 proves BufferPool contention is NOT the cause of any observed latency spikes." If BufferPool double-locking (Story 12.0) resolves all jitter, this story may not be needed.

### Implementation Guidance
1. **Audit current throttling** — Examine how the frame pacing works in the event loop (`ControlFlow::WaitUntil` with what interval?):
   ```rust
   event_loop.run(move |event, _, control_flow| {
       *control_flow = ControlFlow::WaitUntil(Instant::now() + target_interval);
       // ... process events and render ...
   });
   ```

2. **Profile the timing** — Use the telemetry infrastructure (Story 11.4) to measure actual frame-to-frame intervals over a sustained period. Compute mean, variance, and p99 latency.

3. **Fix imprecision sources:**
   - If using `WaitUntil`, account for drift by accumulating error: track expected next frame time and adjust based on actual render duration
   - Consider using `ControlFlow::Poll` with manual sleep instead of `WaitUntil` if the latter is inaccurate
   - Ensure the render duration is factored into the next interval calculation

4. **Implement adaptive pacing:**
   ```rust
   let target_interval = Duration::from_secs_f64(1.0 / config.pipeline.fps as f64);
   let mut frame_accumulator = Duration::ZERO;
   
   // In event loop:
   frame_accumulator += render_duration;
   let sleep_time = target_interval.saturating_sub(frame_accumulator);
   if sleep_time > Duration::from_millis(1) {
       *control_flow = ControlFlow::WaitUntil(Instant::now() + sleep_time);
   } else {
       *control_flow = ControlFlow::Poll;
   }
   frame_accumulator = Duration::ZERO;
   ```

### Notes
- At 60fps, ±1ms jitter is ~2% of frame time — generally imperceptible unless sustained
- Only implement if telemetry data shows a measurable problem
- Consider this story as part of the "Sprint 3: Maintainability" group in Epic 12's plan
