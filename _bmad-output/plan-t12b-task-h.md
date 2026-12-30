---
title: "T12b task H - the auto-control switch on the source page"
type: explanation
ticket: T12b
created: 2026-12-29
status: ready-for-dev
baseline_revision: 46b351419df72ae23501e22b7c36d99594b2e9e7
route: oneshot
route_source: auto
risk: low
review: none
review_source: none
lenses_ran: null
review_loop_iteration: 0
followup_review_recommended: false
context:
  files:
    - crates/windowing/src/settings/source_editor.rs
    - crates/windowing/src/settings/settings_panel.rs
    - crates/windowing/src/window/window_tests.rs
    - crates/windowing/src/settings/settings_snapshot_tests.rs
  patterns:
    - "render_kvm_block (source_editor.rs:1138) draws the KVM checkbox for every source kind; the settings panel calls it after the per-kind editor"
    - "gating on ConfigDevice::can_take_control() (pouncelot-config source_caps.rs:44) for anything control-related"
    - "snapshot tests in settings_snapshot_tests.rs with draw_support::snapshot, written only when OVERLAY_SNAPSHOT_DIR is set"
  gotchas:
    - "the panel early-returns from render_kvm_block when KVM is off; the switch must sit after that gate or be re-ordered around it"
    - "hiding the switch must never write auto_control = false; the stored value survives while the source is watch-only"
    - "the list toggle (window/auto_control.rs toggle_auto_control) updates full_config in memory and writes the file in place; the settings panel opens from full_config, so a save must not restore an old copy"
---

## Intent

**Intent:** A source's settings page gets one switch under "Keyboard and mouse control": "Take control when I pick this source", bound to `ConfigDevice.auto_control`. It shows only while the source as edited can take control (`can_take_control()`); watch-only sources never see it, and hiding it must not change the stored value. Saving the settings keeps the value, a toggle made in the sources list shows up when the settings open afterwards, and a save must not put an old value back. **Traces:** ticket T12b case table and Design Notes in `_bmad-output/plan-t12b-auto-control.md` (read-only for this task). **Problem:** the auto-control flag (tasks A-G) is only settable from the sources list; the settings page must expose it without a restart prompt (`merge_live_with` already covers it). **Approach:** draw the checkbox in `render_kvm_block` right below the KVM checkbox, gated on `dev.can_take_control()`; tests first, then the switch; snapshot pictures of off/on/narrow.

## Implementation Notes

The switch is a plain `ui.checkbox(&mut dev.auto_control, ...)` at 20 points times the scale, like the KVM checkbox, inside `render_kvm_block`. The KVM checkbox handler early-returns when KVM is off; `can_take_control()` is false then anyway, so the switch can sit after the early return and still be "right below" the checkbox when it shows. For capture cards it additionally needs a serial port, which the same rule already requires. No other code changes: the field already round-trips, defaults to false, and `merge_live_with` treats it as live.

Tests: (1) window test - toggle feed B in the list, open the settings, the working copy shows the flip, a settings save writes it to the file; (2) panel test - the switch text is painted for a controllable source and not for a watch-only one, and the stored value survives the hidden page; (3) the small-text test gains a capture-card case with KVM and a serial port, so the switch's size is measured there too; (4) snapshot test draws off/on/narrow.

## Verification

Commands (all inside the build container, `--test-threads=1`):

- `cargo test -p windowing --lib auto_control -- --test-threads=1` - the new list-toggle/settings test and the existing auto-control tests pass.
- `cargo test -p windowing --lib no_text_in_the_settings_is_too_small -- --test-threads=1` - passes with the new card case; switch text measured at 20 points (reported 40 with the 2x pixel factor, threshold 30).
- `cargo test -p windowing --lib the_auto_control_switch -- --test-threads=1` - visibility test passes.
- `OVERLAY_SNAPSHOT_DIR=/app/target/t12b-shots cargo test -p windowing --lib auto_control_switch -- --test-threads=1` - writes `settings-auto-control-off.png`, `settings-auto-control-on.png`, `settings-auto-control-narrow.png`; looked at and fixed.
- `cargo check --all --all-targets` - no new warnings.