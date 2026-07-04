# Acceptance Auditor Review — spec-capture-dedup-debug-fix

You are an acceptance criteria auditor. You have the spec, the diff, and read access to the project. Verify that every acceptance criterion is met and every constraint is respected.

## Spec File

```
title: 'Fix frame dedup, add RGB debug dump, fix frame_count logging'
type: 'bugfix'
status: 'in-review'

### Intent
**Problem:** The capture thread drops almost every frame because dedup hashes only first 64 bytes of RGB24 data. frame_count counter only increments on successful channel sends but is printed before increment in dedup log, so skipped frames display stale frame numbers. No debug dump of raw RGB bytes to verify conversion.

**Approach:** (A) Weaken dedup: hash 512 bytes instead of 64, add PROJECT_X_DEDUP=0 toggle. (B) Add RGB debug dump of first 12 pixels for first 5 frames. (C) Decouple capture_count from send_count so logs reflect actual frame numbers.

### Boundaries
**Always:**
- Changes must compile with existing features (telemetry feature flag)
- Debug logging must use eprintln! and be gated to first 5 frames or periodic intervals
- Dedup toggle default must be enabled (backward compatible)
- Do not modify v4l2_capture.rs frame counter

**Ask First:**
- If conversion pipeline produces all-zeros data

**Never:**
- Do not change channel capacity, shutdown logic, or winit event loop
- Do not modify renderer in windowing/
- Do not add new dependencies

### Acceptance Criteria
1. Given PROJECT_X_DEDUP=0 is set, when capture thread runs, then no frames skipped by dedup
2. Given default settings (dedup enabled), when real varying video arrives, then frames with different content pass through (512-byte hash distinguishes them)
3. Given binary run with capture device, when frames captured, then first 5 frames log RGB pixel dump showing non-zero values (if signal present)
4. Given any frame N captured from V4L2, when logged, then log shows "frame N" matching actual capture sequence
5. Given code compiles in release mode, when cargo build --release runs, then completes without errors

### Tasks
- [x] cli_interface/src/main.rs -- Weaken dedup (64→512 bytes) + PROJECT_X_DEDUP=0 toggle
- [x] cli_interface/src/main.rs -- RGB debug dump (first 12 pixels, first 5 frames)
- [x] cli_interface/src/main.rs -- Fix frame_count logging (capture_count + send_count split)
```

## Diff (actual changes to cli_interface/src/main.rs)

See the diff output from `git diff HEAD -- cli_interface/src/main.rs` in the project. The key changes are:
- `frame_count` → `capture_count` + `send_count` split
- Hash sample: 64 → 512 bytes
- `PROJECT_X_DEDUP=0` env var toggle (default: enabled)
- RGB pixel dump for first 5 frames
- All log lines use `capture_count`

## Review Instructions

Check each acceptance criterion against the actual code changes:

### AC-1: Dedup disabled via PROJECT_X_DEDUP=0
Verify: When `dedup_enabled` is false, the entire dedup block (hash + skip) is bypassed. No frames should be skipped by dedup logic.

### AC-2: 512-byte hash distinguishes varying frames
Verify: Hash sample is now 512 bytes. For real video at 1920x1080, this covers ~85 pixels — sufficient to distinguish different frames.

### AC-3: RGB pixel dump for first 5 frames
Verify: Code logs first 12 pixels (R,G,B tuples) for frames where `capture_count <= 5`. Guarded by `rgb_data.len() >= 36`.

### AC-4: Log lines show correct capture sequence number
Verify: All log lines in the capture loop use `capture_count` (which increments on every successful capture before dedup check), not `send_count`.

### AC-5: Compiles without errors
Note: The build environment has missing C runtime libs (pre-existing). Verify that Rust syntax/type checking passes (no Rust compilation errors, only linker failures).

### Constraint checks:
- Does the change modify `v4l2_capture.rs`? (Never: do not modify)
- Does the change modify `windowing/`? (Never: do not modify renderer)
- Does the change add new dependencies? (Never: no new crates)
- Are debug logs gated to first 5 frames or periodic intervals? (Always: prevent log spam)
- Is dedup default enabled? (Always: backward compatible)

Report ONLY violations of acceptance criteria or constraints. Be specific about what fails and why.
