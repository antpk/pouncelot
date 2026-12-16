---
title: 'Fix unbounded allocation in standalone PoolBuffer::from_video'
type: bugfix
ticket: ''
created: '2026-12-15'
status: built
baseline_revision: '94265369a9193d6a35ad59a1e4d29fb7999d7a48'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** `PoolBuffer::from_video(id, frame)` in `project-x-types/src/frame.rs` builds a throwaway `BufferPool` whose `buffers` Vec is sized `id + 1`. Callers in `core_pipeline/src/v4l2_capture.rs` pass a monotonically increasing frame counter as `id`, so every frame allocates a Vec of size frame_count+1 (~216k entries/hour at 60 fps) — unbounded memory churn until OOM.

**Approach:** Make the pool optional (`pool: Option<Arc<Mutex<PoolInner>>>`, `None` for standalone). Standalone buffers allocate no per-id Vec and `Drop` skips write-back when `None`. Replace the `buffer: Option<FrameHandle>` + `.unwrap()` design with a plain `FrameHandle` field so `as_mut_video`/`as_video`/`into_video` cannot panic. Public API (`from_video`, `id`, `as_mut_video`, `as_video`, `into_video`) stays source-compatible; the pooled acquire/release path is unchanged.
</frozen-after-approval>

## Implementation Notes

<!-- Agent-owned. Append-only during implementation. -->

Oneshot route: intent is a single contained bugfix in one file with explicit scope and test requirements; no gaps to question.

- `project-x-types/src/frame.rs` — `PoolBuffer.pool` is now `Option<Arc<Mutex<PoolInner>>>` (`None` = standalone from `from_video`); `buffer` field changed from `Option<FrameHandle>` to plain `FrameHandle`, removing all three `.unwrap()`s in `as_mut_video`/`as_video`/`into_video`.
- `from_video` no longer allocates a `vec![None; id + 1]` throwaway pool; `id` is metadata only.
- `Drop` skips write-back when `pool` is `None`; pooled path (acquire/release) semantics unchanged, including `into_video` not returning the slot (verified by new test).
- `into_video`/`Drop` use `mem::replace` with an empty `FrameHandle` placeholder because `PoolBuffer` implements `Drop` (fields can't be moved out of `&mut self`); `Video::empty()` allocates no pixel memory.
- Added 5 tests: huge-id standalone (no alloc/panic, clean drop), standalone `into_video` round-trip, standalone mutators, pooled write-back slot check, pooled `into_video` no-write-back.
- Verification: `make native-check` SUCCESS; `make native-test` SUCCESS — project-x-types 12/12, workspace-wide 0 failures (core_pipeline 148 passed/3 ignored, windowing 32, input_forwarder 82, project-x-config 24).
- Not committed, per task instruction (working tree intentionally dirty with other agents' work).

## Verification

**Commands:**
- `make native-check` -- expected: SUCCESS (workspace compiles; if input_forwarder/ errors from another agent's mid-edit, retry after a minute)
- `make native-test` -- expected: SUCCESS (all tests pass single-threaded; project-x-types frame tests included)