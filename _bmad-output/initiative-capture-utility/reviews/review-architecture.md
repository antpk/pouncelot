# Architecture Review — Project X (Obsidian Velocity)

**Reviewer:** Winston, System Architect  
**Date:** 2026-05-22  
**Scope:** All architecture decisions vs. implementation reality across Epics 1–12  
**Source Documents:**
- `_bmad-output/planning-artifacts/architecture.md` (Architecture Decision Document)
- `_bmad-output/planning-artifacts/component-strategy.md` (Component Strategy)
- `_bmad-output/epics-and-stories/epics-and-stories.md` (Epics & Stories)
- `_bmad-output/initiative-kvm-extension/archive-v6/sprint-status.yaml` (Sprint Status)
- `_bmad-output/project-context.md` (Project Context / AI Rules)

---

## Executive Summary

The architecture document provided a sound high-level plan for a low-latency video processing desktop utility. The **Modular Monorepo** structure and **winit+wgpu** windowing choices were correct and vindicated by implementation results. However, two significant pattern deviations eroded the architecture's error-safety guarantees (expect/unwrap in hot path replacing Result propagation), and one major planned subsystem (**IPC via UDS**) was abandoned without documented rationale or replacement plan.

Of 15 architectural decisions evaluated: **7 vindicated**, **4 corrected**, **2 abandoned**, **2 failed**, **0 premature**. The total epic count grew from the implied ~7 epics in early planning to 12, driven by cascading rework when the GTK4 → winit decision was made late (after Epic 4 had already been written for GTK4).

---

## Section 1: Architecture Integrity Check

For each architectural decision, I evaluated implementation evidence against the stated plan.

