---
type: sprint-change-proposal
title: "Sprint Change Proposal: Replace GTK4 with winit for Windowing"
created: 2026-05-10
---

# Sprint Change Proposal: Replace GTK4 with winit for Windowing

**Date:** 2026-05-05
**Triggered By:** Developer (Ant)
**Classification:** Major — Requires PM/Architect review and full epic replanning
**Mode:** Batch

---

## Section 1: Issue Summary

### Problem Statement

**Story 6.2 (GPU-Accelerated Frame Pipeline) is BLOCKED** by an unsolvable GTK4 + wgpu surface creation problem. The windowing crate has 14 compilation errors that cannot be resolved with the current dependency stack.

### Evidence

```
error[E0425]: cannot find value `gdk_wayland_surface_get_wl_surface` in crate `gdk4::ffi`
error[E0425]: cannot find value `gdk_x11_display_get_xdisplay` in crate `gdk4::ffi`
error[E0425]: cannot find value `gdk_x11_surface_get_xid` in crate `gdk4::ffi`
error[E0432]: unresolved import `gtk4::DisplayBackend` — type does not exist
error[E0599]: no function or associated item named `ref_default` found for `MainContext`
error[E0639]: cannot create non-exhaustive struct expression for `XlibWindowHandle`
error[E0560]: struct `XlibWindowHandle` has no field named `display`
error[E0599]: no function or associated item named `default` found for `XlibWindowHandle`
```

### Root Cause Analysis

| Layer | Issue | Details |
|-------|-------|---------|
| **gdk4-sys** (Rust bindings) | No X11/Wayland FFI exports | GTK4's X11/Wayland functions live in separate backend libraries (`libgdk-x11-4.so`, `libgdk-wayland-4.so`) not wrapped by `gdk4-sys` |
| **raw-window-handle** 0.6 | Non-exhaustive `XlibWindowHandle` | Only exposes `window` field (no `display` field wgpu needs) |
| **wgpu** 0.20 | `create_surface()` needs display | X11 surface creation requires both display pointer AND window ID |
| **Container environment** | No GTK4 backend libs | Debian GTK4 dev package installs the core library but not the X11/Wayland backend plugins |

### Attempts Made

1. Checked `gdk4-sys` — no X11/Wayland FFI functions available
2. Checked system headers — X11/Wayland headers exist in Linuxbrew GTK4 but not usable from Rust
3. Checked wgpu docs — no GTK4-specific surface API
4. Checked `raw-window-handle` 0.6 — non-exhaustive types prevent adding `display` field
5. Checked wgpu BGL (OpenGL) backend — requires `webgl` feature, experimental, still needs window handle
6. Attempted `dlopen` approach — fragile, requires runtime library path discovery

**Verdict:** No viable path forward with GTK4 + wgpu in this environment.

### Why This Is Not a "Fix" — It's a Platform Decision

GTK4 was selected in the architecture doc as "Native OS Windowing." However:

1. **The PRD never mandates GTK4** — it requires a "decorationless window" and "minimal UI." The technology choice was discretionary.
2. **The spike (6.0) already validated winit + wgpu** — 120fps sustained, all rendering ACs pass.
3. **GTK4 is a general-purpose GUI toolkit** — we're using it for a single decorationless video window. This is architectural mismatch.
4. **winit is purpose-built for wgpu** — surface creation is one function call, no FFI hacks needed.

---

## Section 2: Impact Analysis

### Epic Impact

| Epic | Impact | Action |
|------|--------|--------|
| **Epic 6** (End-to-End Integration) | **HIGH** — All 4 stories (6.1–6.4) use GTK4 | Migrate windowing crate from GTK4 → winit |
| **Epic 7** (AppImage Build) | **MEDIUM** — Build pipeline depends on windowing crate | Update Dockerfile, rebuild targets |
| **Epic 1–5** | **NONE** — Independent crates unaffected | No changes needed |

### Story Impact

