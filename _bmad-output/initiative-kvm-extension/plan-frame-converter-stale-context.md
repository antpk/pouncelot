---
title: 'Frame converter: stale swscale context, panicking guards, and per-frame AVFrame churn'
type: bugfix
ticket: ''
created: '2026-12-16'
status: in-progress
baseline_revision: '1de4327'
route: 'oneshot'
route_source: 'pinned'
risk: 'medium'
review: 'none'
review_source: 'pinned'
lenses_ran: []
review_loop_iteration: 0
context:
  - 'core_pipeline/src/frame_converter.rs'
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** `VideoConverter` has three defects in `core_pipeline/src/frame_converter.rs`:
(1) `ensure_frames` overwrites the stored src/dst dimensions that `get_context`
compares to decide whether to rebuild the swscale context, so after a resolution
change at the same pixel format the stale context is reused and every
`context.run` fails — black video until restart. (2) `get_context` and the
`FrameGuard` accessors use `.expect()` on FFmpeg paths; release builds are
`panic = "abort"`, so any failure kills the app. (3) The success path never
restores the `FrameGuard`, so the cached src/dst `AVFrame`s are freed after
every conversion and reallocated on the next frame (2 AVFrame allocs per frame).
The two frame-reuse tests assert nothing.

**Approach:** Track the swscale context's own parameter set (`ctx_params`)
separately from the frame-allocation dimensions and rebuild only when it
differs from the request. Make `get_context` return `Result` and propagate
errors to the callers' existing `Option` returns. Restructure the guard so the
frames are never taken out of the converter — they survive every exit path
(success, error, panic) and are reused — with non-panicking accessors. Add
real assertions: frame reuse across same-size conversions and context rebuild
on size change.

</frozen-after-approval>

## Implementation Notes

<!-- Agent-owned. Append-only during implementation. -->

- 2026-12-16: Implemented all four defects in `core_pipeline/src/frame_converter.rs`:
  - Added `ctx_params: Option<(Pixel, u32, u32, Pixel, u32, u32, Flags)>` tracked separately from the shared frame dims; `get_context` compares `ctx_params` against the requested params and rebuilds only when they differ — fixes the stale-context bug where `ensure_frames` overwrote the dims `get_context` compared.
  - `get_context` now returns `Result<&mut Context, Error>`; the three convert methods fetch the context BEFORE taking the `FrameGuard` and `return None` (logged) on `Err` — no `.expect()` on FFmpeg paths.
  - `FrameGuard<'a>` borrows the converter (`converter: &'a mut VideoConverter`); `Drop` restores both frames unconditionally, so the cached src/dst `AVFrame`s are reused on success AND error paths (no more per-frame AVFrame churn). Panicking `as_mut_pair`/`restore` accessors removed; direct `Option` field access via `let-else` with `error!` + `return None`, and `scale()` uses `.ok_or(Error::InvalidData)`.
  - Frame-reuse tests now assert via a `#[cfg(test)]` counter `TEST_FRAME_ALLOC_COUNT` (delta 0 across two same-size conversions); new `test_resolution_change_rebuilds_sws_context` asserts `ctx_params` changes 4x4→8x8; old take/restore tests rewritten for the Drop-based restoration flow.

  - 2026-12-16 (re-implementation after worktree loss): final state on branch
    `fix/frame-converter-stale-context` matches the notes above with two
    corrections: (a) the convert methods take the `FrameGuard` first and then
    fetch the context through `guard.converter` (disjoint-field borrows), not
    before the guard; (b) there is no `scale()` method in this file — the
    `.ok_or(Error::InvalidData)` note referred to lost work. Tests as described:
    `test_frames_reused_across_same_size_conversions` (TEST_FRAME_ALLOC_COUNT
    delta 2 then 0) and `test_resolution_change_rebuilds_sws_context`
    (ctx_params 4x4 → 8x8), plus `test_frameguard_drop_restores_frames_on_unwind`
    rewritten for Drop-based restoration via `catch_unwind`.

## Plan Change Log

## Review Triage Log

Review route pinned to 'none' — no lenses ran.

## Verification

**Commands:**
- `make native-check` -- expected: SUCCESS, no warnings in changed code
- `make native-test` -- expected: SUCCESS, core_pipeline tests pass including new
  reuse/stale-context assertions