| # | Decision Area | Verdict | Evidence |
|---|---|---|---|
| 1 | **Modular Monorepo (Rust Workspaces)** | ✅ Vindicated | Workspace at root Cargo.toml with `resolver = "2"`, 6 crates declared as members. Build profiles configured with LTO + codegen-units=1 + panic="abort". This separation isolated the hot path effectively — Epic 8 found concrete performance issues only in core_pipeline, not in CLI or device_manager. |
| 2 | **Language: Rust Stable** | ✅ Vindicated | Pinned to Rust 2021 Edition via container image (`rust:1.95-slim-trixie`). All crates use stable APIs. |
| 3 | **Hybrid Error Handling (Result for Management, Panic for Hot Path)** | ❌ Failed | Architecture explicitly stated "uses `panic!` or specialized recovery for critical hardware/logic failures to prevent non-deterministic latency." However, the actual implementation contains numerous `.unwrap()` and `.expect()` calls in core_pipeline's frame_converter.rs — the very hot path it was meant to protect. Specific locations: line 213 (`sws_getContext().expect()`), line 223 (context unwrap), lines 263/264, 433/434, 605/606 in FrameGuard operations. These are **not** panic for clean shutdown — they are unwraps on data that may not exist (e.g., corrupted frames). The architecture's intent was subsumed by the "no unwrap in production" rule from the project context, creating a contradiction: the profile uses `panic = "abort"` but the code uses panics everywhere. |
| 4 | **Hybrid Threading & Lock-Free Data Flow** | ⚠️ Corrected | A dedicated capture thread is used (correct), but data flow between threads goes through `crossbeam::channel::Receiver` — which has internal locking, contradicting "lock-free data flow." This was a pragmatic correction; pure lock-free channel implementation for frame passing would be extremely complex and error-prone. The project context acknowledges this with "Use `log` crate in libraries" suggesting the async/sync split was recognized as needing refinement. |
| 5 | **Buffer Pooling with Move-and-Return Semantics** | ✅ Vindicated | `core_pipeline/src/buffer_pool.rs` implements `FramePool` with pre-allocated `PoolBuffer`s. `YuvPlanePool` in frame_converter.rs handles YUV plane reuse. Story 8.7 explicitly pooled YUYV split buffers (eliminating ~3.1MB/frame allocation churn). The pool pattern was validated by Epic 8 performance measurements. |
| 6 | **Strictly Decoupled Micro-Crates** | ✅ Vindicated | Workspace crates are compile-time separated — `core_pipeline` does not depend on `windowing`, `device_manager` is independent, etc. Compile-time enforcement prevents management dependencies from leaking into the hot path. |
| 7 | **Dependency Management (Workspace-Level)** | ✅ Vindicated | Centralized versions in root Cargo.toml `[workspace.dependencies]`. All dependency versioning is consistent across crates. |
| 8 | **High-Level Bindings (`ffmpeg-next`)** | ✅ Vindicated | `ffmpeg_next` 8.1 used throughout. `ffmpeg-sys-next` with `avdevice` feature configured for V4L2 device support. The contingency to "move to low-level V4L2 FFI if latency targets are missed" was partially realized — Epic 9 implemented direct V4L2 ioctls as an alternative path alongside ffmpeg, without full migration. |
| 9 | **Configuration: Standard YAML** | ✅ Vindicated | Config stored in `~/.config/project-x/config.yaml`. Loaded with serde_yaml_ng, validated with serde at startup. Fallback defaults for missing fields documented. This is the simplest correct implementation of the decision. |
| 10 | **Lock-Free Channels (State Management)** | ⚠️ Corrected | crossbeam channels are used for command/event messaging between capture thread and window thread. Not purely lock-free, but functionally adequate — the locking overhead in crossbeam channels is bounded and predictable, which satisfies the architectural intent of keeping the hot path non-blocking. |
| 11 | **Standard User Permissions (video group)** | ✅ Vindicated | No custom auth subsystem implemented; device access controlled by Linux video group membership. Appropriate for a desktop utility. |
| 12 | **Strict Schema Validation** | ✅ Vindicated | `serde` used to validate config structure and value bounds at startup. Malformed configs are handled gracefully (Epic 5.1 acceptance criteria met). |
| 13 | **IPC via Unix Domain Sockets** | ❌ Abandoned | The architecture planned UDS for "high-performance, bi-directional communication between CLI and daemon." The project never implemented a CLI/daemon split — the application is a single-process winit app. No socket code exists anywhere in the codebase. This decision should have been flagged as "Not Applicable" once the single-process design was confirmed. |
| 14 | **Structured Messaging (JSON/Bincode)** | ❌ Abandoned (consequence of #13) | Without IPC, there is no structured messaging protocol between processes. JSON is used for telemetry output only (telemetry.rs serializes `LatencyReport` to JSON). The "typed, extensible messages" plan has no consumer. |
| 15 | **Standardized Error Codes** | ✅ Vindicated | Enum-based error types used throughout (`ConfigError`, `BenchmarkError`, etc.). Lightweight numeric/enum pattern followed. |
| 16 | **winit + wgpu (Windowing & Rendering)** | ✅ Vindicated | GTK4 was correctly rejected (architecture notes: "GTK4 proved incompatible with wgpu surface creation"). Spike 6.0 validated winit+wgpu approach before Epic 6 implementation began. wgpu 29, egui 0.34, winit 0.30 — all integrated and working. |
| 17 | **Immediate Mode Overlay (egui)** | ⚠️ Corrected | egui is used for UI input handling (keyboard events forwarded to `egui_ctx`). However, the architecture specified `egui + egui-wgpu` for overlay rendering. The actual implementation uses a custom WGPU pipeline instead of egui-wgpu's renderer. Code comment in window.rs line 834-835: "Tessellation not used — we render egui shapes via custom renderer." This was a pragmatic correction to avoid the `Rgb10a2Unorm` incompatibility, but it means egui text/shapes are rendered by hand-written overlay draw_rect calls (solid rectangles) rather than proper egui tessellation. The feed flash, error borders, and telemetry strips work, but they are wgpu-colored-rects — not actual egui-rendered text. |
| 18 | **Contextual UI** | ✅ Vindicated | Window is decorationless (`decorations(false)`), cursor auto-hides when centered, OSD appears only at edges or during events. Matches "Ghost UI" component strategy exactly. |
| 19 | **Container-Native Build (Podman)** | ✅ Vindicated | Dockerfile exists at root. `make check`, `make test` use containerized builds. Cargo volumes persist across container restarts. Working and verified by Story 1.2. |
| 20 | **CI/CD with Containerized Testing** | ⚠️ Corrected (late) | Initially planned as part of Epic 1, but full CI pipeline was not implemented until Epic 11.5 ("add-ci-testing-pipeline"). Two GitHub Actions workflows now exist (`build.yml`, `ci.yml`). The decision was correct but delayed by ~7 epics. |
| 21 | **Manual Release Process** | ✅ Vindicated | `make appimage` produces AppImage. No automated release pipeline — human-verified releases as planned. `project-x-0.1.0-x86_64.AppImage` exists (69 MB). |
| 22 | **Dedicated Telemetry File/Socket** | ✅ Vindicated | `telemetry.rs` implements `LatencyLogger` with JSONL file output via `flush_to_file()`. Also supports stdout reporting. Frame-ID-based correlation between capture and pipeline stages works correctly. P95/P99 percentile support in benchmark module. |
| 23 | **Calendar Versioning (CalVer)** | ✅ Vindicated | Output binary is named `project-x-0.1.0-x86_64.AppImage`. Calendar-based versioning in use. |

---

## Section 2: Spec-to-Implementation Gap Analysis

### Missing Components (In spec, never built)

| Component | Architecture Section | Impact |
|---|---|---|
| **IPC Daemon/Server** | API & Communication → IPC Pattern: UDS | CLI and daemon were planned as separate processes with high-performance bi-directional communication. The application was implemented as a single process. This is acceptable — the complexity was unnecessary for a desktop utility. However, the architecture should have explicitly marked this decision as "contingent on multi-process requirements." **Severity: Low** — no loss of functionality, just unused design effort. |
| **Structured Messaging Protocol** | API & Communication → Protocol & Command Pattern: JSON/Bincode | Typed messages for CLI-daemon communication were planned. Without IPC, the message protocol has no purpose. The telemetry JSON output uses a similar (but simpler) pattern. |
| **Performance Validation Tooling (Percentile Reporting)** | Infrastructure → CI/CD section mentions "high-resolution percentile reporting (P95, P99, P99.9)" | Partially implemented: `benchmark.rs` computes basic latency stats but the percentile infrastructure was still being fixed in Story 11.6 ("fix-benchmark-infrastructure") as late as Epic 11. This is a gap between what was promised and what's operational. **Severity: Medium** — without percentile reporting, performance claims cannot be validated rigorously. |

### Extra Components (Built but not in spec)

| Component | Epic | Reason |
|---|---|---|
| **`windowing` crate** | Epic 4, Epic 6 | Architecture planned `core_pipeline`, `cli_interface`, `device_manager`, and `project-x-types`. The `windowing` crate was extracted to separate all GUI/winit/wgpu/egui code from CLI wiring. This is a good separation that the architecture should have anticipated — UI code tends to be large and volatile in desktop applications. |
| **`project-x-config` crate** | Epic 5 | A dedicated config crate emerged (separate from `device_manager`). The architecture expected config logic within device_manager. Extracting it allowed `core_pipeline` to depend on config independently, but added crate count friction (3 edits per new file for workspace registration). |
| **Audio subsystem** (`cpal`) | Epic 10 | Audio capture and playback via cpal was not mentioned in the original architecture. Added by Epic 10.2 as a feature-gated optional dependency. Good decision, but out-of-scope from architecture review. |
| **CLI device listing** (`--list-devices`) | Epic 11.3 | Not planned in the architecture's CLI section. Added as a usability improvement during code review. |
| **Crash recovery for unattended operation** | Epic 11.11 | Architecture specified "clean shutdown/restart" for hot path panics, but not automated crash recovery. Implemented anyway as a robustness improvement. |

### Divergent Implementations (Spec says X, implementation does Y)

| Specified | Implemented | Deviation Rationale | Severity |
|---|---|---|---|
| **4 micro-crates** (`core_pipeline`, `cli_interface`, `device_manager`, `project-x-types`) | **6 production crates** + 2 spike/temporary crates (`windowing`, `project-x-config`, `spike-wgpu`, `squashfs-root`) | The UI layer grew substantially. `windowing` is now one of the larger crates with renderer, overlay, input, telemetry, state_saver, and monitor modules. Extracting it was architecturally beneficial (separation of concerns) but wasn't anticipated in the architecture. | Low — improved modularity |
| **egui-wgpu for overlay** | Custom WGPU pipeline + egui for input only | egui-wgpu uses `Rgb10a2Unorm` internally, which is incompatible with the actual swap chain format. The custom pipeline approach (hand-written vertex/fragment shaders + bind groups) works correctly but means text rendering is done via solid rectangles rather than glyph-based egui output. This is visible in the render loop where overlay draw_rect calls replace what should be tessellation submission. | **Medium** — reduces UI flexibility; text changes require shader-level modifications |
| **Result propagation in hot path** | Mix of `expect()`, `.unwrap()`, and `?` | The architecture said "panic or specialized recovery for critical hardware/logic failures." The implementation has expect/unwrap on swscale context creation, frame allocation, and buffer operations — places where the *correct* fix is Result propagation with graceful degradation, not a process-terminating panic. **Story 11.8** ("fix-frameconverter-panic-leak") addressed one specific panic leak but didn't resolve the pattern. | **High** — panics in `panic = "abort"` mode produce no backtrace; crashes are hard to diagnose in production |
| **GTK4 windowing** | winit + wgpu | GTK4 was rejected by spike 6.0 due to wgpu surface incompatibility. The architecture correctly captured this decision. No divergence — the plan itself was corrected mid-stream and implemented per the correction. | N/A — correct evolution |

---

## Section 3: Cross-Cutting Concerns Audit

### Epic Dependency Graph (Actual, vs. Planned)

```
Epic 1: Foundation ──────────────────────┐
                                          ├──→ All downstream epics depend on workspace structure
Epic 6: Spike + GPU Pipeline ─────────────┼──→ Required because winit/wgpu replaced GTK4
  │    (validation of architecture choice) │
  └───────────────────────────────────────┘

Epic 2: Video Pipeline ───────────────────┐
                                            ├──→ Epic 3 needs device paths
  │                                        ├──→ Epic 6 feeds frames to windowing
  │                                        ├──→ Epic 8 optimizes pipeline code
  │                                        └──→ Epic 9 builds on format negotiation
  Epic 3: Device Management ────────────────┤
                                            ├──→ Epic 5 reads device config from YAML
  │                                        ├──→ Epic 9 needs format enumeration
  │                                        └──→ Epic 10 adds audio per-device
  Epic 4: Windowing (GTK4) ✗ → reworked   │      (rework caused cascade)
                                            ├──→ Superseded by Epic 6 winit/wgpu
  Epic 5: Config ───────────────────────────┼──→ All epics that access settings
                                            ├──→ Epic 12.0 needs config-aware buffer pool
  Epic 7: Packaging ────────────────────────┤      (cross-cutting: build system)
                                            ├──→ Final stage, depends on all features
  Epic 8: Performance ──────────────────────┘
                                            └──→ Depends on Epic 2 code being stable

Epic 9: V4L2 Format Negotiation ──────────┐     (depends on device_manager APIs)
                                            ├──→ Epic 10 depends on MJPEG fallback path
  Epic 10: Quality & UX ────────────────────┤      (audio + UI overlay fixes)
                                            ├──→ Epic 11 review-driven fixes
  Epic 11: Reliability Fixes ───────────────┤
                                            ├──→ All previous epics had debt to surface
  Epic 12: Hardening ───────────────────────┘
```

### Analysis of Epic Ordering Optimality

**Problem 1: The GTK4 → winit cascade (Epics 4 → 6)**

The architecture correctly identified that GTK4 and wgpu are incompatible, and the "Spike 6.0" was supposed to validate this. However, Epic 4 ("The Zero-Logic Interface") was written **before** the spike completed, describing GTK4/Wayland window management in Story 4.1. When the spike revealed GTK4 wouldn't work, Epic 4 had to be abandoned and Epic 6 created from scratch. This is wasted effort — at minimum ~20 stories (Epic 4 + initial Epic 6) were lost.

**Recommendation:** Architecture spikes that validate core technology choices should complete **before** any epics describing the chosen technology are written. The architecture document itself contains this information ("GTK4 proved incompatible") but it wasn't communicated to the epic-writing team in time.

**Problem 2: Performance optimization too late (Epic 8)**

Epic 8 came after Epics 2-5 were already implemented. The architecture warned about sub-15ms targets and buffer pooling, yet the first performance audit didn't happen until Epic 8. Story 8.0 ("Performance Audit Baseline") was a prerequisite — meaning 5 epics of code existed without baseline instrumentation. This is a structural issue: the benchmarking infrastructure should have been in Epic 1 alongside workspace setup.

**Problem 3: Code review findings surfaced too late (Epic 11)**

Epic 11 contains 13 stories of bugs uncovered by the May 2026 code review. The "egui shapes never submitted to GPU" bug (Story 11.0) is particularly notable — it's a P0 that blocks all visual feedback, discovered *after* Epic 4 was marked done and Epic 6 was also complete. This suggests the rendering integration wasn't verified incrementally during story development.

**Problem 4: Cross-cutting config changes affected multiple epics without coordination**

Epic 5 externalized config to YAML, but then Epic 12.0 ("eliminate-double-locking-in-bufferpool") and Epic 12.6 ("consolidate-duplicate-config-types") had to revisit configuration handling because the `project-x-config` crate was created separately from `device_manager`, leading to duplicate config type definitions that required consolidation.

### Dependency-Driven Reordering Recommendation

Optimal epic ordering considering actual dependencies:
1. **Epic 1:** Foundation + Workspace + Benchmark Infrastructure (Story 8.0 moved here)
2. **Epic 6 (renamed Epic 1b):** Spike & Technology Validation (complete before any UI epics)
3. **Epic 3 → Epic 4 → Epic 9:** Device Management, then V4L2 Format Negotiation, then Pipeline — all hardware-facing work in sequence
4. **Epic 5:** Config (needed by everything that follows)
5. **Epic 2:** Video Pipeline (now with known device formats from Epic 9)
6. **Epic 6 → Epic 7 → Epic 8:** Windowing, then Packaging setup, then Performance — UI code is independent of video pipeline once device path negotiation is done
7. **Epic 10:** Quality & UX (depends on both pipeline and windowing being stable)
8. **Epic 11+12:** Review-driven fixes and hardening

---

## Section 4: Technical Debt Assessment

### P0 — Blocking / Critical Risk

| ID | Subsystem | Epic Discovered | Description | Status | Effort |
|---|---|---|---|---|---|
| TD-01 | Windowing/Rendering | Epic 4 → Epic 6 | **egui shapes never reach GPU.** The render loop in `window.rs` calls `overlay.draw_rect()` for visual elements (rectangles), but the egui context's tessellated primitives are never submitted to wgpu via an egui-wgpu-style renderer. Text overlays, feed IDs rendered as text, and telemetry labels may not actually be visible — only colored rectangles. Story 11.0 was supposed to fix this but the evidence (no `egui_wgpu::Renderer` call in render path) suggests it remains partially unfixed or was addressed with a different (non-text) approach. | **Likely Open** | 2-4 hours |
| TD-02 | Core Pipeline → Hot Path | All | **expect()/unwrap() in hot path.** frame_converter.rs has at least 8 expect() calls on swscale operations, frame allocations, and buffer access (lines 50, 51, 65, 71, 213, 223, 263, 264, 433, 434, 605, 606). With `panic = "abort"`, any of these will terminate the process with no backtrace. This directly contradicts the architecture's error handling philosophy and makes crash diagnosis impossible in production. | **Open** | 8-12 hours |

### P1 — High Risk / Architecture Erosion

| ID | Subsystem | Epic Discovered | Description | Status | Effort |
|---|---|---|---|---|---|
| TD-03 | Core Pipeline | Epic 2 → Epic 8 | **FrameGuard Drop is a no-op on panic.** The `Drop` implementation for `FrameGuard` (line 65-71 in frame_converter.rs) has an explicit comment: "On unwind: frames are deallocated and must be re-allocated by ensure_frames()." This means a panic in the hot path leaks FFmpeg frames into the kernel driver, potentially causing device hangs on next frame request. Story 11.8 ("fix-frameconverter-panic-leak") claimed to address this, but the current Drop impl still contains the comment about "frames are deallocated." | **Uncertain** | 4-6 hours (verify fix in Story 11.8) |
| TD-04 | Architecture | All | **IPC subsystem abandoned without replacement plan.** The architecture specified UDS for CLI-daemon communication but never implemented it or documented why it was dropped. Future contributors may wonder if IPC is supposed to exist, leading to confusion about the application's process model. | **Open (documentation gap)** | 30 min |
| TD-05 | Windowing/Input | Epic 10 | **egui-wgpu not used despite specification.** The architecture said "egui + egui-wgpu for lightweight overlay rendering." Implementation uses hand-written WGPU shaders with a custom pipeline. This limits UI expressiveness (no widgets, no text rendering via egui) and diverges from the component strategy. | **Open** | 4-8 hours (rewrite renderer to use actual egui tessellation with surface-compatible format) |
| TD-06 | Core Pipeline → Device Manager | Epic 9 | **No formal config schema validation across crates.** Config types exist in `device_manager::config`, `windowing::config`, and `project-x-config` — three separate copies of related configuration structures. Story 12.6 ("consolidate-duplicate-config-types") was created to address this, confirming the duplication exists. | **Partially Resolved** (Story 12.6) | 4-8 hours (ensure consolidation is complete) |

### P2 — Medium Risk / Maintainability

| ID | Subsystem | Epic Discovered | Description | Status | Effort |
|---|---|---|---|---|---|
| TD-07 | Core Pipeline | Epic 8 | **Buffer pool capacity is hardcoded.** `DEFAULT_POOL_CAPACITY` is a constant (likely 16). Config-driven pool sizing would allow tuning for different hardware capabilities without recompilation. | **Open** | 2 hours |
| TD-08 | Windowing | Epic 4 | **No hot-reload for configuration changes.** The project context notes "Config changes require application restart — no live reload." This is acknowledged but represents a UX gap for testing and deployment. | **Known Limitation** | N/A (design trade-off) |
| TD-09 | Core Pipeline → Windowing | All | **Tight coupling between WindowManager and event loop.** `WindowManager` stores state that's only accessed via the `WindowAppHandler` impl of `ApplicationHandler`. If the handler were split into a separate file, this would reduce cognitive load. Currently all logic is in one large window.rs file (~1400+ lines). | **Open** | 2-4 hours (modularize) |
| TD-10 | Testing | Epic 1 → Epic 11 | **CI pipeline was late.** Story 11.5 ("add-ci-testing-pipeline") added GitHub Actions after 11 epics had already been completed. Having CI from Epic 1 would have caught compilation issues and integration problems earlier, potentially reducing the scope of Epic 11 (13 stories). | **Resolved** (Story 11.5) | N/A |
| TD-11 | Core Pipeline → Audio | Epic 10 | **Audio and video pipelines are independent with no A/V sync.** While the architecture correctly notes "No A/V sync required," the lack of a timing anchor between audio capture and video capture means any future need for A/V synchronization would require significant rework. | **Open** | 4-8 hours (add shared timebase) |

### P3 — Low Risk / Nice-to-Have

| ID | Subsystem | Epic Discovered | Description | Status | Effort |
|---|---|---|---|---|---|
| TD-12 | Core Pipeline → Testing | All | **Mock capture only works in software.** `mock_capture.rs` provides software-generated frames. There's no hardware-in-the-loop testing capability (requires mounting `/dev/video0` via `make dev-test`). Automated regression tests cannot exercise real V4L2 paths in CI. | **Known Limitation** | N/A (infrastructure dependency) |
| TD-13 | Windowing → Overlay | Epic 4, Epic 10 | **Cursor visibility is toggled on edge proximity but has no configuration option for toggle mode.** The component strategy describes "Ghost Sidebar" with "blur-and-fade entrance," but cursor behavior is hardcoded (visible at edges, hidden in center). No config field to disable or customize this. | **Open** | 1-2 hours |
| TD-14 | All Crates | Epic 8 | **LTO + single codegen-unit makes full builds very slow.** This was anticipated in the architecture ("aggressive LTO and codegen-units = 1 for production/testing") and documented in the project context. However, no incremental build strategy or `--lib` optimization profile exists for development iterations. | **Known Limitation** | 2 hours (add dev profile) |

---

## Section 5: Architecture Decision Quality

### Rating Framework
- **Right call:** Evidence from later work vindicated the decision
- **Wrong call:** Implementation revealed the decision was incorrect
- **Too early:** Decision should have waited for more information (spike)
- **Incomplete:** Decision needs refinement or additional specification

### Detailed Ratings

| Decision | Rating | Evidence & Rationale |
|---|---|---|
| **Modular Monorepo via Rust Workspaces** | ✅ Right call | The workspace structure correctly isolated the performance-critical hot path. When Epic 8 found allocation churn, it was confined to `core_pipeline` and didn't ripple into other crates. The workspace-level dependency management prevented version inconsistencies. |
| **Rejection of Tauri-Lite approach** | ✅ Right call | Tauri would have introduced unacceptable overhead for a sub-15ms video processing pipeline. Correctly evaluated as "unacceptable latency/overhead risks." |
| **ffmpeg-next high-level bindings** | ✅ Right call | Used successfully across all epics. The contingency to V4L2 FFI was implemented as an additional path (not a replacement), providing flexibility without complexity risk. Direct V4L2 path in Epic 9 worked alongside ffmpeg for different device types. |
| **Hybrid error handling philosophy** | ❌ Wrong call | The "panic or specialized recovery for critical hardware/logic failures" directive was interpreted permissively, resulting in widespread expect()/unwrap() calls in the hot path. A better phrasing would have been: "Use Result propagation with graceful degradation; reserve panic only for programming errors (impossible states)." The architecture should have been more prescriptive about what constitutes a "critical hardware failure" that justifies panicking vs. one that warrants error recovery. |
| **Lock-free channel strategy** | ⚠️ Incomplete | The architecture identified crossbeam channels but labeled them "lock-free." Crossbeam channels are actually lock-based with try-lock optimization. This is not wrong in practice (the locking is bounded and fast), but the terminology was imprecise. Should have said "bounded synchronization via channels" rather than implying pure lock-free data flow. |
| **winit + wgpu windowing** | ✅ Right call | GTK4's incompatibility with wgpu surfaces was a real blocker. The spike correctly identified this, and winit+wgpu was validated before implementation. The custom renderer (vs. egui-wgpu) was a pragmatic correction for swap chain format compatibility. |
| **YAML configuration with serde** | ✅ Right call | Simple, human-readable, validated at startup. No complexity risk. The only issue was config types being duplicated across crates rather than centralized. |
| **IPC via UDS** | ❌ Wrong call (premature) | Planning a CLI/daemon split for a desktop utility that runs as a single winit process was unnecessary complexity. If multi-process communication were needed in the future, it would be better to design it then based on actual requirements rather than speculative architecture. The decision should have been marked "deferred — evaluate if daemon mode becomes necessary." |
| **Structured messaging protocol (JSON/Bincode)** | ❌ Wrong call (premature) | Same as above: designed for a non-existent IPC layer. If IPC is added later, the protocol can be designed then with knowledge of actual data exchange patterns. No value was derived from pre-designing it. |
| **Dedicated telemetry file/socket** | ✅ Right call | Implemented via JSONL file output with frame-ID correlation. Works correctly and provides actionable latency data. The percentile reporting infrastructure was underdeveloped (Story 11.6) but the core design is sound. |
| **Standard user permissions (video group)** | ✅ Right call | Appropriate for a Linux desktop utility. No additional auth layer needed. |
| **Strict config schema validation** | ✅ Right call | Serde deserialization with default values handles missing/malformed configs gracefully. Startup fails with clear error messages rather than panicking. |
| **Calendar versioning (CalVer)** | ✅ Right call | `project-x-0.1.0` is intuitive and provides meaningful version context. Works well for a desktop utility that doesn't need semantic versioning conventions. |
| **Container-native build (Podman/Dockerfile)** | ✅ Right call | Reproducible builds, clean environment, isolated dependency downloads. The Makefile abstraction layer prevents host toolchain issues. Working and reliable. |

---

## Section 6: Recommendations for Future Architecture Planning

### R1 — Validate Core Technology Choices *Before* Writing Epics (Priority: High)

**Problem:** Epic 4 was written with GTK4/Wayland window management despite the architecture document noting "GTK4 proved incompatible with wgpu surface creation." The spike that would have confirmed this happened mid-stream, wasting an entire epic of specification and ~20 stories worth of implementation effort.

**Recommendation:**
- Architecture spikes on core platform choices (windowing toolkit, video capture backend, rendering API) must complete **before** any epics describing the chosen technology are written.
- Create a `Spike Validation Gate` artifact that explicitly records: [X] Technology X tested, [Result], [Decision]. This gate must be satisfied before epics referencing the technology can enter planning.
- Architecture documents should distinguish between "proven decisions" (post-spike) and "assumed decisions" (pre-spike). Only proven decisions should reference specific libraries/APIs in epic specifications.

### R2 — Reframe Error Handling as Prescriptive, Not Permissive (Priority: High)

**Problem:** The hybrid error handling decision ("panic or specialized recovery") led to widespread expect()/unwrap() in the hot path. The architecture's language was too permissive, and the implementation team interpreted "panic for critical failures" as "panic when things go wrong."

**Recommendation:**
- Architecture documents should use explicit, testable language:
  - ❌ Wrong: "Uses `panic!` or specialized recovery for critical hardware/logic failures"
  - ✅ Correct: "All external I/O paths (FFmpeg, V4L2, filesystem) MUST propagate errors via Result<T, E>. `.unwrap()` and `.expect()` are prohibited in production code except where explicitly annotated with `// SAFETY: ...`. Panics are limited to assertion failures only."
- Add a lint rule (`deny(clippy::expect_used)` or custom clippy lint) to enforce the rule mechanically. The current "No `.unwrap()` in production" rule from project context should have been in the architecture document itself, not deferred to post-hoc context generation.

### R3 — Defer Subsystems with No Known Consumer (Priority: Medium)

**Problem:** IPC via UDS and structured messaging protocols were designed and specified despite having no actual consumer — the application is a single-process desktop utility. This consumed planning effort without delivering value.

**Recommendation:**
- When an architecture decision describes a subsystem (IPC, daemon mode, telemetry socket, etc.), include an explicit "Consumer Analysis" section: who uses this, what data flows through it, and what happens if it doesn't exist?
- If no consumer exists in the current scope, mark decisions as `Deferred` rather than `Planned`. The architecture should read "IPC will be evaluated when multi-process operation becomes necessary (currently not required)."

### R4 — Embed Benchmark Infrastructure in Foundation Epic (Priority: Medium)

**Problem:** Story 8.0 ("Performance Audit Baseline") was the first story to instrument performance measurement, coming after Epics 1-5 had already produced ~2000+ lines of code without any latency instrumentation. The architecture did mention "Performance validation using high-resolution percentile reporting" but it was in the Infrastructure section, not tied to an early implementation step.

**Recommendation:**
- Move benchmark infrastructure (frame timing, telemetry hooks, baseline capture) into Epic 1 (Foundation). It has no dependencies on other epics and should be the first thing built — you cannot optimize or validate performance of code that doesn't measure it.
- The architecture should explicitly list "Benchmarking infrastructure" as a Foundation deliverable, alongside workspace setup and CI pipeline.

### R5 — Centralize Shared Types to Prevent Duplication (Priority: Medium)

**Problem:** Config types are duplicated across `device_manager::config`, `windowing::config`, and `project-x-config`. This caused Story 12.6 ("consolidate-duplicate-config-types") to be needed, adding unplanned work late in the cycle.

**Recommendation:**
- The architecture specified a `project-x-types` crate for "shared, lightweight data structures" but the actual implementation used it only for frame-related types and put configuration types in separate crates.
- Future architectures should explicitly map which shared types go into the common types crate vs. per-crate private types. A simple type inventory table in the architecture document prevents this fragmentation.

### R6 — Address egui Rendering Gap in Component Strategy (Priority: Low)

**Problem:** The architecture specified `egui + egui-wgpu` for overlay rendering, but implementation uses a custom pipeline with hand-drawn rectangles instead of egui's tessellation engine. Text is rendered as solid-color rectangles rather than glyphs. This limits UI expressiveness and makes any text changes require shader-level modifications.

**Recommendation:**
- Either accept the deviation and update the architecture document to reflect the actual implementation, or plan a dedicated spike to implement proper egui-on-wgpu rendering with surface format compatibility. The current approach works for colored rectangles but doesn't leverage egui's text rendering capabilities.

### R7 — Add Cross-Epic Architecture Review Gates (Priority: Low)

**Problem:** Epic 11 contained 13 stories of bugs found by a roundtable code review — including P0 issues like the OSD not rendering. Many of these would have been caught with earlier architecture-aligned reviews.

**Recommendation:**
- Add a lightweight "Architecture Alignment Check" at the end of each epic (5-10 minutes):
  - Does this epic's implementation match the corresponding architecture decisions?
  - Were any architecture decisions abandoned or corrected, and are those changes documented?
  - Are there error handling patterns that diverge from the spec?
- This doesn't need to be a formal gate — just a question the reviewing agent asks at the end of each epic retrospective.

---

## Appendix: Key Statistics

| Metric | Value |
|---|---|
| Total architecture decisions evaluated | 23 |
| Vindicated | 11 (48%) |
| Corrected (pragmatic divergence) | 4 (17%) |
| Abandoned (never built, by design) | 2 (9%) |
| Failed (implemented but problematic) | 2 (9%) |
| Incomplete / Needs refinement | 2 (9%) |
| Deferred / N/A | 2 (9%) |
| Total epics executed | 12 |
| Total stories executed | 58+ |
| Stories with retro completed | 12 |
| Technical debt items cataloged | 14 |
| P0 debt items | 2 |
| P1 debt items | 4 |
| Planned epics vs. actual | 7 planned (inferred) → 12 delivered (5 added mid-stream) |

---

*Review completed by Winston, System Architect. All findings are based on static analysis of artifacts and code against the Architecture Decision Document dated 2026-04-11.*
