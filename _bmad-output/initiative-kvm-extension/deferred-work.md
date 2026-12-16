# Deferred Work

- source_plan: `_bmad-output/initiative-kvm-extension/plan-overlay-osd-timing-alpha.md`
  summary: `Overlay::record_telemetry` (windowing/src/overlay.rs) changes what is drawn (telemetry strip) without bumping `state_generation`, so a telemetry-only change never schedules a redraw on its own.
  evidence: Verified real but pre-existing — `record_telemetry` never bumped the counter before this change either, and the frozen intent for the overlay fix enumerated exactly five bump sites (flash_feed_id, show_pulse, show_toggle_indicator, show_osd, update_osd_info) which exclude it. Telemetry is recorded from the frame pipeline, so video frames normally drive the redraw; the gap only matters if frames stop while telemetry keeps being recorded. Not caused by the overlay fix; left for a follow-up that can also revisit the redraw-throttle contract.

- source_plan: `_bmad-output/initiative-kvm-extension/plan-overlay-osd-timing-alpha.md`
  summary: `window.rs` still documents `state_generation`/`overlay_redraw_due` with the old contract (persistent-state-only bumps, enumerated triggers) — stale after the overlay fix added timed-trigger bumps.
  evidence: The overlay.rs side of the docs was fixed in commit 146187e, but the task scope forbade touching window.rs. window.rs:1639-1642 and window.rs:3013-3014 describe the generation counter and the redraw decision with the pre-fix wording; a future change that edits window.rs should refresh them.