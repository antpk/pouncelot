---
title: Fix device_manager by-id symlink resolution, discovery naming, and monitor deadlocks
type: bugfix
ticket: null
created: 2026-12-16
status: built
baseline_revision: 7573070f8ba4454ca63d1c95b81639ad3ea115b8
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
---

# Intent

Four bugs around `/dev/v4l/by-id/` handling in `device_manager` and `cli_interface`:

1. **`device_manager/src/device.rs` ~:32-42** — `state()` resolves a by-id symlink with `fs::read_link(by_id)` and then checks `p.exists()`. udev symlink targets are RELATIVE (`../../video0`), so `exists()` is evaluated against the process CWD and devices configured only by `by_id` always report `Disconnected`. Fix: resolve with `std::fs::canonicalize(by_id)`. Test with a temp dir containing `by-id/foo-video-index0 -> ../../video0` and a dummy `video0` file.
2. **`device_manager/src/discovery.rs` ~:43, ~:49-57** — filters for `-video-if` and rejects read_link targets not starting with `/dev/video`; real udev names end in `-video-index0` (index0 = capture node; index1 = usually metadata) and targets are relative. Accept `-video-index0` names (and keep legacy `-video-if`), resolve relative targets against the symlink's parent dir. Make enumeration testable via a directory parameter.
3. **`device_manager/src/monitor.rs` ~:335-367** — with `auto_rebind == true` and `video_node == None`, a Disconnected→Connected transition enters a branch that does nothing (no state update, no callback). Make it fall through to the normal transition path. Also ~:170-185 `start()`: holds the `state_map` mutex guard while calling `scan_and_notify`, which re-locks the same mutex → self-deadlock whenever `last_known_states` is non-empty at start. Drop the guard before the loop. Tests for both.
4. **`cli_interface/src/main.rs` ~:250** — `create_capture_for_feed` prefers `video_node` (`/dev/videoN`) over `by_id`. Per AGENTS.md, node numbers reorder between boots: prefer `by_id` when set, falling back to `video_node`.

## Resolution

1. `device_manager/src/device.rs` — `state()` now resolves the by-id symlink with `fs::canonicalize` (handles relative udev targets like `../../video0`; dangling links → `Disconnected`).
2. `device_manager/src/discovery.rs` — accepts `-video-index0` (plus legacy `-video-if`) entries; resolves relative read_link targets against the symlink's parent dir; requires the resolved name to start with `video`; `parse_by_id_name` splits on the last `-video-` occurrence. New `enumerate_devices_in(&Path)` for testability; `enumerate_devices()` delegates.
3. `device_manager/src/monitor.rs` — `start()` drops the `state_map` guard before the loop (fixes self-deadlock when `last_known_states` is non-empty); `scan_and_notify` uses a `handled_by_rebind` flag so by-id-only devices (`video_node == None`) fall through to the normal transition path (state update + callback + event).
4. `cli_interface/src/main.rs` — `create_capture_for_feed` prefers `by_id` when set, falling back to `video_node` (AGENTS.md: address devices by `/dev/v4l/by-id/` symlinks, never `/dev/videoN`).

Tests added (all green): `test_device_state_by_id_relative_symlink_connected`, `test_device_state_by_id_dangling_symlink_disconnected`, `test_enumerate_devices_in_accepts_index0_rejects_index1` (lib.rs); `test_scan_rebind_without_video_node_still_notifies`, `test_start_with_prepopulated_states_does_not_deadlock` (monitor.rs).

## Verification

- `make native-check` — pass
- `make native-test` — pass (all 5 new tests green; no regressions)