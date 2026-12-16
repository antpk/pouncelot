---
title: "Close overlay redraw races and edge cases from review"
type: bugfix
ticket: none
created: 2026-12-16
status: built
baseline_revision: cc88071
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: none
lenses_ran: []
review_loop_iteration: 0
context: "_bmad-output/initiative-kvm-extension/"
---

# Close overlay redraw races and edge cases from review

## Intent

### Problem

Code review of the overlay redraw machinery (commits 111e281..cc88071) surfaced seven defects in `windowing/src/window.rs` and `windowing/src/overlay.rs`:

1. **State capture race**: `overlay_was_live` / `last_overlay_generation` are recorded after `present()`, but `overlay.render()` evaluated the overlay's timers earlier inside `run_ui`. An overlay element drawn at draw time that expires before the capture never gets its clear frame.
2. **Redraw spin when render() returns early**: `overlay_redraw_due()` bypasses the 16 ms throttle for clear-frame and generation-changed paths, and the bookkeeping timestamps only update after a successful present. A minimized/occluded window (render returns before present: zero size, Timeout, Occluded) therefore requests a redraw on every event-loop pass.
3. **Dirty-state loss**: `WindowCommand::RedrawRequested` *assigns* `frame_dirty` from freshly-collected state; if a second wake finds the frame channel empty it can drop an unpresented frame that the first wake set `new_frame_pending` for. `WindowCommand::Frame` never sets `frame_dirty` at all.
4. **Resize does not repaint**: after `renderer.resize()` there is no `request_redraw()` / `frame_dirty` set, so a resized-while-idle window can show a stale or stretched frame.
5. **Error-overlay expiry not fully covered**: `needs_repaint()` reaches error expiry only indirectly via `has_active_feedback()`; extract `error_visible()` as the single source of truth and reference it explicitly.
6. **KVM pill on "See-only"**: `render_kvm_status_pill` shows the pill for any status that is not "Connected", so a see-only target has the pill permanently on screen.
7. **Physical vs logical pointer coordinates**: the `PointerButton` egui event uses physical `last_mouse_pos` while `PointerMoved` divides by the scale factor — buttons land at the wrong place on HiDPI.

### Approach

Fix each defect in place, one commit per item, keeping the winit event-loop hot path non-blocking and the existing redraw-throttle contract ("overlay elements may be at most one redraw interval late"). All changes are confined to the two named files.

## Boundaries & Constraints

- Scope: `windowing/src/window.rs` and `windowing/src/overlay.rs` only.
- No `.unwrap()` in production code; propagate with `?`.
- Keep the event-loop hot path non-blocking: no disk I/O, no per-frame allocation outside buffer pools.
- A clear frame or state-change frame may be at most one redraw interval late — acceptable per review.
- Tests run single-threaded (`make test`); windowing tests need Xvfb (`DISPLAY=:99`) and `env_logger::init()`.
- Never shell out to the ffmpeg CLI; `ffmpeg-next` bindings only (not relevant here but standing rule).
- Do not write CH9329 configuration or touch that code path (standing AGENTS.md rule).

## Task Rationale

Fixing these closes correctness gaps in the redraw contract that would manifest as flicker-free overlays that occasionally stick (stale error pill, stale KVM status, dropped frames after resize or wake races) and CPU spin on occluded windows. All fixes are small and local; the risk is medium because the redraw path is timing-sensitive.

## Acceptance Criteria

