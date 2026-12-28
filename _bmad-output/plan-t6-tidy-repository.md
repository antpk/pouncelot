---
title: 'T6: tidy the repository'
type: chore
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: 'c59cb9b'
route: full
route_source: auto
risk: medium
review: thorough
review_source: pinned
lenses_ran: [blind-hunter, edge-case-hunter, verification-gap, intent-alignment]
review_loop_iteration: 0
context:
  - AGENTS.md
  - _bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md
  - _bmad-output/initiative-tidy-sound-platforms/test-review.md
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** The repository root mixes the 14 crates with leftovers and two throwaway folders, some production code is only there for nobody, and the docs and settings page do not say that CH9329 is alpha and Linux only.

**Approach:** Row T6 of the Phase 5 plan (items 1.4 Incus row, 2.1 to 2.6, 2.8) in separate commits, in the order A to E below. Nothing changes for the user except the CH9329 and README wording and the hidden serial fields off Linux. Success: crates are in `crates/`, leftovers are gone, all three systems build.

## Boundaries & Constraints

**Always:**
- INV-1: no CH9329 configuration is sent, and that code path is not changed.
- INV-2: Linux behaves as before, apart from the added wording.
- INV-3: moves and behaviour changes never share a commit.
- The `test-support` feature of `core_pipeline` stays.
- The repository is public: no computer names, addresses, e-mail addresses or home folder paths in files or commit messages.

**Never:**
- Item 2.7 (folders inside `src`).
- Deleting anything else that looks like a leftover (list it for the owner). `spice_client/tests/guest/run.sh` stays.
- Editing `_bmad/scripts`.
- `cargo fmt` over whole files.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| R26-1 | Linux, capture card with control on | settings page | Serial port, baud, mouse mode and press window as before, plus "CH9329 support is alpha and Linux only." | No error expected |
| R26-2 | Not Linux, capture card with control on | settings page | No serial port, baud, mouse mode, baud hint or serial warning; the alpha note and the press window show; stored values are not changed | No error expected |
| R26-3 | Not Linux, network source | settings page | As before | No error expected |
| R26-4 | Not Linux, control overview | settings page | No "Serial port" and "Baud" columns, no shared-port warning | No error expected |

</frozen-after-approval>

## Code Map

A, dead code (2.8). No entry has a caller on any system or behind any feature, and no test is removed.
- `windowing/src/monitor.rs` with `pub mod monitor;` in `windowing/src/lib.rs` -- a stub; the app's `MonitorInfo` comes from `pouncelot_config`.
- `cli_interface/src/lib.rs` -- a library target nothing imports; the binary is `src/main.rs`. Its only test was deleted earlier (`f5b57fb`). Then `serde_json` (maybe `serde`) in `cli_interface/Cargo.toml` may be unused. The `telemetry` feature itself stays (main.rs, capture code, core_pipeline still use it).
- `core_pipeline`: `DeviceAudioConfig::is_enabled` (`audio.rs`), `discover_v4l2_device_paths` (`cli_discovery.rs`), `VideoCapture::from_config` (`lib.rs`), `LatencyReport::write_to_file` (`telemetry.rs`).
- `device_manager`: `generate_device_name` (`discovery.rs`, re-exported in `lib.rs`), `DeviceMonitor::registry` and `registry_mut` (`monitor.rs`), `DeviceRegistry::auto_register_all` (`registry.rs`).

B, leftovers (2.1 to 2.3).
- `run`, `run.sh`, `run_test.sh`; `.agent/` (862 files, every skill is also in `.agents/`); `spike-wgpu/`, `spike-spice/`.
- References to drop: `docs/architecture.md` (tree), `AGENTS.md` ("Where things are"), `.gitignore` (two `spike-spice/` lines), `scripts/test-macos.sh` (`spike-` in the copy filter).