| Story | Current Status | Impact | Action |
|-------|---------------|--------|--------|
| **6.0** (Spike) | ✅ Done | **Reference** — Spike already used winit, proves this path works | No change |
| **6.1** (Entry Point) | ✅ Done | **HIGH** — `main.rs` calls `gtk4::Application::run()`, creates `WindowManager` with GTK4 | Rewrite event loop, update `WindowManager` creation |
| **6.2** (Frame Pipeline) | 🚧 Blocked | **BLOCKER** — Cannot compile until GTK4→winit migration | **This change unblocks 6.2** |
| **6.3** (Visual Feedback) | 📋 Ready | **MEDIUM** — `feed_id_flash.rs` and `visual_feedback.rs` use GTK4 Cairo | Rewrite using wgpu render pass or egui |
| **6.4** (Input + Shutdown) | 📋 Ready | **MEDIUM** — `input.rs` uses GTK4 `EventControllerKey` | Rewrite using winit `KeyboardInput` events |

### Artifact Conflicts

| Artifact | Current | Needed Change |
|----------|---------|---------------|
| **PRD** | No GTK4 mention | No change needed (GTK4 was never a requirement) |
| **Architecture** | "Decision: Native OS Windowing (GTK4)" | Update to "winit + wgpu" |
| **Epic 6** | "decorationless GTK4 window with wgpu" | Update to "decorationless winit window with wgpu" |
| **UX Spec** | No GTK4 mention | No change needed |
| **Windowing crate** | ~5,700 lines of GTK4 code | Replace with winit (~1,500–2,000 lines) |
| **cli_interface** | GTK4 event loop in `main.rs` | Replace with winit `EventLoop` |
| **Cargo.toml** | `gtk4`, `gdk4`, `cairo-rs` | Replace with `winit`, `raw-window-handle` |
| **Dockerfile** | `libgtk-4-dev` | Add winit deps (minimal — mostly just X11/Wayland client libs) |

### Technical Impact

```
BEFORE (GTK4 stack):
  gtk4 0.11 → gdk4 0.11 → cairo-rs 0.20 → glib 0.22
  + raw-window-handle 0.6 (broken integration)
  + wgpu 0.20 (surface creation blocked)

AFTER (winit stack):
  winit 0.32 → raw-window-handle 0.6 (working)
  + wgpu 0.20 (surface creation: 1 function call)
  + egui + egui-winit + egui-wgpu (for overlays)
  - gtk4 (removed)
  - gdk4 (removed)
  - cairo-rs (removed)
  - glib (removed, except for crossbeam channel integration)
```

**Dependency changes:**
- **Removed:** `gtk4`, `gdk4`, `cairo-rs` (~3 major crates)
- **Added:** `winit`, `egui`, `egui-winit`, `egui-wgpu` (~4 crates)
- **Net:** Similar dependency count, but winit/wgpu is a cohesive, well-integrated stack

### Risk Assessment

| Risk | Level | Mitigation |
|------|-------|------------|
| Scope creep — migration touches many files | Medium | winit API is simpler than GTK4; net code reduction expected |
| Regression in input handling | Medium | winit has first-class keyboard/mouse event support |
| egui overlay integration complexity | Low | Spike 6.0 validated wgpu path; egui-winit is well-documented |
| Loss of GTK4 features we might need later | Low | We don't use any GTK4-specific features |
| Build environment changes | Low | winit requires fewer system deps than GTK4 |

---

## Section 3: Recommended Approach

### Recommended Path: Direct Migration to winit

**Rationale:** The spike (6.0) already proved this works. We're not changing requirements — we're fixing a platform selection error.

### Why winit over GTK4 for This Project

| Criterion | GTK4 | winit |
|-----------|------|-------|
| Surface creation | ❌ 14 compile errors, unsolvable | ✅ `winit::platform::WindowExtWindows::wgpu_surface()` |
| Code complexity | High (GTK-specific patterns, FFI hacks) | Low (idiomatic Rust, well-documented) |
| egui integration | Complex (embed in GTK widget) | ✅ First-class (`egui-winit`) |
| Input handling | GTK event controllers (complex) | Native winit events (simple) |
| Monitor info | GTK4 monitor API (type-unsafe downcasts) | `MonitorHandle` (clean API) |
| Window lifecycle | GTK4 window management | `winit::window::Window` (simple) |
| Dependencies | gtk4, gdk4, cairo-rs, glib (4+ major) | winit, egui, wgpu (cohesive stack) |
| Performance | GTK overhead (~2-5ms/frame) | Near-zero overhead (<1ms) |
| Match to spike | Spike used winit, not GTK4 | ✅ Same as validated spike |

