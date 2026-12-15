# Epic 12, Group A Stories — Delivery Status Review

**Review Date:** 2026-07-04
**Stories Reviewed:** 12.0, 12.3 (Sprint 1: Correctness Fixes)
**Source Epic:** `epic-12-correctness-performance-and-maintainability-hardening.md`

---

## Story 12.0 — Eliminate Double-Locking in BufferPool

| Field | Detail |
|-------|--------|
| **Priority** | P1 — Threatens the sub-15ms latency claim |
| **Effort** | Low (2–4h) |
| **Dependencies** | 11.6 (Benchmark infrastructure) |
| **Delivery Status** | **Delivered** |
| **Git Commit** | `7938b2a` — chore(12-0): eliminate double-locking in BufferPool + code review fixes |

### What Was Done

Combined double/triple lock acquisitions into single lock scopes in `project-x-types/src/frame.rs`:

- **`try_acquire()`** — Combined two separate `self.inner.lock()` calls into a single lock scope using early return with `?`
- **`acquire()`** — Same pattern: combined two lock calls into one locked scope
- **`release_inner()`** — Combined 3 sequential lock acquisitions (debug_assert + buffer set + available.push) into a single lock scope
- **`PoolBuffer::drop()`** — Bonus fix: combined two sequential pool lock calls into one scope

### Review Findings
- 1 patch applied during review (restore Arc lifetime invariant comment in Drop impl)
- 2 deferred pre-existing bugs were fixed by this change (try_acquire race condition, release_inner interleaving window)

### Tests
- All 146 tests pass (7 project-x-types + 139 core_pipeline) — no regressions
- **Remaining AC:** Measuring <2 µs BufferPool acquisition overhead under 60fps load via benchmark infrastructure (deferred to future validation)

### Verdict
**Delivered.** The double-lock pattern is eliminated. Lock scope consolidation reduces contention window and eliminates a theoretical race condition. Only the quantitative performance benchmark (<2 µs) remains unvalidated.

---

## Story 12.3 — Fix FrameConverter Panic Leak

| Field | Detail |
|-------|--------|
| **Priority** | P1 — Frames unrecoverably lost on panic between `.take()` and `.replace()` |
| **Effort** | Low (1–2h) |
| **Dependencies** | None (follow-up to Story 11.8) |
| **Delivery Status** | **Delivered** |
| **Git Commit** | `4e0fe9d` — feat(core_pipeline): Story 12.3 - FrameConverter panic leak tests + code review fixes |

### What Was Done

This story is a verification/follow-up to Story 11.8 (which implemented the `FrameGuard` RAII pattern). Story 12.3 added comprehensive test coverage:

- Verified all 3 convert functions (`convert_yuv420_to_rgb24`, `convert_yuv420_to_rgba8`, `convert_yuyv_to_yuv420p`) use identical `FrameGuard::take(self)` / `_guard.restore(self)` pattern
- Added 12 unit tests covering: take/restore flow, self-heal on None frames via `ensure_frames()`, input validation without panic, consecutive error handling, Drop behavior, output content validation, and frame reuse after dimension changes
- 5 review patches applied during adversarial code review

### Tests
- 148 core_pipeline tests pass (up from 145) — 3 ignored (swscale-dependent benchmarks)
- FrameGuard-specific test coverage: take/restore, panic simulation, error recovery, Drop behavior

### Verdict
**Delivered.** The FrameGuard implementation from Story 11.8 covers all code paths. Story 12.3's contribution was comprehensive test verification — confirming the RAII guard returns frames to the converter on normal paths and frees them via Drop on panic/error paths. Converter self-heals on next successful call.

---

## Group A Summary

| Story | Title | Status | Commit | Key Deliverables |
|-------|-------|--------|--------|-----------------|
| **12.0** | Eliminate double-locking in BufferPool | ✅ Delivered | `7938b2a` | Single-lock scopes in 4 methods, +1 review patch |
| **12.3** | Fix FrameConverter panic leak (verification) | ✅ Delivered | `4e0fe9d` | 12 FrameGuard unit tests, code review patches |

### Overall: Sprint 1 Gate Status: **Both Stories Delivered**

- Story 12.0: Double-locking eliminated in BufferPool hot paths. All 146 tests pass.
- Story 12.3: FrameGuard panic-safety verified with 12 unit tests. All 148 core_pipeline tests pass.

### Remaining Items
- **12.0 quantitative benchmark:** <2 µs acquisition overhead under load not yet measured — requires running Story 11.6's benchmark infrastructure
- The underlying `FrameGuard` code was implemented by Story 11.8; Story 12.3's role was test-only verification