C, crate move (2.4).
- Root `Cargo.toml` members; `.gitmodules` (name and path of `moonlight_sys/moonlight-common-c`).
- `path = "../<crate>"` dependencies and `#[path = "../../<crate>/..."]` mods stay: the crates remain siblings.
- Paths that leave the crate: `cli_interface/build.rs` (`assets/pouncelot.ico`), `windowing/src/welcome.rs` (`include_bytes!`), `device_manager/src/config.rs` (`include_str!` of the sample config).
- `scripts/check-source-kinds.sh` (anchored regexes and pathspecs; a wrong one passes silently, so test it).
- `scripts/build-macos-app.sh`, `scripts/build-windows-zip.sh`, `.github/workflows/build.yml` (version read from `cli_interface/Cargo.toml`); `scripts/build-appimage.sh` (only the error text).
- `scripts/run-tests-macos.sh` `run_one` (finds the package folder with `*/tests/...`, falls back to `cli_interface`).
- `docs/architecture.md` (tree, path mentions, crate count), `docs/building.md` (submodule path), `AGENTS.md`.
- No change: `Makefile`, `Dockerfile`, `.cargo/config.toml`, `licenses/`.

D, sample config (2.5).
- `sample_config.yaml` to `assets/`; `include_str!` in `device_manager/src/config.rs`; `docs/configuration.md`, `docs/architecture.md`.

E, wording (2.6, 1.4).
- `README.md`: support table row "SPICE and Incus virtual machines", the CH9329 sentence below the table.
- `docs/configuration.md`: the `serial_port` row.
- `windowing/src/source_editor.rs`: `render_kvm_block` (capture branch), `render_kvm_overview`; their two callers in `settings_panel.rs`. No `cfg(target_os)` gate exists today, so the fields are reachable on Windows and macOS.

## Tasks & Acceptance

**Execution:** each task is one Qwen run of `bmad-build-auto` with its own commit.
- [x] A1: remove the `windowing` monitor module and the `cli_interface` library target, with dependencies only it used.
- [x] A2: remove the four `core_pipeline` items.
- [x] A3: remove the three `device_manager` items.
- [x] B: delete the leftovers and their references.
- [x] C: `git mv` the 14 crates to `crates/` and fix the paths, one commit.
- [x] D: move the sample config to `assets/`.
- [x] E1: README and `docs/configuration.md` wording; split the README row into SPICE (not tested) and Incus (no) on Windows.
- [x] E2: settings page as in the matrix; `render_kvm_block` and `render_kvm_overview` take `serial_supported`, callers pass `cfg!(target_os = "linux")`; tests for R26-1, R26-2, R26-4.
- [x] F: (added by the planning thread, 2026-12-28) `scripts/run-tests-macos.sh` also prints the failed tests' panic message and captured output, length capped, and still fails; record in `deferred-work.md` that `vnc_input_a_b_a_keeps_each_source_clean` failed once on the Mac and passed on the second run. If it fails in this row's Mac build, read the text and tell the planning thread before running again.
- [x] Tick 1.4 (Incus row), 2.1 to 2.6 and 2.8 in the initiative plan.

**Acceptance Criteria:**
- `make ci-local` (in the image `pouncelot-build-public`), `make check-windows`, `make check-macos`, `scripts/check-source-kinds.sh` pass.
- AppImage and Windows zip build.
- Every test that ran before still runs, with the same result; the only new tests are those of E2.
- A fresh clone with submodules builds.

## Implementation Notes

- Planning: Qwen (medium) explored and drafted; the thread's agent checked the risky places and rewrote the plan. The planning thread's brief (owner asleep, "continue with the tasks") is taken as approval to build.
- Baseline at `c59cb9b`: 1843 passed, 0 failed, 57 ignored.
- Decided by the thread, easy to undo: split the README row; remove `registry_mut` with `registry`; `run-tests-macos.sh` belongs to the move.
- For the owner: the rest of the never-enabled `telemetry` feature (in `cli_interface` and `core_pipeline`, with tests that never run) is left, because 2.8 names only the library target.

- A1: `serde` dropped and `serde_json` moved to dev-dependencies of `cli_interface`. `core_pipeline::benchmark::run_benchmark` and `report_stats` now have no caller; left, for the owner.

- A to F built by Qwen (low thinking) with `bmad-build-auto`, one plan file each (`plan-t6-task-*.md`).
- C: the move left `scripts/run-tests-macos.sh` stripping `crates/` from the folder it found; fixed by the thread, with comments that named old crate paths.
- F: the thread added the fall-back to the end of the log when no failure text is found.
- Checks on the built tree: `ci-local` 1846 passed, 0 failed, 57 ignored (1843 before; the three new tests are those of E2; no test removed); `check-windows`, `check-macos`, `check-source-kinds.sh`, AppImage, Windows zip pass; a fresh clone with submodules builds. The AppImage script names the old image, so a temporary copy with the public image was run.

