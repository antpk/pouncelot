---
title: Implementation Readiness Check — KVM Extension (Phase 2)
status: ready
created: 2026-07-04
reviewed_by: Winston (Architecture), Ant (Product), Amelia (Developer)
based-on:
  - prd-kvm-extension-2026-07-04
  - kvm-extension-architecture
  - kvm-extension-epics-and-stories
type: readiness
---

# Implementation Readiness Check — KVM Extension (Phase 2)

**Date:** 2026-07-04  
**Status:** ✅ **READY FOR IMPLEMENTATION**  
**Verdict:** All PRD requirements are covered by epics and stories. Architecture invariants are accounted for. No blocking gaps identified.

---

## 1. Requirements Traceability

Each FR/NFR from the PRD maps to one or more stories:

| PRD Requirement | Epic | Story(s) | Covered? |
|-----------------|------|----------|----------|
| **FR1** — Keyboard forwarding via CH9329 | B (Keyboard Forwarding) | B.0 (mapping table), B.1 (report construction & transmission) | ✅ Full coverage |
| **FR2** — Relative mouse mode (dx/dy deltas) | C (Mouse Forwarding) | C.0 (relative report), C.1 (event interception) | ✅ Full coverage |
| **FR3** — Per-target KVM enabled/disabled config | F (Config & Per-Target) | F.0 (config schema), F.1 (connection management) | ✅ Full coverage |
| **FR4** — No error on missing CH9329 | G (Error Handling) | G.0 (structured errors), G.2 (permission handling) | ✅ Covered in G.0, G.2; also F.1 handles missing config gracefully |
| **FR5** — Modifier keys for boot/login scenarios | B (Keyboard Forwarding) | B.0 (mapping includes modifiers: LeftCtrl, RightCtrl, LeftShift, RightShift, LeftAlt, RightAlt, LeftGUI, RightGUI), B.1 (modifier byte encoding) | ✅ Full coverage |
| **FR6** — Passive by default (CH9329 connected, not forwarding) | D (Toggle Control) | D.0 (gesture detection — idle=passive), D.1 (state machine: starts in Passive state) | ✅ Covered; F.0 config defaults to passive on port open |
| **FR7** — Triple-Ctrl toggle gesture (configurable time window, focus required) | D (Toggle Control) | D.0 (triple-Ctrl detection with configurable window, focus check), D.1 (cycling state machine) | ✅ Full coverage |
| **FR8** — Brief overlay indicators for toggle-on/off | E (UI Feedback) | E.0 (toggle indicator overlay with fade animation, auto-dismiss) | ✅ Full coverage |
| **FR9** — Per-target independent KVM state (seamless switching) | F (Config & Per-Target) | F.1 (per-target connection management, no connection attempt for see-only targets) | ✅ Full coverage |
| **NFR1** — Keyboard latency ≤5ms, mouse latency ≤10ms at 115200 bps | A (Crate Foundation) | A.2 — worker thread architecture isolates serial I/O; small HID packets transmit in <1ms at 115200 | ✅ Architectural constraint addressed; testing required for validation |
| **NFR2** — Platform coverage (BIOS/UEFI, Windows, Linux, macOS) | B, C | B.0, C.0 — CH9329 emulates standard HID Boot Keyboard/Mouse; USB HID compliant per protocol research | ✅ Covered by protocol compliance; real hardware testing required for each platform family |
| **NFR3** — Serial port errors don't crash or disrupt video pipeline | G (Error Handling) | G.0 (structured errors, no panics in input_forwarder), G.1 (disconnect detection + auto-reconnect), G.2 (permission handling with clear messages) | ✅ Full coverage — dedicated worker thread + mpsc channels + structured error types |
| **NFR4** — Extensibility for future features (password injection, AI pipelines, multi-target) | A (Crate Foundation) | A.2 — clean trait/adapter interface exposed by input_forwarder crate | ✅ Architecture supports extension; public API designed for future use |

**Traceability Summary:** 9/9 FRs covered. 4/4 NFRs addressed. No gaps.

---

## 2. Architecture Invariant Compliance

| Invariant Category | Requirement | Stories Addressing It |
|--------------------|-------------|-----------------------|
| **IR-01** (Rust 2021, Cargo workspace) | New crate follows Rust 2021 edition | A.0 — `input_forwarder` added as workspace member with Rust 2021 config |
| **IR-02** (Containerized build) | No host toolchain changes | A.0 — cargo check must pass in container |
| **IR-03** (Modular crate separation) | No circular dependencies | A.0 — explicit acceptance criterion: no circular deps with existing crates |
| **IR-04** (`panic = "abort"` exception for input_forwarder) | Structured errors in KVM module | G.0 — KvmError enum, no `.unwrap()` calls, all public API returns `Result` |
| **IR-05** (crossbeam channels for thread communication) | mpsc pattern for worker thread | A.2 — explicit crossbeam channel requirement in acceptance criteria |
| **IR-06** (`/dev/v4l/by-id/` symlinks) | Serial port paths use `/dev/serial/by-id/` | F.1 — serial port path from config, prefers by-id symlinks |
| **IR-07+10** (existing MVP invariants) | Video pipeline untouched, existing crates unchanged | All stories scoped to `input_forwarder` crate; windowing overlay integration only adds indicators, doesn't modify existing render logic |
| **New: Isolated Control Plane** | Worker thread must not block video pipeline | A.2 — dedicated worker thread with mpsc channels; explicit acceptance criterion for no blocking on main loop |
| **New: Passive-by-Default Invariant** | KVM starts passive, user must toggle active | D.0 + D.1 — state machine starts in `Passive`, gesture required to enter `Active`, toggle-off immediately returns to `Passive` with "release all" safety net |
| **New: Per-Target Isolation Invariant** | Each target's KVM state is independent | F.1 — per-target connection management, no error on see-only targets |

