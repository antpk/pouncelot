---
title: 'Remove the windowing telemetry recorder and the telemetry log path'
type: chore
ticket: 'T8b'
created: '2026-12-28'
status: built
baseline_revision: '4824009'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/plan-t8b-remove-unused-code.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** Commit 4824009 (task A1 of `_bmad-output/plan-t8b-remove-unused-code.md`) removed the `telemetry` cargo feature and everything only it used in `core_pipeline` and `cli_interface`. What remains is the windowing telemetry recorder (`Stage`, `TelemetryRecorder`, `telemetry_recorder` field, `set_telemetry_recorder`, the PipelineEnd record block) whose only setter caller was the now-deleted `telemetry_start.rs`, the `device_manager` telemetry log path helper, and stale docs. All of it is dead in a normal build.

**Approach:** Pure deletion, one commit, no behaviour change for a normal build. Delete:
1. `crates/windowing/src/window/telemetry.rs` (whole file), its `#[path]` + `pub mod telemetry` declaration in `crates/windowing/src/lib.rs` (lines 101-102), and in `crates/windowing/src/window/window.rs`: the import at line 35, the `telemetry_recorder` field + doc comment (lines 186-188), its `telemetry_recorder: None` initialiser (line 426), `set_telemetry_recorder` (lines 2601-2609), and the "Record PipelineEnd telemetry" block in `render` (lines 3449-3457). KEEP the `FRAME_COUNTER` statics (lines 2981-2982, 3431): the "every 30 frames" debug log still uses one. KEEP the overlay telemetry strip (`crates/windowing/src/menus/overlay.rs`) untouched — it shows the frame rate.
2. `crates/device_manager/src/app_paths.rs`: delete `TELEMETRY_FILE` (line 46) and `telemetry_path()` (lines 146-152); reword the doc comments at line 13 ("GameStream identity and the telemetry log follow `$XDG_CONFIG_HOME`") and line 163 ("Where screenshots and telemetry go when no folder is set") to drop the telemetry wording. Do NOT change `src/carry_over.rs` (old-file handling stays, with its tests).
3. Docs: `docs/building.md` line 77 — delete the `telemetry` feature table row; `docs/architecture.md` lines 41 and 70 — drop "and telemetry" / "telemetry"; `docs/configuration.md` line 27 — remove `telemetry.jsonl` from that table row only. KEEP line 35 (carry-over does not copy the file).

</intent-contract>

## Implementation Notes

Oneshot route: the orchestrator's brief pins the exact items and limits, and the main plan `_bmad-output/plan-t8b-remove-unused-code.md` carries the caller-check evidence (verified 2026-12-28 on dd6922d, re-verified against 4824009 during planning: no remaining callers of `set_telemetry_recorder`, `telemetry_path`, `TELEMETRY_FILE`, `Stage`/`TelemetryRecorder` outside the deleted module itself). This plan file exists so the run is recorded beside the main plan; the main plan's Part A boxes get ticked here.

Limits from the brief: nothing else changes; no `cargo fmt`; no `git stash`; the untracked `moonlight_sys/` folder at the repo root is a leftover — never add, change or delete it, never `git add -A`. Commit message: `chore: remove the telemetry recorder and log path that only the removed feature used`.

Done: deleted `crates/windowing/src/window/telemetry.rs`; removed the `pub mod telemetry` declaration from `crates/windowing/src/lib.rs`; removed the import, field, initialiser, `set_telemetry_recorder` and the PipelineEnd record block from `crates/windowing/src/window/window.rs` (FRAME_COUNTER statics kept — the every-30-frames debug log at window.rs:3431 still uses one); removed `TELEMETRY_FILE` and `telemetry_path()` from `crates/device_manager/src/app_paths.rs` and reworded the two doc comments (module header line 13, `fallback_dir` doc); `carry_over.rs` untouched. Docs: feature row gone from `docs/building.md`, "telemetry" dropped from the two `docs/architecture.md` mentions, `telemetry.jsonl` removed from the `docs/configuration.md` table row (the carry-over "not copied" bullet kept). No surprises; the code matched the main plan's code map exactly.

## Auto Run Result

Status: built

**Summary:** Deleted the windowing telemetry recorder (`Stage`, `TelemetryRecorder`, the `telemetry_recorder` field/init/setter and the PipelineEnd record block in `render`) and the `device_manager` telemetry log path (`TELEMETRY_FILE`, `telemetry_path()`), plus stale doc mentions. Pure deletion; normal-build behaviour unchanged. `FRAME_COUNTER` and the overlay telemetry strip kept.

**Files changed:**
- `crates/windowing/src/window/telemetry.rs` -- deleted (25 lines)
- `crates/windowing/src/lib.rs` -- removed the `#[path]` + `pub mod telemetry` declaration
- `crates/windowing/src/window/window.rs` -- removed the import, field + doc, initialiser, `set_telemetry_recorder`, and the PipelineEnd record block
- `crates/device_manager/src/app_paths.rs` -- removed `TELEMETRY_FILE`, `telemetry_path()`; reworded two doc comments; `carry_over.rs` untouched
- `docs/building.md` -- removed the `telemetry` feature table row
- `docs/architecture.md` -- dropped "telemetry" from the two `core_pipeline` mentions
- `docs/configuration.md` -- removed `telemetry.jsonl` from the config-files table row; kept the carry-over "not copied" bullet
- `_bmad-output/plan-t8b-remove-unused-code.md` -- ticked the three Part A boxes (task A2)

**Review:** none, no lenses launched (pinned by the dispatch brief).

**Verification (in the build image):**
- `cargo check --all --all-targets` -- SUCCESS; no new warnings from `windowing` or `device_manager` (remaining warnings are pre-existing backlog in `rdp_client`, `pouncelot-config`, `gamestream_client`, `core_pipeline`, `cli_interface`).
- `xvfb-run -a -s "-screen 0 1024x768x24" cargo test -p windowing -p device_manager -- --test-threads=1` -- SUCCESS; every test binary `ok`, 0 failed (138 + 888 + 7 + 4 + 7 + 22 + 3 + 1 passed, 3 ignored).
- Commit `aa427bf`; `git status --short` afterwards shows only the untracked `moonlight_sys/` leftover, as expected.

**Residual risks:** none known. The deleted setter had no remaining callers (verified by grep before deletion); the overlay strip and its tests are untouched and pass.

## Plan Change Log

(empty)

## Review Triage Log

(empty)

## Verification

Build and test commands run in the build image via the in-image wrapper script (path given in the dispatch brief; never written into files or the commit).

**Commands:**
- `cargo check --all --all-targets` -- expected: SUCCESS, no new unused warnings.
- `xvfb-run -a -s "-screen 0 1024x768x24" cargo test -p windowing -p device_manager -- --test-threads=1` -- expected: SUCCESS, single-threaded per AGENTS.md.
- `git status --short` after commit -- expected: only the untracked `moonlight_sys/` entry.
