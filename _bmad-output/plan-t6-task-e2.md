---
title: 'T6 task e2: say that CH9329 is alpha and Linux only; hide serial fields elsewhere'
type: feature
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: 'd5cad20'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - AGENTS.md
  - _bmad-output/plan-t6-tidy-repository.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** The settings page does not say that CH9329 keyboard/mouse support is alpha and Linux only, and off Linux it shows serial fields (port, baud, mouse mode) that cannot be used there.

**Approach:** Text and visibility only. `render_kvm_block` and `render_kvm_overview` in `crates/windowing/src/source_editor.rs` gain a `serial_supported: bool` parameter; the two callers in `crates/windowing/src/settings_panel.rs` pass `cfg!(target_os = "linux")`. No `#[cfg]` removal, so both paths compile and are testable on Linux. No value reading, storing or saving changes; no CH9329 config writing.

</intent-contract>

## Implementation Notes

Oneshot route: the brief is complete (exact texts, exact rows, exact tests), the change is
 confined to two functions and their two call sites, plus tests. Risk is low: display-only,
 the Linux path keeps every field it shows today, and stored values are untouched.

- `render_kvm_block` and `render_kvm_overview` gained `serial_supported: bool`; both callers
  in `settings_panel.rs` pass `cfg!(target_os = "linux")`. No `#[cfg]`, both paths compile.
- The press-window grid was extracted into `render_toggle_window_row` and is now shared by
  the network branch and the off-Linux capture branch (reuse, not a copy).
- Off Linux the block returns before the shared-port warning, so `warning` is not shown;
  the KvmConfig is only read, never written, on that path.
- New tests use a headless egui UI with `apply_form_style` (as the panel does) and check
  `painted_texts`, including the minimum text size.

## Verification

**Commands (the project image):**
- `cargo clippy --locked --all-targets --all-features` -- expected: no errors
- `xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked -p windowing -- --test-threads=1` -- expected: all pass, count reported

## Auto Run Result

Status: built

- Summary: the settings page says the CH9329 is alpha and Linux only; off Linux the serial
  fields, baud hint, serial warning and the overview's serial columns are hidden.
- Files changed:
  - `crates/windowing/src/source_editor.rs` -- `serial_supported` parameter, alpha notes,
    shared press-window row helper, three new tests.
  - `crates/windowing/src/settings_panel.rs` -- the two callers pass `cfg!(target_os = "linux")`.
- Review: none, no lenses launched.
- Verification: clippy `--locked --all-targets --all-features` in the project image passes
  (exit 0, only pre-existing warnings); windowing tests under Xvfb single-threaded: 920
  passed, 0 failed, 2 ignored, including the 3 new tests.
- Residual risks: none known. `make check-windows` / `make check-macos` were not run: the
  change adds no platform-gated code and the brief's check list does not include them.