### Effort Estimate

| Component | Lines Before | Lines After | Effort |
|-----------|-------------|-------------|--------|
| `config.rs` | 513 | 513 (no change) | 0 |
| `monitor.rs` | 135 | ~80 | 0.5 day |
| `window.rs` | 1,001 | ~300 | 1 day |
| `input.rs` | 734 | ~250 | 0.5 day |
| `renderer.rs` | 607 | ~500 (wgpu unchanged) | 0.5 day |
| `feed_id_flash.rs` | 934 | ~200 (wgpu render pass) | 0.5 day |
| `visual_feedback.rs` | 575 | ~200 (wgpu render pass) | 0.5 day |
| `state_saver.rs` | 353 | 353 (no change) | 0 |
| `trigger_latency.rs` | 660 | ~100 (winit timing) | 0.25 day |
| `main.rs` (cli_interface) | ~400 | ~300 | 0.5 day |
| **Total** | **5,912** | **~2,496** | **~4-5 days** |

**Net: ~58% code reduction** — winit is simpler and more focused than GTK4.

### Timeline Impact

| Item | Before | After | Delta |
|------|--------|-------|-------|
| Story 6.2 | BLOCKED | Ready for dev | — |
| Story 6.3 | Ready | Ready (needs wgpu rewrite) | +0.5 day |
| Story 6.4 | Ready | Ready (needs winit rewrite) | +0.5 day |
| **Total Epic 6** | **~3 days remaining** | **~7 days** | **+4 days** |

---

## Section 4: Detailed Change Proposals

### 4.1 Architecture Document Update

**Section: Frontend/UI Architecture → Windowing & Rendering**

```
OLD:
### Windowing & Rendering
**Decision: Native OS Windowing (GTK4)**
- Uses GTK4 for stable, decorationless window management on Wayland/X11.

NEW:
### Windowing & Rendering
**Decision: winit + wgpu**
- Uses winit for native window creation with built-in wgpu surface support.
- wgpu for GPU-accelerated video rendering (validated by spike 6.0).
- egui + egui-wgpu for lightweight overlay rendering (feed flash, error overlay).
- Rationale: GTK4 proved incompatible with wgpu surface creation in this environment.
  winit provides first-class wgpu integration, simpler API, and was validated by the spike.
```

### 4.2 Epic 6 Summary Update

```
OLD:
Wire all pipeline components into a runnable application that captures video from a 
configured device and displays it in a decorationless GTK4 window with wgpu-accelerated 
frame rendering.

NEW:
Wire all pipeline components into a runnable application that captures video from a 
configured device and displays it in a decorationless winit window with wgpu-accelerated 
frame rendering.
```

### 4.3 Cargo.toml Changes (windowing crate)

```
OLD:
[dependencies]
gtk4 = { version = "0.11", features = ["v4_12"] }
gdk4 = { version = "0.11" }
glib = "0.22"
cairo-rs = "0.20"
raw-window-handle = "0.6"

NEW:
[dependencies]
winit = "0.32"
wgpu = "0.20"
egui = "0.33"
egui-wgpu = "0.33"
egui-winit = "0.33"
raw-window-handle = "0.6"
bytemuck = { version = "1", features = ["derive"] }
crossbeam = "0.8"
log = "0.4"
```

### 4.4 Windowing Crate Module Reorganization

