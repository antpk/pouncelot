# Story 11.10: Create Hardware Compatibility Matrix

## Story
**ID:** 11.10
**Key:** 11-10-create-hardware-compatibility-matrix
**Title:** Create hardware compatibility matrix for supported capture devices
**Status:** ready-for-dev
**Priority:** P2 — Builds user trust in hardware support
**Estimated Effort:** Low (2–3h)
**Dependencies:** None

## Acceptance Criteria
- [ ] Hardware compatibility matrix covers all known capture cards tested with project-x
- [ ] Matrix includes device name, connection type, supported formats, max resolution/framerate
- [ ] Best format per device is documented (NV12 vs YUYV vs MJPG)
- [ ] Known limitations are noted (e.g., some devices don't support NV12 at certain resolutions)
- [ ] Matrix is accessible from docs or project wiki

## Description
Users need to know which capture devices work with project-x and at what specifications. The hardware inventory was captured during format negotiation research (Epic 9) but hasn't been formalized into a user-facing compatibility matrix. This builds trust and prevents users from wasting time on unsupported configurations.

### Current Hardware Inventory (from Epic 9)
| Device | Path | Best Format | 1440p@60 | 1080p@60 |
|--------|------|-------------|----------|----------|
| Elgato HD60 X | `/dev/video0,1` | **NV12** ✅ | 1440p@60 (NV12) | 1080p@120 (NV12) |
| MACROSILICON #1 | `/dev/video2,3` | YUYV / MJPG | 1440p@30 (YUYV) | 1080p@60 (YUYV) |
| MACROSILICON #2 | `/dev/video4,5` | YUYV / MJPG | 1440p@30 (YUYV) | 1080p@60 (YUYV) |

### Implementation Guidance
1. Create a hardware compatibility matrix — can be in `README.md`, `docs/HARDWARE.md`, or as a section within the existing docs
2. Include all known devices with their connection type, supported formats, and performance characteristics
3. Note any quirks or known issues per device (e.g., "MACROSILICON cards may need MJPG fallback")
4. Consider adding a "How to Find Your Device" section that explains how users can discover `/dev/video*` nodes using `--list-devices` (from Story 11.3)
5. Keep the matrix machine-readable if possible (embedded YAML or markdown table) so it can be auto-generated in the future

### Files to Touch
- `README.md` — hardware compatibility section
- `docs/` directory — if a separate hardware doc is preferred
- Potentially: `_bmad-output/epics-and-stories/` for reference
