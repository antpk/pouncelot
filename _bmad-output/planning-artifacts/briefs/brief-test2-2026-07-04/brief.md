---
title: Project X — Product Brief (KVM Extension)
status: draft
created: 2026-07-04
updated: 2026-07-04
topic: project-x
version: 1
---

# Project X — Product Brief

## Vision

Project X is a Linux desktop utility that lets a **Hardware Specialist** see and control remote machines from a single physical control station. The control station receives video input from the target via a V4L2 capture card, and sends keyboard/mouse input back to the target via a CH9329 serial HID bridge. Where the CH9329 is not available, Project X continues to function as a high-fidelity monitoring tool — see only.

This is **not** a software KVM (like Synergy or Barrier) that shares input over a network. Project X's control station is physically co-located with both the target's video output and its HID input path, giving it tight latency characteristics and direct hardware access that purely software solutions cannot match.

## Scope

**In scope for Phase 2 (KVM MVP):**
- Keyboard forwarding from Project X to target via CH9329 (standard HID Boot Keyboard report)
- Mouse forwarding — absolute coordinates, scaled to target display resolution
- "See only" mode — graceful fallback when CH9329 is absent or disabled
- Configuration-driven KVM enable/disable per-target
- Keyboard input into BIOS, Windows login screen, Linux desktop, and macOS — basic HID compatibility

**Out of scope for Phase 2 (parked):**
- Multiple target machines from a single control station (Phase 3)
- Network-based input forwarding (Synergy/Barrier competitor path)

## Functional Requirements

### Must Have

| FR | Description |
|----|-------------|
| **FR1** | Forward keyboard input from Project X to target via CH9329. Support all standard keys and modifiers. |
| **FR2** | Forward mouse input — relative mode (dx/dy deltas) as default. Support click, movement, and scroll wheel. Absolute coordinate mode can be added later for precise cursor placement when targeting a running desktop OS. |
| **FR3** | KVM is configurable per-target: enabled (forward input) or disabled (see only). |
| **FR4** | On startup without CH9329 present or configured, Project X operates as a monitoring tool with no error and a non-blocking informational indicator that KVM is unavailable. |
| **FR5** | Modifier keys must work reliably for boot/login-screen scenarios (e.g., Ctrl+Alt+Del on Windows, Fn+Cmd+Esc on Mac). |
| **FR6** | KVM starts in a **passive** state: CH9329 connection established, input not forwarded. User must explicitly enable forwarding to control the target. |
| **FR7** | Configurable toggle gesture (default: triple-Ctrl within configurable time window) enables/disables forwarding. Only fires when Project X window has focus. Enables quick-release and deliberate re-enable. |

### Nice to Have (if time permits)

| Feature | Notes |
|---------|-------|
| Multimedia keys (play/pause, volume) | Useful for media control on target — add if time permits. |
| Absolute coordinate mouse mode | Precise cursor placement for desktop OS targets — add if time permits. |
| KVM connection status indicator | Overlay indicator showing connected/disconnected/error state — add if time permits. |

## Non-Functional Requirements

| NFR | Requirement |
|-----|-------------|
| **NFR1 — Latency** | Keyboard input latency (egui event → serial packet transmitted): ≤5ms at 115200 bps. Mouse position update latency: ≤10ms. These are significantly lower than the existing video pipeline latency targets because HID packets are small and don't require buffer allocation or GPU submission. |
| **NFR2 — Platform Coverage** | Keyboard + mouse must work on BIOS/UEFI boot screens, Windows login and desktop, Linux desktop (X11 and Wayland), and macOS. CH9329 emulates a standard USB HID Boot Keyboard and Mouse — compliance with these standards is assumed but must be validated on real hardware for each target platform. |
| **NFR3 — Reliability** | Serial port errors (disconnection, permission denied, busy) must not crash Project X or disrupt video pipeline. KVM errors should be handled gracefully with a clear error message and auto-reconnect attempt. The existing `panic = "abort"` profile does not need to apply to the input_forwarder module — structured error handling is appropriate here. Permission detection at startup should probe the target distro (dialout on Debian/Ubuntu, uucp on Arch, etc.) and suggest the correct group if access fails. |
| **NFR4 — Extensibility** | Architecture must support future extension points: password manager credential injection, AI agent see-and-control pipelines, multi-target expansion (multiple capture cards + multiple CH9329 devices). The `input_forwarder` crate should have a clean trait/adapter interface for swapping or extending input protocols beyond CH9329. |