- AC-1 (EARS): WHEN `overlay.render(ctx)` evaluates overlay timers in `run_ui` AND an overlay element expires before the post-present bookkeeping runs, THE SYSTEM SHALL assign the post-present bookkeeping (`overlay_was_live`, `last_overlay_generation`) the values captured immediately before `run_ui`.
- AC-2 (EARS): WHEN `overlay_redraw_due()` is evaluated for any of {live, clear-frame, generation-changed} AND less than `OVERLAY_REDRAW_INTERVAL_MS` has elapsed since the last requested overlay redraw, THE SYSTEM SHALL return `false` (throttled), and `OVERLAY_REDRAW_INTERVAL_MS` SHALL be 15.
- AC-3 (EARS): WHEN `WindowCommand::RedrawRequested` finds the frame channel empty AND `new_frame_pending` or overlay liveness/generation state indicates pending work, THE SYSTEM SHALL keep `frame_dirty` set (OR-accumulate, not assign). WHEN a `WindowCommand::Frame` is handled, THE SYSTEM SHALL set `frame_dirty = true`.
- AC-4 (EARS): WHEN a `WindowEvent::Resized` with positive width and height is processed, THE SYSTEM SHALL set `frame_dirty = true` and call `request_redraw()` on the window.
- AC-5 (EARS): WHERE an error overlay was set within the last 5 seconds, `Overlay::needs_repaint()` SHALL return `true` via an explicit `error_visible()` clause, and `has_active_feedback()` SHALL reuse the same helper.
- AC-6 (EARS): WHEN `kvm_connection_status` is "See-only" and the OSD panel is hidden, THE OVERLAY SHALL NOT render the KVM status pill; the pill SHALL render only for "Disconnected" or statuses starting with "Err".
- AC-7 (EARS): WHEN a `PointerButton` egui event is synthesized from a physical mouse position, THE SYSTEM SHALL divide the coordinates by the window scale factor before pushing the event, matching the `PointerMoved` path.
- AC-8: `make native-check` emits no warnings; `make native-test` passes (single-threaded) including updated and new unit tests for items 2, 5, 6.

## Implementation Notes

*Append-only. Start with the short "why" for oneshot; add entries as implementation diverges.*

- One-shot route, review: none. Seven independent, review-pinned defects; each is a localized edit in one of two files. Doing them as separate commits keeps each change bisectable.
- Item 5 divergence from spec wording: at HEAD `needs_repaint()` already reaches error expiry indirectly through `has_active_feedback()` (which ORs a 5 s error check). The spec's ask ("add `error_visible()` … to `needs_repaint()`, keep `has_active_feedback()` consistent") is satisfied by extracting `error_visible()` as the single source of truth, using it in both `has_active_feedback()` and as an explicit clause in `needs_repaint()`.
- Item 2 test impact: existing tests `overlay_redraw_clear_frame_bypasses_throttle` and `overlay_redraw_generation_change_bypasses_throttle` assert the bypass behaviour and must be rewritten to assert throttling within the interval and firing after it. The live-overlay throttle test's 16 ms boundary becomes 15 ms.
- TelemetryStrip test gotcha: `record()` no-ops within 16 ms of `last_update` (default = construction time), so telemetry tests must age `overlay.telemetry.last_update` first (settable from the in-file test module).
- Built 2026-12-16 as commits 6fa6487 (item 1), 09abbda (item 2), 1dd219f (item 3), 84a0185 (item 4), 2e151ed (item 5), 304fa66 (item 6), c492ac6 (item 7) on `fix/overlay-redraw-races`, baseline cc88071. No further divergences beyond those noted above.
- Verification: `make native-check` clean (0 warnings); `make native-test` (single-threaded) all green — windowing 110 passed / 0 failed, incl. rewritten throttle tests, error-overlay repaint lifecycle, generation-bump, telemetry freshness/staleness, and "See-only" pill suppression; full workspace 0 failures.

## Plan Change Log

- 2026-12-16: Plan created from review findings (7 items), route=oneshot pinned by requester.
- 2026-12-16: All 7 items implemented, committed, and verified; status → built.

## Review Triage Log

- n/a — review: none on this route.

## Verification

- Commands:
  - `make native-check` — expect: clean, no warnings.
  - `make native-test` — expect: all tests pass, single-threaded.
- Expected results: no warnings from check; zero test failures; new tests cover clear-frame/generation-change throttling (item 2), error-overlay expiry + telemetry freshness (item 5), and "See-only" pill suppression (item 6).