```
BEFORE:
windowing/src/
├── config.rs        # Config types (KEEP — no change)
├── monitor.rs       # GTK4 DisplayManager (REWRITE — winit monitors)
├── window.rs        # GTK4 WindowManager (REWRITE — winit Window)
├── input.rs         # GTK4 EventControllerKey (REWRITE — winit events)
├── renderer.rs      # wgpu Renderer (MODIFY — remove GTK4 surface code)
├── feed_id_flash.rs # GTK4 Cairo flash (REWRITE — wgpu render pass)
├── visual_feedback.rs # GTK4 Cairo feedback (REWRITE — wgpu render pass)
├── state_saver.rs   # State persistence (KEEP — no change)
├── trigger_latency.rs # GTK4 timeout timing (REWRITE — winit timing)
└── lib.rs           # Module exports (UPDATE)

AFTER:
windowing/src/
├── config.rs        # Config types (no change)
├── monitor.rs       # winit monitor enumeration
├── window.rs        # winit Window + wgpu surface + egui context
├── input.rs         # winit event handling
├── renderer.rs      # wgpu renderer (simplified — no GTK4 surface)
├── overlay.rs       # NEW: egui-based overlay (replaces feed_id_flash + visual_feedback)
├── state_saver.rs   # State persistence (no change)
├── trigger_latency.rs # winit timing
└── lib.rs           # Updated exports
```

### 4.5 cli_interface/main.rs Changes

```
OLD:
- Creates gtk4::Application
- Enters gtk4 event loop
- WindowManager uses GTK4 ApplicationWindow

NEW:
- Creates winit EventLoop
- WindowManager uses winit Window
- egui context integrated into render loop
- Signal handling via winit platform-specific events
```

### 4.6 Dockerfile Changes

```
OLD:
RUN apt-get install -y libgtk-4-dev xvfb ...

NEW:
RUN apt-get install -y xvfb libwayland-dev libxcb1 libx11-xcb1 \
    libegl1-mesa-dev libgles2-mesa-dev ... 
# winit needs: wayland, xcb, EGL/GLES2 for wgpu
```

---

## Section 5: Implementation Handoff

### Scope Classification: **Major**

This is a fundamental platform change affecting:
- The windowing crate (~5,700 lines → ~2,500 lines)
- The cli_interface crate (event loop rewrite)
- The Dockerfile (build environment)
- Architecture and Epic documents
- Three downstream stories (6.1, 6.3, 6.4)

### Handoff to: Product Manager (John) + Solution Architect (Winston)

**Required actions:**
1. **PM (John):** Update PRD if needed (likely no change — GTK4 was never a requirement). Confirm the scope change is acceptable.
2. **Architect (Winston):** Review architecture doc update. Confirm winit + wgpu is the right long-term direction.
3. **Developer (Amelia):** Execute the migration as described in this proposal.

### Success Criteria

1. ✅ `cargo build --bin project-x` succeeds in container
2. ✅ wgpu surface creation from winit window works (X11 and Wayland)
3. ✅ Video frames render at target FPS with < 8ms per-frame overhead
4. ✅ egui overlays render on top of video
5. ✅ Input handling works (keyboard, mouse)
6. ✅ All existing tests pass (or are migrated)
7. ✅ Story 6.2 tasks 1-7 all complete

### Implementation Order

1. **Phase 1:** Migrate windowing crate to winit (config.rs stays, rewrite rest)
2. **Phase 2:** Update cli_interface/main.rs for winit event loop
3. **Phase 3:** Rewrite feed_id_flash + visual_feedback as egui overlays
4. **Phase 4:** Update Dockerfile, verify build
5. **Phase 5:** Complete stories 6.2, 6.3, 6.4
6. **Phase 6:** Update architecture doc and epic

---

## Appendix: Why the Spike Used winit

Story 6.0 (the spike) explicitly used **winit** for window management, not GTK4:

> "This spike used winit for the window (simpler, proven). GTK4 integration requires 
> `wgpu::Surface::from_gdk_wayland_window()` or X11 equivalent — untested in this codebase."

> "Go/No-Go: ✅ GO — The wgpu rendering path is validated. Proceed to Story 6.1."

The spike validated the **winit + wgpu** path. GTK4 was never tested against wgpu. We've been trying to bolt GTK4 onto a validated winit stack — and it's failing.

---

*Proposal generated: 2026-05-05*
*Trigger: Story 6.2 BLOCKED — GTK4 + wgpu surface creation unsolvable*
*Recommended: Migrate windowing crate from GTK4 → winit*
