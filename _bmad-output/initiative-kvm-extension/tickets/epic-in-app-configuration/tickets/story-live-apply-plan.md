---
title: "Live apply without restart"
type: feature
ticket: "8"
created: "2026-12-18"
status: in-progress
stages_done: "A, B1, B2, C (active-source reopen)"
hitl_pending: "live add/remove/edit of sources on my-desktop with real cards; B3 (serial-KVM sources) on CH9329 hardware"
---

# Plan — Live apply without restart (ticket 8)

Research only; nothing implemented. Line numbers are against branch
`feat/config-ui-sources` @ 8e741b7 (`main.rs` = `cli_interface/src/main.rs`,
`window.rs` = `windowing/src/window.rs`).

## Progress

- **Stage A — done** (branch `feat/live-apply-a`): `windowing/src/live_apply.rs` classifier
  (`plan`, `merge_live`, `ApplyReport`), `WindowManager::{apply_saved_config, apply_input_config,
  apply_color_settings}` + `running_config`, `InputManager::set_config`, panel footer
  ("Applied" / "Saved · Restart needed for: …"). Source list changes stay restart-only with
  the reason `sources changed`.
- **Stage B1 — done, unwired**: `live_apply::{diff_sources, same_pipeline_config, runtime_devices,
  feed_info, feed_color_override}`, name-keyed `FeedStatusEvent::Reachability` +
  `FeedTable::reconfigure`, `KvmManager::{build_target, reconcile}` + `RemovedTarget`.
- **Stage B2 — done, on by default** (`PROJECT_X_LIVE_SOURCES=0` turns it off): one ordered
  `CaptureCommand` channel (`Switch` / `ApplySources`), `plan_capture_apply` + `latest_apply`;
  capture thread has an outer `'run` loop with an idle state (empty list, failed open) and
  applies `Retarget` (index only) / `Recreate` (drop then reopen via the startup path, so the
  same V4L2 device is never opened twice) / `Idle` (session dropped, audio silenced, app menu
  cleared). Window `apply_sources` follows the active source by name (renames included),
  flushes KVM releases, `KvmManager::reconcile`, rebuilds names/colours/feed table/by-ids,
  disarms `panel_resume_kvm` when the target changes, sends `ApplySources` with a retry that a
  later `Switch` cannot overtake. `live_apply::plan_with` decides: live unless a serial-KVM
  source is added/removed or a kept source's `kvm` changed.
- **Decision (made while the user was away, default chosen):** editing the active source's
  capture settings reopens it live (brief blip) instead of asking for a restart.
- **Audio shim:** a card added/enabled live plays silence and keeps the restart reason
  `audio for new source "X"` until restart (no live `add_capture` yet).
- **Not done:** B3 serial-worker add/remove live (needs CH9329 hardware with the user),
  device-monitor presence for a card added live (its dot updates after restart), live audio
  capture add/remove, pipeline fps / window changes (still restart).
- Reviews: Neon round 1 (8 findings, all fixed: 6eebc40, 1b65697).

## 0. Findings that reshape the ticket

1. **The capture thread runs exactly one pipeline.** `create_capture_for_feed`
   (main.rs:269) builds one `VideoCapture` for the active feed; a switch drops it
   and builds another (main.rs:823-870). So "start or stop pipelines" really
   means "give the thread a new device list and remap its index". Adding,
   removing, reordering or disabling a *non-active* source never touches the
   running capture, so zero dropped frames is true by construction.
2. **`wm.run()` blocks the main thread** (main.rs:2082). `main()` cannot touch
   the monitor, audio, or KVM manager once running. Everything live must go
   through `WindowManager` (winit thread) or a channel to a worker.
3. **`DeviceMonitor::start()` clones the registry into its thread**
   (device_manager/src/monitor.rs:176), so a live add never reaches it today.
4. **Index-keyed state is the main hazard.** `FeedTable` probe workers capture
   their feed *index* (feed_menu.rs:181, `Reachability { feed }`), `KvmManager`
   is a `Vec` by index (kvm_manager.rs:306), `feed_switch_tx` carries bare
   indexes (window.rs:2184). A reorder with an index in flight silently
   targets the wrong source.
