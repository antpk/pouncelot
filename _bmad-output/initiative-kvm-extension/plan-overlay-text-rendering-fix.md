---
title: 'Redesign egui overlay with visible text labels'
type: bugfix
ticket: 'overlay-text-rendering-fix'
created: '2026-12-16'
status: ready-for-dev
baseline_revision: 'f99c0a4'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context: ['windowing/src/overlay.rs', '_bmad-output/initiative-kvm-extension/tickets/epic-ui-feedback-indicators/overlay-text-rendering-fix.md']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** egui overlay output was never painted, so `overlay.rs` grew stale comments and no text labels. A parallel worker wires egui-wgpu in `window.rs`; this ticket redesigns `Overlay::render` so every visual element draws visible text through egui.

**Approach:** Painter-based `egui::Area`s (`Order::Foreground`, `interactable(false)`) with one consistent style: rounded panels (radius 8), fill `Color32::from_black_alpha(170)`, `FontId::proportional`, light text `Color32::from_gray(235)`, 12px margins. Elements: OSD panel (top-right), KVM toggle indicator with text ("KVM ACTIVE"/"KVM PASSIVE"), feed flash ("Feed {n}", size 40), pulse corner dot, error overlay (dim + red border + centred text size 22), instability yellow border, restyled telemetry strip, KVM status inside OSD or bottom-left pill when hidden.

## Boundaries & Constraints

**Always:**
- ONLY `windowing/src/overlay.rs` may be edited. Never touch `window.rs` (parallel worker owns it).
- Keep every existing public method and signature: `set_error_state`, `flash_feed_id`, `show_pulse`, `record_telemetry`, `set_instability`, `set_kvm_connection_status`, `show_osd`, `is_osd_visible`, `update_osd_info`, `get_osd_display_string`, `has_feed_flash`, `get_error_state`, `has_telemetry`, `get_instability`, `render`, `render_active_edges`, `show_toggle_indicator`, `has_active_feedback`, `has_kvm_toggle_flash`, `get_kvm_toggle_flash`. New pub methods allowed (`needs_repaint`).
- Remove stale comments ("Egui Area widgets are never tessellated", "Phase 3 wgpu pipeline").
- No `.unwrap()` in non-test code; no `println!` (log via `log` crate).
- `render_active_edges` keeps working unchanged in behavior.

**Never:**
- No changes to `window.rs`, `Cargo.toml`, or any other file.
- No new dependencies.

## Tasks and Acceptance Criteria

- Task 1: Redesign `Overlay::render(&self, ctx)` with all 8 elements per spec.
  Acceptance: WHEN each state is active, the corresponding element renders with visible text at the specified position/style.
- Task 2: `show_toggle_indicator` doc updated; indicator draws "KVM ACTIVE" (green) / "KVM PASSIVE" (amber) with 30ms fade-in / 1400ms hold / 70ms fade-out alpha envelope over `TOGGLE_INDICATOR_DURATION_MS`.
  Acceptance: WHEN flash active, text shapes contain "KVM ACTIVE" or "KVM PASSIVE".
- Task 3: Add `pub fn needs_repaint(&self) -> bool` = osd visible || has_active_feedback() || has_kvm_toggle_flash().
  Acceptance: returns true for each of those states.
- Task 4: Headless unit tests in `#[cfg(test)]` module: helper runs `egui::Context::default()` + `RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.,720.))), ..Default::default() }` through `ctx.run_ui`, collects text from `FullOutput.shapes` (walk `ClippedShape.shape`, `Shape::Text(t)` → `t.galley.text()`, recurse `Shape::Vec`). Tests: toggle active/passive, OSD after `update_osd_info("Cam",1920,1080,true)` + `show_osd` contains "Cam" and "1920×1080", `flash_feed_id(1)` contains "Feed", error state shows Display text, OSD text within 1280×720 (x <= 1280).
  Acceptance: all tests pass headless via `make native-test`.

</frozen-after-approval>

## Code Map

- `windowing/src/overlay.rs` — everything. `render()` at ~L274, `render_active_edges` ~L449, `show_toggle_indicator` ~L504, `TelemetryStrip::render` ~L592. No `#[cfg(test)]` module exists yet — add one.
- `windowing/src/window.rs` — READ ONLY. Calls `overlay.render(ctx)` inside `egui_ctx.run_ui` (result currently discarded; parallel worker fixes), `render_active_edges` separately, plus all state setters/getters.
- egui 0.34.2 API facts (verified): `FullOutput.shapes: Vec<epaint::ClippedShape>`; `ClippedShape { clip_rect, shape }`; `Shape::Text(epaint::TextShape { pos, galley: Arc<Galley>, .. })`; `Galley::text() -> &str`; `Galley.pos: Pos2`; `RawInput.screen_rect: Option<Rect>`; `Painter::layout_no_wrap(String, FontId, Color32) -> Arc<Galley>`; `Area::interactable(bool)`.

## Implementation Notes

Oneshot: spec arrived complete and pinned; no open questions, so plan was frozen directly from the ticket.

## Verification

**Commands:**
- `make native-check` -- expected: SUCCESS (no errors)
- `make native-test` -- expected: all tests pass, single-threaded headless