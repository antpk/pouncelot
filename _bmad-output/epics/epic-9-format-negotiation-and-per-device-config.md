# Epic 9: Capture Format Negotiation & Per-Device Configuration

## Goal
Eliminate the hardcoded YUYV 1080p capture path by adding runtime V4L2 format negotiation and per-device resolution/format configuration. Target: reduce CPU usage from 25-30% to ~3-8% (OBS parity) for NV12-capable devices like the Elgato HD60 X at 1440p60.

## Background

The current `V4l2CaptureProvider::new()` in `core_pipeline/src/v4l2_capture.rs` hardcodes:
```rust
pix.width = 1920;
pix.height = 1080;
pix.pixelformat = V4L2_PIX_FMT_YUYV;
```

This means:
- No format negotiation — always YUYV regardless of device capabilities
- No resolution configuration — always 1080p
- The renderer already supports GPU-accelerated two-plane YUV→RGB rendering (done in Epic 8's `spec-frame-conversion-perf-fix.md`)
- OBS achieves 3-5% CPU at 1440p60 NV12 on the same hardware because it negotiates NV12 and uses the kernel's hardware-accelerated path

**Hardware inventory:**
| Device | Path | Best Format | 1440p@60 | 1080p@60 |
|--------|------|-------------|----------|----------|
| Elgato HD60 X | `/dev/video0,1` | **NV12** ✅ | 1440p@60 (NV12) | 1080p@120 (NV12) |
| MACROSILICON #1 | `/dev/video2,3` | YUYV / MJPG | 1440p@30 (YUYV) | 1080p@60 (YUYV) |
| MACROSILICON #2 | `/dev/video4,5` | YUYV / MJPG | 1440p@30 (YUYV) | 1080p@60 (YUYV) |

**Existing infrastructure to leverage:**
- `capture_and_split_planes()` in `core_pipeline/src/lib.rs` — splits YUV planes for GPU rendering ✅
- Renderer two-plane WGSL shaders with BT.709 conversion ✅ (`windowing/src/renderer.rs`)
- Config system supports per-device settings ✅ (`device_manager/src/config.rs`)

## Stories

| ID | Story | Est. Impact | Complexity | Risk | Dependencies |
|----|-------|-------------|------------|------|--------------|
| 9.0 | V4L2 Format Enumeration & Negotiation | Eliminates hardcoded YUYV 1080p | Medium | Low-Med | — |
| 9.1 | Per-Device Config Schema Update | User-configurable resolution/format per card | Low | Low | 9.0 |
| 9.2 | NV12 Capture + GPU Pipeline Wiring | Elgato: 25-30% → ~5% CPU | Medium | Medium | 9.0, 9.1 |
| 9.3 | MJPEG Decode Fallback for MacroSilicon | Supports all 3 cards at target specs | High | Medium-High | 9.0, 9.1 |

**Total Estimated Impact:** CPU reduction from 25-30% → 3-8% on NV12 devices; full support for all 3 capture cards at target resolutions.

## Execution Order

```
9.0 (format enum/negotiation) ──→ 9.1 (config schema) ──→ 9.2 (NV12 pipeline)
                                        │
                                        └──────────────→ 9.3 (MJPEG fallback)
```

**Recommended sprint order:**
1. **9.0** — Format enumeration and negotiation (foundation for all others)
2. **9.1** — Config schema update (user-facing, low risk)
3. **9.2** — NV12 capture + GPU pipeline wiring (the money shot, biggest impact)
4. **9.3** — MJPEG decode fallback (higher complexity, lower priority since it's for the less-used cards)

## Verification
- After 9.0: V4L2 ioctl test suite passes; format negotiation correctly picks NV12 for Elgato
- After 9.1: YAML config parses with new fields; defaults applied when fields omitted
- After 9.2: CPU drops from 25-30% to <8% on Elgato at 1440p60; visual output matches OBS
- After 9.3: All 3 cards produce correct video at target resolutions/framerates

## Notes
- The renderer already has two-plane YUV textures — no GPU shader changes needed for stories 9.0-9.2
- Story 9.3 (MJPEG) may require a new decode path since MJPEG is compressed
- Format priority: NV12 > YUYV > MJPG (decode). NV12 has the lowest CPU overhead.
- All V4L2 ioctls are already defined in `v4l2_capture.rs` — just need to add enumeration calls