5. **`pulse_confirmation`, `edge_detection.edges/trigger_action`,
   `kvm.default_mode`, `keyboard_release_delay_ms` are read by nothing at
   runtime.** They need no apply step (classify as live/no-op).
6. **Brightness/contrast use only the first source** (main.rs:1698-1707) and
   are baked into the renderer at init (window.rs:2511) → restart-only.
   Per-source matrix/range *are* read per frame (window.rs:2270-2275) → live.
7. **Existing tests assert the old behavior:** `save_runs_on_worker_writes_file_and_reports_saved`
   (window.rs:6514, `restart_needed()`), settings_panel.rs:1779. Both change in A.

## 1. Inventory: startup state and what runtime reconfiguration needs

| State | Where set (startup) | Consumed at | To reconfigure live |
|---|---|---|---|
| Runtime source list (`enabled` only) | main.rs:1513-1523 (`retain`), `full_config` kept 1513 | everything below | extract `runtime_devices(&AppConfig)`; WM recomputes on apply |
| `feed_menu_key`, `app_menu_key` | `MenuKeys::from_names` window.rs:286; hints 291-293 | window.rs:3186 (`menu_keys`), `sync_top_bar` 921 | `wm.menu_keys = MenuKeys::from_names(..)`; update 2 hint strings; `list_sections_dirty = true` |
| `settings_key` | parsed window.rs:287-290, field 272, hint 291 | window.rs:3156, `sync_top_bar` 922 | re-`parse_key_name`, update hint (warn on `None` like 289) |
| numeric_keys, cycling next/prev, edge sensitivity | `InputConfig::from_app` input.rs:121 into private `InputManager.config` (input.rs:170) | `process_key` input.rs:196 (cycling keys re-parsed per press), `process_mouse_motion` 236 | **add `InputManager::set_config(InputConfig)`** keeping modifiers/debouncer/active_edges; call with `InputConfig::from_app(new.input.clone())` |
| `cursor_dot`, `cursor_dot_in_kvm` | `CursorDot::new` window.rs:295,323 | pub fields `enabled`, `enabled_in_kvm` (cursor_dot.rs:70-78) read at window.rs:2553, 3093, 3609 | assign the two pub fields; `frame_dirty`/redraw so a hidden dot clears |
| Triple-Ctrl `toggle_window` | main.rs:1745-1751 (first enabled source's `kvm.toggle_window`) | `gesture_detector` window.rs:347 | `wm.set_toggle_window(..)` already exists (window.rs:1952); recompute from new first enabled source |
| `screenshot_directory` | `wm.config` (WindowConfig) | read at Ctrl+S, window.rs:3305 | assign `wm.config.screenshot_directory`; the rest of `WindowConfig` stays restart-only |
| `device_names` / `device_name` | main.rs:1754,1761 → window.rs:1962 | OSD, `SaveJob.old_enabled` window.rs:592 | rebuild; `set_device_name` for OSD |
| `device_matrices` / `device_ranges` | main.rs:1692-1696,1769-1774 (`feed_color_override`, network_feed.rs:266) | per frame window.rs:2270-2275; `switch_feed` 2165 | rebuild both Vecs (move `feed_color_override` into windowing; it is 6 lines) |
| `device_count` | `new_with_toggle_window` arg, window.rs:318 | `switch_feed` 2050, cycling 3339/3346, `set_no_sources` 923, `set_initial_feed` 2036 | `= runtime.len()` |
| `active_feed`, `state_saver` | `set_initial_feed` 2035, `set_state_saver` 2044 | 2150-2153 (`request_save`) | remap by **name** (§4.2); `request_save(new_idx)` when the index moved |
| `FeedTable` (feeds, status, probe workers) | `set_feeds` window.rs:765 / feed_menu.rs:96; main.rs:1792-1797 | `list_sections` 781, `apply_feed_status_updates` 807, panel presence 548 | **add `FeedTable::reconfigure`**: keep `status_tx` clone in the table, respawn probes for network feeds (old ones end when their `Sender<()>` drops), carry `Availability` over by `(name, kind)`; change `Reachability { feed: usize }` to carry `name` so late results from old workers cannot hit the wrong row |
| Capture thread device list | `spawn_capture_thread(app_config, initial_feed)` main.rs:698; `app_config.devices.get(..)` at 775, 828, 852, 882, 930, 957, 1102; zero-source early `return` 718-728 | switches, reconnect, app picks | make `app_config` `mut`; new ordered command (§4.1); idle state must be a loop state, not a `return` |
| `pipeline.fps` pacing | `frame_interval` main.rs:788 | pacing 1158-1181 | restart-only |
| KVM targets | `KvmManager::new(&config.devices)` main.rs:2037; `wm.set_kvm_manager` 2048 | window.rs:948-1000, `switch_feed` 2111 | `KvmManager::reconcile` (§4.4) |
| KVM releases | `switch_feed` 2055-2109; `pending_old_target_releases` window.rs:212, retried 1623 | every tick (`retry_pending_kvm_must_deliver` 1660) | reuse; extract 2055-2109 into `flush_release_before_target_change()` shared by `switch_feed` and apply |
| Audio per source | main.rs:1560-1681: `AudioPipeline::add_capture` (audio.rs:1219) per source, `start()` 1252 | `set_active_device` main.rs:857; audio.rs:1280 errors for unknown name | no `remove_capture`/live `add_capture+start` exists; B3 shim: unknown name → silence placeholder (`activate_network_audio_placeholder`, network_feed.rs:189). Real fix = C |
| Network (GameStream) feeds | session in capture thread `network_feed` main.rs:736, `app_overrides` 740 (keyed by name) | `try_start_gamestream` 441 | non-active: free (read from new list on next switch). Active & edited: restart reason. Active & removed: dropped by the forced switch (`stop_session_if_any`, 408) |
| Device monitor / registry | `DeviceRegistry::register` main.rs:1549-1558; `monitor.start()` 1812 | scan thread (monitor.rs:221) | B3: share the registry (`Arc<Mutex<DeviceRegistry>>` or command channel `MonitorControl::set_devices`), emit an initial presence for new names; poll interval stays restart-only |
| Panel baseline | `full_config` window.rs:258, set 376, replaced in `poll_save_result` 617 | `open_settings_panel` 521 | add `running_config` (§2.3) |

## 2. Diff classifier

New file `windowing/src/live_apply.rs` (one file per module). Pure, no window:

```rust
pub fn plan(running: &AppConfig, new: &AppConfig) -> ApplyPlan;
pub struct ApplyPlan { pub live: Vec<LiveChange>, pub restart_reasons: Vec<String> }
pub enum LiveChange {
    Hotkeys,                // feed/app/settings key
    InputRouting,           // numeric_keys, cycling, edge sensitivity
    CursorDot,              // cursor_dot, cursor_dot_in_kvm
    ScreenshotDir,
    ToggleWindow(f64),
    ColorSettings,          // per-source yuv matrix/range
    Sources(SourceDiff),    // stage B
}
pub struct SourceDiff { pub old: Vec<String>, pub new: Vec<String>,
    pub added: Vec<String>, pub removed: Vec<String>, pub renamed: Vec<(String, String)>,
    pub reordered: bool, pub active_reconfigured: bool }
```

**Safe-by-default rule:** derive `PartialEq` on the config structs (additive,
project-x-config/src/lib.rs; `ConfigDevice` is at 223). For each section: if
`old == new` skip; else clone `new`'s section, overwrite the live fields with
`running`'s values, and if the remainder still differs push a restart reason.
A field added later with no classifier entry therefore lands in "restart".

### 2.1 Field table

| Field | Stage | Restart reason label |
|---|---|---|
| `input.feed_menu_key/app_menu_key/settings_key` | A | |
| `input.numeric_keys.*`, `cycling.*`, `edge_detection.sensitivity/enabled` | A | |
| `input.edge_detection.edges/trigger_action`, `pulse_confirmation.*` | A (no-op, unread) | |
| `input.cursor_dot`, `cursor_dot_in_kvm` | A | |
| `window.screenshot_directory` | A | |
| first enabled source's `kvm.toggle_window` | A | |
| per-source `yuv_color_range/matrix` | A | |
| `kvm.default_mode`, `keyboard_release_delay_ms` | A (no-op) | |
| source order, enable/disable, add, remove, rename | B | |
| edited fields of a **non-active** source (by_id, resolution, fps, format, controls, gamestream host/port/codec/fps/bitrate/apps) | B (free: the next switch reads the new list) | |
| edited capture/network fields of the **active** source | C | `capture settings of "X" (switch away and back, or restart)` |
| `kvm.enabled/serial_port/baud_rate` of an existing source | C | `KVM port of "X"` |
| add/remove a source with an enabled serial KVM | B3 (before B3: restart) | `KVM port of new source "X"` |
| `audio.*`, per-source `audio_enabled/audio_input_device` | C | `audio` |
| first enabled source's `brightness_offset/contrast` | restart | `brightness/contrast` |
| `window.*` except screenshot dir | restart | `window size/position/title` (one label per group) |
| `pipeline.*` | restart | `pipeline` |
| `monitor.poll_interval_ms` | restart | `device monitor interval` |
| `state.*` | restart (unread; confirm and downgrade to no-op) | |

Source matching is **by name**; an unmatched old/new pair with the same
non-empty `by_id` (or same gamestream host+port) is a **rename**, so renaming the
active source keeps its capture. Only enabled sources count (disabled ones are
absent from the runtime list; editing them is a pure config change).

### 2.3 Baseline: `running_config`

Add `WindowManager.running_config: AppConfig` (set with `set_app_config`).
`plan(&running_config, &saved)` decides everything. After applying the live
parts, `running_config` takes the new values for live fields only and keeps the
old values for restart-only ones. Restart reasons therefore stay accurate across
several saves ("Restart needed for: window size" persists after a later hotkey
save) and `old_enabled` (window.rs:592) stays the running order.

## 3. Stage A — window-thread only (low risk)

No channels, no capture thread, no KVM structure changes.

Setters to add:

- `InputManager::set_config(&mut self, InputConfig)` (input.rs, after `new` 178).
- `WindowManager::apply_input_config(&mut self, &project_x_config::InputConfig)` in window.rs: `MenuKeys::from_names`, `settings_key` re-parse, three hint strings, `input_manager.set_config(InputConfig::from_app(..))` (the windowing `AppConfig` alias is the same type, config.rs), `cursor_dot.enabled/enabled_in_kvm`, `list_sections_dirty = true`, `frame_dirty`-style redraw via `window.request_redraw()`.
- `WindowManager::apply_color_settings(&[ConfigDevice])` → `set_device_matrices/ranges` (1978/1983) from the runtime list.
- `WindowManager::apply_saved_config(&mut self, saved: &AppConfig) -> ApplyReport` calling `live_apply::plan`, applying A items, returning `ApplyReport { applied: Vec<String>, restart: Vec<String> }`. In A, any `Sources` change is reported as restart reason `sources (order, add/remove, enable)`.

Wiring after save, `poll_save_result` (window.rs:614-619):

```rust
SaveOutcome::Saved { fingerprint, config } => {
    self.config_snapshot = Some(fingerprint);
    let report = self.apply_saved_config(&config);   // before full_config moves
    self.full_config = *config;
    self.settings_panel.on_save_result(Ok(()), report)
}
```

Panel (settings_panel.rs): `on_save_result(Result<(),String>, ApplyReport)` stores
`report`; `restart_needed` becomes `!report.restart.is_empty()` (field 121,
set at 455). Footer (render_footer 634): line 693 `Saved ·` becomes
`Applied` (nothing pending) or `Saved · Restart needed for: a, b` (wrap/ellipsis
at ~2 lines); the **Restart now** button (704) shows only when `restart` is
non-empty. Tests at 1779 and window.rs:6514 update accordingly (assert the
reasons list instead of the bool).

KVM: nothing paused/resumed here — the panel is open, so KVM is already Passive
(window.rs:512-516). Stage A changes `toggle_window` only; it takes effect at the
next Ctrl gesture.

## 4. Stage B — sources live

Split in three, in this order. **B1 and B2 should land dark.**

### B1 — groundwork, no behavior change (pure + unit-tested)

- `live_apply::diff_sources(old: &[ConfigDevice], new: &[ConfigDevice]) -> SourceDiff` (name match, rename by `by_id`/host:port, `active_reconfigured` for the given active name).
- `FeedTable::reconfigure(feeds)` + name-keyed `Reachability` (feed_menu.rs:52-57,148-165,169-194).
- `KvmManager::reconcile(&mut self, old: &[ConfigDevice], new: &[ConfigDevice], active: Option<usize>, factory) -> Vec<RemovedTarget>` (kvm_manager.rs, next to `new_with_factory` 328; the loop body 331-388 becomes `build_target(device, idx, factory)`). Reuses a `TargetKvmState` by name (moved, **serial port untouched**, mouse state reset) or by `(serial_port, baud)` for a rename; builds new ones; returns removed ones as `{ name, sink: Box<dyn InputSink>, kvm_state }`. Never sends any command itself. No CH9329 config path involved.
- `runtime_devices()`, `feed_info()` (main.rs:235) and `feed_color_override` moved where windowing can call them.

### B2 — window + capture thread, KVM vector remap, no serial worker changes

**4.1 Protocol.** One ordered channel replaces `Sender<usize>` (window.rs:120,742; main.rs:1841,823):

```rust
pub enum CaptureCommand {
    Switch(usize),                                   // index into the CURRENT list
    ApplySources { epoch: u64, devices: Vec<ConfigDevice>, active: Option<usize> },
}
```

Keeping a separate channel would let a new-numbering `Switch` be read against
the old list. `ApplySources` carries the **full** enabled list plus the
window's chosen active index, so it is idempotent and latest-wins. It must not
be lost: `try_send` Full → keep `pending_sources_cmd: Option<..>` in the WM and
retry in `about_to_wait` next to `retry_pending_kvm_must_deliver` (window.rs:3806),
same pattern as `pending_toggle_forward`. `Switch` stays best-effort (2184).
Rapid saves send newer epochs; the thread applies only the newest it drains.

Capture thread on `ApplySources`:
1. Drain `Switch`es queued **before** it first (they target the old list), then replace `app_config.devices`.
2. `old_name = old[current_feed].name`. If the new `active` device has the same name (or is its rename) and `same_pipeline_config(old, new)` → only `current_feed = new_active`; **capture, `network_feed`, `app_overrides`, pacing and error budget untouched.**
3. Else (active removed/disabled/reconfigured): `create_capture_for_feed(new_active)` exactly as the switch path does (main.rs:834-863), including `reset reconnect_backoff`, `frame_accumulator`, `errors`, audio switch.
4. New list empty: drop capture + session, publish `SetNetworkStatus(None)`/`SetAppList{false}`, enter idle (replace the early `return` at 718-728 by an `if devices.is_empty()` branch in the main loop that only drains channels and sleeps 50 ms).
5. Idle → non-empty: create the capture for `active`.
6. `reconnect_network_feed` (main.rs:614,620) also aborts on a pending command (`!cmd_rx.is_empty()`), otherwise a 30 s backoff starves the update. Long blocking opens (`create_capture_for_feed`) delay apply by up to their duration; accepted, documented.

**4.2 Active feed preserved by name.** In the WM, `new_active = remap_active_feed(old_names, new_names, Some(active_feed))` (device_manager/src/config.rs:402; rename pairs from the diff count as the same name). If `None` (active removed/disabled): `0`, which is what the save worker already writes to state.yaml (config_save.rs:84 `unwrap_or(0)`), so live and restart agree. If the list is empty: `active_feed = 0`, `last_frame = None` (otherwise the removed source's last frame stays under the "No sources" text — verify with the `overlay_gpu_render` PNG), `device_name` cleared.

**4.3 Window-side apply** (`apply_sources`, one function, order matters):
1. `flush_release_before_target_change()` — the extracted switch_feed block (2055-2109): if KVM busy, `release_all()` to the current sink, on `Full` keep a `clone_sink()` in `pending_old_target_releases`; clear pending flags, mouse state, `pending_toggle_forward`.
2. If the active source changed or vanished: `panel_resume_kvm = false` (window.rs:275). Otherwise closing the panel would call `set_kvm_state(Active)` (apply_panel_action 538-541) and send the user's keystrokes to a **different** PC.
3. `kvm_manager.reconcile(..)` (B2: only sinks that are unchanged or see-only; see B3 for serial workers), then `switch_target(new_active)` and `reset_mouse_state`.
4. Rebuild `device_names`, matrices, ranges, `device_count`, `FeedTable::reconfigure`, `set_device_name`, `renderer.set_active_settings` for the active index (as switch_feed 2165).
5. `state_saver.request_save(new_active)` if the index moved; `list_sections_dirty = true`; `refresh_panel_presence()`; `overlay.show_osd()`.
6. Send `CaptureCommand::ApplySources { epoch += 1, .. }`.

F2 and the number keys need nothing else: rows come from `FeedTable` (`list_sections` 781), keys check `device_count` at use (2050, 3339). Number mapping `"1".."9"` stays as configured.

Order inside one apply: window state first (so no input can reach a stale index), channel send last; capture thread applies later. Between those two moments a frame from the old active source may still arrive; `handle_frame` uses `device_ranges.get(active)` so a one-frame colour mismatch is the worst case.

### B3 — KVM serial workers, monitor, audio shim

- **Removed source with a serial worker:** step 4.3.1 flushes first; `reconcile` hands back the removed `sink`; WM calls `release_all()`; on `Full` push `clone_sink()` into `pending_old_target_releases` (the clone keeps the worker's channel open until delivered, then it drops and the worker exits; crossbeam delivers queued messages before reporting disconnect, worker.rs:398). Only after that is the target dropped. Test: the RecordingSink saw `ReleaseAll` before the target left the manager.
- **Added source with a serial worker:** `default_worker_factory` (kvm_manager.rs:75) spawns it; `register_worker` already tracks it for `join_workers` (43). Same port as a just-removed worker: the old worker still holds it, the new open fails and retries in 5 s (worker.rs, `RECONNECT_INTERVAL_SECS`). Mitigation: reuse by `(serial_port, baud)`; otherwise accept the ≤5 s delay.
- **Never** send SetConfig/Reset/GetConfig; `input_forwarder` is untouched.
- **Monitor:** make the registry shareable (`Arc<Mutex<DeviceRegistry>>` inside `DeviceMonitor`, scan thread locks per pass) and add `MonitorControl::set_devices(Vec<(name, by_id, video_node)>)` (non-blocking, channel). New names emit an initial presence callback. `wm.set_monitor_control(..)` from main.rs before `run`.
- **Audio:** capture thread, on apply, activates the silence placeholder for a source with no registered stream (otherwise `set_active_device` fails and the previous feed's audio keeps playing under the new video). Add `reason: audio for new source "X"` to `restart_reasons` until C adds `AudioPipeline::{add,remove}_capture_live`.

### 4.5 Riskiest parts, ranked

1. **Capture thread restructure** (idle as a state, blocked loops, command ordering). Hot path; a bug freezes video.
2. **KVM ordering + `panel_resume_kvm`.** A wrong resume sends input to the wrong target; wrong drop order leaves a key held on a PC.
3. **Index-keyed leftovers:** probe workers, `list_menu` selection, `pending_*` flags, in-flight `Switch`. Mitigated by names + one ordered channel.
4. **Serial port reuse/reopen** on CH9329 — real hardware only.
5. Monitor registry sharing (device_manager API change) and audio.
6. Zero-source transitions and first-run welcome (keep welcome = restart; it saves then execs, window.rs:426-500).

Recommendation: ship A; build B1 (dark); B2 behind `PROJECT_X_LIVE_SOURCES=1` until a human has watched it; B3 needs the user on real hardware.

## 5. Test plan (existing style)

**Stage A** (`windowing/src/live_apply.rs` unit tests + `window.rs` tests, Xvfb not needed):
- `plan()`: each field-table row → expected `LiveChange`/reason; unknown-field default → restart; disabled-source edit → no change; rename detection; multi-save accumulation with `running_config`.
- `wm_with_devices(n)` (window.rs:4309): `apply_saved_config` with a new `feed_menu_key: "F4"` → `menu_keys` matches F4 and not F2, hint string updated; `settings_key`, cycling keys and numeric mapping via `input_manager.process_key`; `cursor_dot.enabled` flips; `screenshot_directory`; `set_toggle_window` effect on `gesture_detector`.
- Save-path tests next to 6514/6543 (`wait_for_save`): hotkey-only save → `restart_needed()` false, footer "Applied"; window-width save → reason listed; two saves keep the first reason.
- Settings panel unit test: `on_save_result(Ok, report)` renders / returns correctly for both cases.
- `overlay_gpu_render` PNG of the footer in both states (Xvfb can't present wgpu).

**B1:** `diff_sources` table tests; `FeedTable::reconfigure` keeps `Availability` by name, late `Reachability` for a gone name is ignored; `KvmManager::reconcile` with an injected factory (see `new_with_factory` 328, tests ~700-860): reorder reuses the same channel (`same_channel`), no factory call for kept targets, factory called once for an added serial target, removed target returned.

**B2:** window tests with `wm_with_fake_sink` (5853) + `KvmManager::with_sinks` (501): add/remove/reorder → `active_feed()`, `device_name`, `list_sections(Feeds)` rows, `switch_feed(n)` bounds, `cycle_feed_index`, `state.yaml` via `StateSaver` (see 4354). Active removed → falls to 0; all removed → `last_frame` None, `set_no_sources`; `panel_resume_kvm` false after an active change. Capture thread (main.rs tests, style of 2454, `PROJECT_X_MOCK=1`, 2 sources, a consumer thread timestamping frames): apply add + remove + reorder of non-active sources → a `#[cfg(test)]` `CAPTURE_CREATIONS` counter is unchanged, max inter-frame gap < 3 × frame interval, `drop_counter` delta 0 (read directly; `update_instability_indicator` window.rs:2216 swaps it to 0 in the real app); telemetry `LatencyLogger::sample_counts()` shows no gap in frame ids. Apply removing the active source → counter +1, frames resume. Empty list → idle, then add → frames resume. `reconnect_network_feed` abort on pending command (unit with a fake channel).

**B3:** `RecordingSink`: ordering assertion `ReleaseAll` precedes target removal, including the `Full` path (kept in `pending_old_target_releases` until delivered; mirrors `test_old_target_release_retry_full_delivered_disconnected` 4490); `join_workers` after removal returns true; monitor control unit test with a temp dir of fake by-id symlinks; HITL with the real CH9329 (ask before using my-desktop).

Run: `make native-test`, plus `make test-windowing` for the Xvfb-dependent ones; read output, don't trust `ci-local`.

## 6. Scope recommendation

- **Tonight:** Stage A in full (classifier, setters, panel footer, tests) and B1 (pure code + tests, unwired). Both leave behavior unchanged for sources: source changes keep the "Restart now" prompt, now with an explicit reason.
- **Optional, only if A and B1 are green:** B2 wired behind `PROJECT_X_LIVE_SOURCES=1`, off by default.
- **Wait for the user:** turning B2 on by default, all of B3 (serial worker lifecycle, monitor/audio API changes, real hardware), and C (active-pipeline reconfigure, KVM port edits, audio, pipeline fps, window). Also needs a decision: should an edit of the *active* source restart its capture live (brief blip) or keep asking for a restart?
