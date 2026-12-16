---
title: 'Overlay review fixes: OSD timeout math, premultiplied alpha, edge colour, state_generation bumps, timing tests'
type: bugfix
ticket: ''
created: '2026-12-16'
status: built
baseline_revision: '8bd8c6a26114616cce235786f81f88653115a5a9'
route: oneshot
route_source: auto
risk: low
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 1
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** Review of `windowing/src/overlay.rs` found: (1) the OSD stays visible ~6 s instead of 3 s because `is_osd_visible()` and the panel fade use `until.elapsed()`, which saturates to 0 for a future instant; (2) `with_alpha` rebuilds `from_rgba_unmultiplied` from already-premultiplied channels, double-premultiplying translucent non-black colours; (3) the edge indicator uses an additive `from_rgba_premultiplied(0, 255, 255, 60)` (rgb > a); (4) the toggle-indicator alpha envelope and other timed fades are inline and untestable; (5) `state_generation` is not bumped on `flash_feed_id`, `show_pulse`, `show_toggle_indicator`, `show_osd`, or changed `update_osd_info`, so window.rs may not redraw immediately on an overlay change with no video.

**Approach:** Extract the OSD visibility/fade and the toggle-indicator envelope into pure functions of a time argument so boundary behaviour is testable without sleeping; fix the three colour/alpha defects at their sites; bump `state_generation` on every overlay mutation that changes what is drawn; add headless tests covering all timing, repaint, generation, and colour-envelope behaviour.

</frozen-after-approval>

## Implementation Notes

Oneshot route rationale: the change is confined to one file (`windowing/src/overlay.rs`), the production-code delta is small and mechanical (the full spec came from a completed review with exact fixes), and the parent thread requires fully autonomous execution — the full route's plan-approval checkpoint would need a human. Risk is low: visual-only behaviour, covered by the new headless tests.

## Verification

**Commands:**
- `make native-check` -- expected: SUCCESS, zero warnings
- `make native-test` -- expected: all tests pass, single-threaded

## Review Triage Log

Quick-lens review (single reviewer pass) produced 5 findings. Verified against the code; verdicts decided by the implementer per step-oneshot rules.

1. **Stale `state_generation` doc comments** (overlay.rs field + accessor docs still said "persistent (non-timed)" changes only; window.rs has the same stale contract). Verdict: **low, real — patched** the overlay.rs side in 146187e. The window.rs doc portion is **deferred** (task scope forbids editing window.rs); recorded in `deferred-work.md`.
2. **Unconditional `state_generation` bump in `show_osd` bypasses the 16 ms redraw throttle** — window.rs:2593-2597 calls `show_osd()` on every `MouseMoved` while the cursor is in an edge zone, so an unconditional bump made every mouse move look like a fresh overlay change, defeating the throttle while the OSD was visible. Verdict: **medium, real — patched** in 146187e: bump only on the hidden→visible transition (repeated calls just re-arm the timer; redraws while visible are already covered by `is_osd_visible()`), plus regression test `show_osd_bumps_generation_only_on_start`.
3. **`record_telemetry` changes what is drawn without bumping `state_generation`.** Verdict: **deferred** — pre-existing (never bumped before this change), the frozen intent enumerated exactly the five bump sites which exclude it, and telemetry is recorded from the frame pipeline so video frames drive redraws. Recorded in `deferred-work.md`.
4. **Edge-colour fix (defect 3) had no regression test** — a revert to `from_rgba_premultiplied` would pass the suite. Verdict: **real — patched** in 7854486: extracted the construction into pure `fn edge_indicator_color() -> Color32` and added `edge_indicator_color_is_valid_premultiplied` asserting the premultiplied invariant (rgb ≤ a) and that the colour is not the additive construction.
5. **`debug!` log lost from `is_osd_visible`.** Verdict: **rejected (low)** — observability-only; the old log fired on every query while the OSD was visible (exactly the noise being removed), the visibility/fade math is now a pure function covered by tests, and `show_osd` still logs on start.