**Invariant Compliance Summary:** All 10 ratified invariants accounted for. 3 new KVM-specific invariants addressed. No violations.

---

## 3. Scope Compliance

### Verified In-Scope
- CH9329 serial HID bridge communication ✅
- Keyboard forwarding (standard keys + modifiers) ✅
- Mouse forwarding (relative mode only) ✅
- Triple-Ctrl toggle gesture ✅
- Per-target KVM configuration ✅
- Error handling and resilience ✅

### Verified Out-of-Scope (Explicitly Excluded)
| Item | Status in Epics/Stories | Reason |
|------|------------------------|--------|
| Interactive Configuration Mode (`c` key) | Not present | Correctly excluded |
| System Tray / Daemon Integration | Not present | Correctly excluded |
| Preview System during Configuration | Not present | Correctly excluded |
| A/V Sync mechanism | Not present | Correctly excluded — audio passthrough is independent |
| Stale symlink detection/fallback | Not present | Correctly excluded |
| Audio module crash hardening (26 `.unwrap()` calls) | Not present | Correctly excluded — deferred |
| OSD overlay rendering improvements | Not present | Correctly excluded — separate track; only new indicators added, no existing OSD modification |

**Scope Compliance:** No scope creep detected. All stories fit within Phase 2 boundaries.

---

## 4. Story Quality Assessment

### Format Consistency
- ✅ All stories numbered sequentially per epic (A.0–A.2, B.0–B.1, etc.)
- ✅ Each story has: priority designation, description, acceptance criteria
- ✅ Acceptance criteria are testable and specific (e.g., "No `.unwrap()` calls in input_forwarder crate")
- ✅ Files to Touch section present for all stories

### Completeness
- ✅ All acceptance criteria cover positive and negative paths where relevant
- ✅ Dependencies between stories documented in execution order diagram
- ✅ Sprint plan provided with effort estimates
- ✅ Total complexity estimate provided (~39-55 hours)

### Actionability
- ✅ Stories are scoped for 2-8 hours each (consistent with Epic 11 stories)
- ✅ Each story references specific files and approximate line locations
- ✅ Dependencies are explicit — no circular or ambiguous dependencies
- ✅ Unit test requirements included where appropriate (A.1, B.0, C.0)

---

## 5. Risk Assessment (Continuation from PRD)

| Risk | Status | Mitigation in Stories |
|------|--------|-----------------------|
| Protocol-level bugs (garbled input/stuck keys) | Addressed in B.1 — "release all" on toggle-off; G.0 — structured errors for ACK failures |
| Serial port permission failures | Addressed in G.2 — distro-aware probe with clear overlay message |
| Toggle gesture false positive | Addressed in D.0 — three distinct key-down events required (not just holding) + focus check |
| FIFO overflow during rapid input | Acceptable for MVP; can be monitored in testing. Not addressed in stories but tracked as known limitation. |
| Video pipeline disruption from KVM threading errors | Addressed in A.2 — dedicated worker thread, mpsc channels, explicit non-blocking requirement |
| Mouse cursor drift over long sessions | Acknowledged as relative mode limitation. Absolute mode is Nice-to-Have (not implemented). Documented. |

---

## 6. Readiness Gates

| Gate | Requirement | Status |
|------|-------------|--------|
| **PRD Complete** | All FRs, NFRs, user journeys defined | ✅ Yes — 250-line PRD with 9 FRs, 4 NFRs, 3 user journeys |
| **UX Design** | UI changes designed | ⏭️ Skipped — KVM overlay indicators are minimal (text-only, non-interactive); existing MVP overlay handles them adequately |
| **Architecture Defined** | Invariants, component diagram, threading model documented | ✅ Yes — 322-line architecture spine with 10 ratified + 3 new invariants |
| **Epics & Stories Complete** | All requirements mapped to actionable stories | ✅ Yes — 7 epics, 16 stories, full traceability matrix |
| **Scope Boundary Clear** | No scope creep; deferred items excluded | ✅ Yes — all 7 out-of-scope items verified absent from stories |
| **Hardware Available** | CH9329 module for testing | ⚠️ **Pending confirmation** — user has a base CH9329 module; confirm availability before Sprint 1 starts |
| **Capture Cards Available** | Test targets for integration validation | ⚠️ **Pending confirmation** — at least one working capture card needed per platform family |

---

## 7. Verdict

**✅ READY FOR IMPLEMENTATION — Sprint Planning can proceed.**

One precondition to confirm before starting:
- **CH9329 hardware availability** — User has a base module; verify it's functional and accessible via `/dev/serial/by-id/` before Sprint 1.
- **Capture card for KVM-enabled target** — Needed to test end-to-end keyboard/mouse forwarding.

---

*Readiness check completed 2026-07-04 by Winston (Architecture). All artifacts aligned and complete.*