## Technical Constraints

- **Language**: Rust 2021, Cargo workspace (existing 6-crate structure)
- **New crate**: `input_forwarder` — separate workspace member for KVM functionality. Dependencies: `serialport` (blocking I/O on dedicated worker thread), potentially `evdevil` if physical device forwarding is needed later.
- **Threading model**: Serial I/O must not block the video pipeline; a dedicated worker thread pattern is required.
- **Configuration**: KVM settings live in `project-x-config` crate. Device paths use `/dev/serial/by-id/` symlinks.
- **Existing integration points**: Intercept egui events in winit event loop (when egui is not consuming keyboard input). Wire up from `cli_interface` binary entry point.
- **No host toolchain changes** — containerized build via Makefile targets (`make check`, `make test`).
- **Known constraint**: Real CH9329 hardware required for integration testing. Unit tests alone cannot validate protocol-level correctness (learned from Story 12-4 frame dedup failure).

## Open Questions

1. **Target display resolution** — the CH9329 uses a 12-bit coordinate space (0–4095). Mouse scaling requires knowing the target's current resolution, which is not directly observable when targeting BIOS or headless machines. **Decision:** User-configurable per-target with sensible defaults; must work without auto-detection. **Validation required:** Confirm with real hardware that manual config is acceptable for all target types.

2. **Multi-monitor precision** — CH9329's 12-bit space applies regardless of target display count. Edge-of-screen cursor positioning degrades on multi-monitor setups. **Decision:** Accept degraded precision as-is for MVP. **Validation required:** Confirm on a real multi-monitor target that degradation is within acceptable bounds.

3. **Serial port permissions** — Linux requires `dialout` group membership. **Decision:** Document in README; no automated setup in Phase 2. **Validation required:** N/A — this is a documentation item only.

4. **CH9329 vs CH9329F** — the F variant supports higher baud rates and HSIC. **Decision:** MVP targets base CH9329 only. **Validation required:** Confirm which variant is available for testing before implementation.

5. **Future extensibility (password manager, AI agent)** — these are Phase 3+ extensions with significant scope. **Decision:** Architect a clean trait/adapter interface in `input_forwarder` for custom HID reports; do not implement credential delivery or AI agent pipelines now. **Validation required:** N/A — this is an architectural constraint that can be verified in code review.

## Artifacts Referenced

- Existing PRD v2 reconciliation: `_bmad-output/planning-artifacts/prds/prd-project-x-2026-05-22/prd-v2-reconciliation.md`
- CH9329 KVM research: `_bmad-output/planning-artifacts/research/ch9329-kvm-integration.md`
- Existing architecture: `_bmad-output/planning-artifacts/design/` (component strategy, epic list, UX design)
- Sprint status tracking (Epics 1–12 completion): `_bmad-output/implementation-artifacts/sprint-status.yaml`

## Next Steps

- [ ] Obtain sign-off on this brief before proceeding to planning
- [ ] Validate assumptions with target hardware availability (CH9329 module, capture cards)
- [ ] Confirm scope boundary: is KVM the sole Phase 2 initiative, or do deferred items (A/V sync, stale symlink) compete for priority?
- [ ] Create architecture spike for `input_forwarder` crate (similar to Epic 6's wgpu validation)
- [ ] Draft epics and stories following established BMad workflow

---

*Brief created 2026-07-04. Draft — review decisions and open questions. Invoke `bmad-help` for next steps in the BMad method.*
