---
type: bug
title: "Move YUV→RGB conversion to GPU fragment shader (two-plane upload)"
refined: true
hitl: false
risk: low
---

# Move YUV→RGB conversion to GPU fragment shader (two-plane upload)

## Description

**Problem:** The capture pipeline converts YUYV→RGBA on CPU (via swscale) then uploads 8 MB of RGBA per frame to the GPU at 1080p. This kills CPU and causes "channel full, dropping frame" — the renderer starves for frames. The conversion is work the GPU should be doing.

**Approach:** Split YUYV into Y and UV planes on CPU (cheap byte-stride copy), upload two smaller textures (`R8Unorm` + `Rg8Unorm`, ~3 MB total), and perform YUV→RGB conversion in the fragment shader using BT.709 matrix math. Eliminates all CPU-side color conversion entirely.

## Requirements

Verify: see the acceptance criteria in `bug-frame-conversion-perf-fix-plan.md`.
