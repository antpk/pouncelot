---
type: bug
title: "Fix frame dedup, add RGB debug dump, fix frame_count logging"
refined: true
hitl: false
risk: low
---

# Fix frame dedup, add RGB debug dump, fix frame_count logging

## Description

**Problem:** The capture thread in `cli_interface/src/main.rs` drops almost every frame because the deduplication heuristic hashes only the first 64 bytes of RGB24 data — insufficient to distinguish real video frames (only 2 unique hashes appear across dozens of frames). Additionally, the `frame_count` counter only increments on successful channel sends but is printed before increment in the dedup log, so skipped frames display stale frame numbers (e.g., "dedup skip frame 1" repeated for V4L2 frame 50+). There is no debug dump of raw RGB bytes to verify whether the YUV→RGB conversion pipeline produces real video data or all-zeros/black.

**Approach:** (A) Weaken dedup by hashing a larger sample (512 bytes instead of 64) and add an environment-variable toggle (`PROJECT_X_DEDUP=0`) to disable it entirely. (B) Add a debug dump of the first 12 RGB pixels (36 bytes) per frame for the first 5 frames, logging R,G,B values to verify conversion output. (C) Decouple the V4L2 capture frame counter from the send-success counter so all log lines reflect actual frames captured from the device.

## Requirements

Verify: see the acceptance criteria in `bug-capture-dedup-debug-fix-plan.md`.
