# Edge Case Hunter Review — spec-capture-dedup-debug-fix

You are performing an exhaustive edge-case analysis of changes to a Rust video capture application. You have read access to the full project.

## Change Summary

File: `cli_interface/src/main.rs` — `spawn_capture_thread()` function

### What changed:
1. **Counter split**: Single `frame_count` → `capture_count` (increments on every capture) + `send_count` (increments only on successful channel send)
2. **Dedup weakening**: Hash sample increased from 64 to 512 bytes; env var `PROJECT_X_DEDUP=0` disables dedup entirely
3. **RGB debug dump**: First 5 frames log the first 12 RGB pixels as R,G,B tuples
4. **Log line fixes**: All log lines now use `capture_count` instead of the old `frame_count`

## Project Context

- Rust video capture pipeline using FFmpeg/swscale for YUV→RGB conversion
- Capture runs in a separate thread, sends frames via bounded crossbeam channel (capacity 2) to main thread
- Main thread renders frames via wgpu + egui overlay
- Target: 60 FPS at 1920x1080
- Each RGB24 frame is 6,220,800 bytes (1920 × 1080 × 3)

## Key Code (after changes)

```rust
let mut capture_count: u64 = 0;
let mut send_count: u64 = 0;
let mut errors: u64 = 0;
let mut last_frame_hash: u64 = 0;
let dedup_enabled = env::var("PROJECT_X_DEDUP").map(|v| v != "0").unwrap_or(true);

loop {
    if shutdown.load(Ordering::Relaxed) { break; }
    let frame_start = std::time::Instant::now();

    match capture_and_convert_rgb(&mut capture) {
        Ok(Some((width, height, rgb_data))) => {
            capture_count += 1;

            // DEBUG logging (first 5 + periodic)
            if capture_count <= 5 || capture_count % 60 == 0 {
                eprintln!("CaptureThread: converted frame {} ...", capture_count, ...);
            }

            // RGB pixel dump (first 5 frames)
            if capture_count <= 5 && rgb_data.len() >= 36 {
                // dumps first 12 pixels as R,G,B tuples
            }

            // Dedup (gated by env var)
            if dedup_enabled {
                let hash_len = std::cmp::min(512, rgb_data.len());
                // ... hash computation ...
                if current_hash == last_frame_hash && send_count > 0 {
                    if capture_count <= 10 {
                        eprintln!("CaptureThread: dedup skip frame {} (hash={})", ...);
                    }
                    continue; // <-- skips frame, does NOT increment send_count
                }
                last_frame_hash = current_hash;
            }

            // Channel send
            if frame_tx.try_send(...).is_err() {
                // channel full, drop frame
            } else {
                send_count += 1;
            }
        }
        Ok(None) => { /* EOF */ }
        Err(e) => { /* error handling */ }
    }

    // FPS pacing
    let elapsed = frame_start.elapsed();
    if elapsed < frame_interval {
        std::thread::sleep(frame_interval - elapsed);
    }
}
```

## Review Instructions

Walk every branching path and boundary condition. Report ONLY unhandled edge cases. Focus on:

1. **Dedup first-frame logic**: The original used `frame_count > 0` to skip dedup on frame 0. Now it uses `send_count > 0`. If the first frame is sent successfully, `send_count` becomes 1 — good. But what if the first frame is dropped (channel full)? Then `send_count` stays 0, and frame 2 would also be exempt from dedup even though frame 1 had a hash computed. Is this correct?

2. **Dedup state after skip**: When a frame is skipped by dedup (`continue`), `last_frame_hash` is NOT updated. This means if frames A, B, C arrive and B is a dup of A, B is skipped. Then C arrives — if C differs from A, it passes. But what about the sequence: A, A, A, B, B, A? Does the hash comparison still work correctly?

3. **Small frame handling**: What if `rgb_data.len() < 36`? The RGB dump is guarded by `>= 36`. What if `< 512`? The hash uses `std::cmp::min(512, rgb_data.len())` — handles it. Any other size-sensitive code?

4. **Counter overflow**: `capture_count` and `send_count` are `u64`. At 60 FPS, that's ~2 billion years before overflow. Not a practical concern, but worth noting.

5. **Env var timing**: `PROJECT_X_DEDUP` is read once at thread start. If the env var changes mid-run (unlikely but possible), dedup behavior won't update. Is this acceptable?

6. **Periodic logging alignment**: The periodic debug log uses `capture_count % 60`. With dedup skips, `capture_count` advances faster relative to real time than `send_count`. Does the periodic logging fire too frequently?

7. **RGB dump String allocation**: The pixel dump creates a new `String` each frame for first 5 frames. Is this allocation acceptable in a hot capture loop?

8. **Interaction with FPS pacing**: When dedup skips a frame, the loop continues immediately and hits the FPS pacing sleep. Could this cause the capture thread to run faster than target FPS during heavy dedup?

Read the actual source files to verify your findings. Report only REAL unhandled edge cases with specific locations.