- After the review fixes, all checks again: `ci-local` 1847 passed, 0 failed, 57 ignored; `check-windows`, `check-macos`, source kinds, AppImage and Windows zip pass. The new tests are three of E2 and one panel test from the review.

- First Mac build: `settings_card_editor_reaches_pixels` failed, because the pixel count of the control overview started right of the two columns that are left off Linux. The test now counts from the left edge of the page; reproduced and checked on Linux with the panel passing `false` for a moment.

## Plan Change Log

## Review Triage Log

One pass, 2026-12-28, over the diff from `c59cb9b` (deleted files without their bodies, `.agent/` and this row's plan files left out). Gemini Helium: blind hunter (adversarial), edge-case hunter, intent alignment. Qwen (medium): verification gap. No high, no intent_gap, no bad_plan. 20 rows (findings with one root cause share a row): medium 2, low 12, false 6. Patches went back to the Qwen task that built the part (`f8f3d81`, `760f554`).

| # | Lens | Finding | Verdict | Route | Evidence |
|---|------|---------|---------|-------|----------|
| 1 | verification, blind, intent | No test sees what the panel passes as `serial_supported` | medium | patch | The new tests called the two render functions directly; added a panel test that follows `cfg!(target_os = "linux")`. |
| 2 | blind | A failed test with a one-line `... FAILED` swallows the next tests' output | medium | patch | The header line was taken with `next`, so it never ended its own part; a part now ends at the next test header. |
| 3 | edge | `- should panic` header never matched | low | patch | `$3` was `-`; matched by name and ` ... ` now. |
| 4 | edge | `FAILED` at the end of an output line does not end the part | low | patch | Same new end rule as row 2. |
| 5 | edge, blind | A `FAILED` line in a test's own output cuts the panic message off | low | patch | Same new end rule. |
| 6 | blind | No flush at the end of the log | low | patch | `END` flush added. |
| 7 | edge | The header is dropped from a part of more than 60 lines | low | patch | Header always kept, then the last 59 lines. |
| 8 | blind | The control overview does not say alpha and Linux only | low | patch | Row 2.6 asks for it on the settings page; one dim line added. |
| 9 | edge | Shared-port warning off Linux with control off | false | reject | `shared_port_warnings` skips disabled sources and is recomputed after each change. |
| 10 | blind, intent | Two different alpha sentences; the press-window row is inline on Linux and a function elsewhere | false | reject | The off-Linux sentence says why the fields are missing; on Linux the row is part of the grid of serial fields, and a second grid would break the column alignment. |
| 11 | intent | Network sources off Linux have no new test | low | reject | Their branch returns before the new flag is read; only the grid moved into a function. |
| 12 | blind, intent | The failure report is outside the initiative plan and has no automated test | false | reject | The planning thread added it during the row (task F); it was tried with fake test programs, and a fault shows only as missing text in a failed run. |
| 13 | blind | Diagram and its script still say 13 crates and leave out `rdp_client` | low | defer | Already wrong before the move; recorded. |
| 14 | blind, intent | `run_benchmark`, `report_stats` and the `telemetry` feature stay | low | defer | 2.8 names only the library target; recorded for the owner. |
| 15 | blind | `README.md` troubleshooting line leaves `incus` out of the source kinds | low | defer | Untouched by this row; recorded. |
| 16 | verification | `check-source-kinds.sh` would pass silently if its paths broke again | low | defer | Already so before; the new paths were shown to reject a planted line. Recorded. |
| 17 | blind | Two integration tests named `qemu.rs`: the Mac script takes the first folder | low | defer | Already so before the move; those tests are ignored there. Recorded. |
| 18 | blind | Test panic messages and a comment name `sample_config.yaml` without `assets/` | false | reject | They give the file's name, which is unchanged, not a path. |
| 19 | blind | `build-appimage.sh` error text names a `Cargo.toml` it does not parse | false | reject | `cargo metadata` reads the version from that file. |
| 20 | blind | `serde_json` stays a dev-dependency only for an included test file | false | reject | The `#[path]` include needs it; nothing goes wrong. |

## Verification

**Commands:**
- `make ci-local` -- expected: exit 0, in `pouncelot-build-public`
- `make check-windows`, `make check-macos` -- expected: both link
- `scripts/check-source-kinds.sh` -- expected: exit 0, and it still finds a planted wrong line
- `make appimage`, `make windows-zip` -- expected: both files written
