# Deferred Work

- source_plan: `_bmad-output/initiative-kvm-extension/plan-overlay-osd-timing-alpha.md`
  summary: `Overlay::record_telemetry` (windowing/src/overlay.rs) changes what is drawn (telemetry strip) without bumping `state_generation`, so a telemetry-only change never schedules a redraw on its own.
  evidence: Verified real but pre-existing — `record_telemetry` never bumped the counter before this change either, and the frozen intent for the overlay fix enumerated exactly five bump sites (flash_feed_id, show_pulse, show_toggle_indicator, show_osd, update_osd_info) which exclude it. Telemetry is recorded from the frame pipeline, so video frames normally drive the redraw; the gap only matters if frames stop while telemetry keeps being recorded. Not caused by the overlay fix; left for a follow-up that can also revisit the redraw-throttle contract. Note (2026-12-16): `record_telemetry` currently has no production callers, so the strip never shows; stale entries are now hidden after 1 s and `needs_repaint` includes fresh telemetry so the clear frame happens.

- source_plan: `_bmad-output/initiative-kvm-extension/tickets/epic-spice-sources/tickets/story-spice-driver-view-only-plan.md`
  summary: A malicious SPICE server can crash Pouncelot, and in two cases corrupt its memory, through faults inside spice-gtk that act before our own checks. Put on the backlog by the owner on 2026-12-23; until then connect only to trusted servers.
  evidence: Found by reading the C source, not reproduced. The details are kept private until the spice-gtk developers know about them.
