# Blind Hunter Review — spec-capture-dedup-debug-fix

You are performing a blind adversarial review of the following diff. You have NO access to the spec, no project context docs, and no source code beyond what appears in this diff. Judge the change purely on its own merits.

## Diff Under Review

```diff
--- cli_interface/src/main.rs (before)
+++ cli_interface/src/main.rs (after)

Changes to spawn_capture_thread():

1. Counter rename & split:
   - let mut frame_count: u64 = 0;
   + let mut capture_count: u64 = 0; // Increments on every successful capture+conversion
   + let mut send_count: u64 = 0;   // Increments only on successful channel sends

2. Dedup toggle added:
   + let dedup_enabled = env::var("PROJECT_X_DEDUP").map(|v| v != "0").unwrap_or(true);
   + info!("Capture thread started (target FPS: {}, dedup={})", app_config.pipeline.fps, dedup_enabled);

3. Inside the capture loop (Ok(Some(...)) branch):
   - // DEBUG: trace conversion pipeline
   - if frame_count < 5 || frame_count % 60 == 0 {
   -     eprintln!("CaptureThread: converted frame {} ...", frame_count, ...);
   + capture_count += 1;
   +
   + // DEBUG: trace conversion pipeline
   + if capture_count <= 5 || capture_count % 60 == 0 {
   +     eprintln!("CaptureThread: converted frame {} ...", capture_count, ...);
   + }
   +
   + // DEBUG: dump first 12 RGB pixels for first 5 frames
   + if capture_count <= 5 && rgb_data.len() >= 36 {
   +     let mut pixels = String::new();
   +     for i in 0..12 {
   +         let offset = i * 3;
   +         let r = rgb_data[offset];
   +         let g = rgb_data[offset + 1];
   +         let b = rgb_data[offset + 2];
   +         if i > 0 { pixels.push_str(", "); }
   +         pixels.push_str(&format!("({},{},{})", r, g, b));
   +     }
   +     eprintln!("CaptureThread: RGB dump frame {} first 12px: [{}]", capture_count, pixels);
   + }

4. Dedup logic — sample size increased, gated by toggle:
   - let hash_len = std::cmp::min(64, rgb_data.len());
   + if dedup_enabled {
   +     let hash_len = std::cmp::min(512, rgb_data.len());
   +     ... (hash computation) ...
   +     if current_hash == last_frame_hash && send_count > 0 {
   +         if capture_count <= 10 {
   +             eprintln!("CaptureThread: dedup skip frame {} (hash={})", capture_count, current_hash);
   +         }
   +         debug!("Skipping duplicate frame {}", capture_count);
   +         continue;
   +     }
   +     last_frame_hash = current_hash;
   + }
   - if current_hash == last_frame_hash && frame_count > 0 { ... }

5. Channel send — counter decoupled:
   - frame_count += 1;
   - if frame_count % 60 == 0 { debug!("Capture: {} frames sent", frame_count); }
   + send_count += 1;
   + if send_count % 60 == 0 { debug!("Capture: {} frames sent", send_count); }

6. Log lines updated to use capture_count:
   - "Channel full, dropping frame {}", frame_count
   + "Channel full, dropping frame {}", capture_count

7. Exit messages updated:
   - info!("Capture thread: EOF after {} frames", frame_count);
   + info!("Capture thread: EOF after {} captures, {} sent", capture_count, send_count);
   - info!("Capture thread exiting: {} frames sent, {} errors", frame_count, errors);
   + info!("Capture thread exiting: {} captures, {} sent, {} errors", capture_count, send_count, errors);
```

## Review Instructions

Identify every bug, logic error, race condition, performance issue, security concern, and design flaw. Be aggressive — assume the code is wrong until proven otherwise. Focus on:

1. **Logic correctness**: Does the counter split make sense? Are there off-by-one or stale-state issues?
2. **Dedup behavior**: Is the new condition `send_count > 0` (replacing `frame_count > 0`) correct for the "skip first frame" intent?
3. **Performance**: Does hashing 512 bytes instead of 64 cause measurable overhead in a hot capture loop?
4. **Edge cases**: What happens with very small frames (< 36 bytes, < 512 bytes)?
5. **Thread safety**: The `env::var` call is inside the spawned thread — is that safe and correct?

Report ONLY real findings. Be specific about line locations and proposed fixes.
