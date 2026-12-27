# Are all the tests still needed? (item 4.6, part 1: the list)

Written 2026-12-27. No test was changed or deleted. Qwen read the tests batch by batch; the thread's agent checked the deletions in the code and part of the merges. The counts come from the test attributes in the source, so they include tests that are only built on Windows or macOS, or behind a feature.

## Owner's decision (2026-12-27)

Put to the owner as four questions by the planning thread; the answer, in the owner's words: "Yes to all".

1. Do all merges and deletions of the list (256 tests into 76 tables, 98 deleted), and move the seven `test_load_config_*` tests to `device_manager/src/config.rs`.
2. The 62 tests under "Owner to decide":
   - **Merge (42):** everything under "Merges in protected areas". Every case and assertion stays, and each table row carries a name that shows up when it fails.
   - **Delete (10):** `custom_preset_value_stays_custom_in_ui_state`; `test_mouse_coalescing_remainder_carry`, `test_mouse_coalescing_multiple_clamped_sends`, `test_mouse_coalescing_negative_delta`; `test_ack_result_equality`, `test_input_report_clone_copy`, `test_input_report_equality`, `test_mouse_report_clone_copy`, `test_mouse_report_equality`, `test_input_key_repr_is_u8`.
   - **Keep (10):** `drag_through_preset_keeps_custom_mode_visible`, `settings_key_opens_with_kvm_on_while_waiting_for_a_password`, `shift_tab_triggers_cycle_prev`, the four AppImage guards in `appimage_env.rs`, `spice_config_refuses_unknown_keys`, `test_mock_port_fixture_round_trip`, `scale_pointer_saturates_instead_of_overflowing`.
   - In `input_forwarder` only those six tests go; no production line changes there.
3. The Shift+Tab and frame-rate limit bugs are fixed in T5d, not here. The 8 pacing tests are deleted here; T5d writes tests on the real code.
4. Production code that only tests use is removed in T6, not here. It stays, even if a deletion leaves it without any test.

The ignored tests stay, except the 2 swscale benchmarks on the list.

While building, each merge is checked in its diff. A merge that turns out worse to read, or a deletion whose cover does not hold, keeps the test and is noted.

## Summary

- There are **2,151 tests** (996 in `windowing`).
- **256 can become 76 table tests**, **98 can be deleted**, and **62 are yours to decide**. The other 1,735 stay.
- Agreeing to all merges and deletions removes roughly **3,200 lines** and 278 test functions (about 13%). The line numbers are estimates.
- Nearly half of the lines are in `core_pipeline`: tests that only do sums, or that copy production code inside the test and check the copy.
- No test with a password, stuck-key or CH9329 purpose is in the delete or merge lists below. Where one would be, it is under "Owner to decide". Some merged tests elsewhere were written for a past bug; a merge keeps every case as a table row.

| Crate | Tests now | Keep | Merge | Delete | Owner to decide | Lines removed |
|---|---|---|---|---|---|---|
| `windowing` | 996 | 815 | 120 into 39 | 18 | 43 | 915 |
| `cli_interface` | 167 | 142 | 0 into 0 | 15 | 10 | 254 |
| `core_pipeline` | 228 | 95 | 84 into 17 | 49 | 0 | 1433 |
| `device_manager` | 156 | 132 | 16 into 7 | 8 | 0 | 181 |
| `pouncelot-config` | 74 | 71 | 0 into 0 | 2 | 1 | 11 |
| `pouncelot-types` | 12 | 10 | 0 into 0 | 2 | 0 | 24 |
| `gamestream_client` | 91 | 69 | 20 into 5 | 2 | 0 | 157 |
| `incus_client` | 64 | 60 | 2 into 1 | 2 | 0 | 53 |
| `input_forwarder` | 100 | 93 | 0 into 0 | 0 | 7 | 0 |
| `moonlight_sys` | 2 | 2 | 0 into 0 | 0 | 0 | 0 |
| `rdp_client` | 28 | 26 | 2 into 1 | 0 | 0 | 12 |
| `remote_input` | 12 | 12 | 0 into 0 | 0 | 0 | 0 |
| `spice_client` | 154 | 146 | 8 into 4 | 0 | 0 | 62 |
| `vnc_client` | 67 | 62 | 4 into 2 | 0 | 1 | 53 |
| **total** | **2151** | **1735** | **256 into 76** | **98** | **62** | **3155** |

## What else turned up

**Production code that only tests use** (left alone; it could be removed in another thread):
- `windowing/src/monitor.rs`, a whole module. The `MonitorInfo` the app uses is a different type.
- `cli_interface/src/lib.rs`, a whole library target that nothing imports. Part of it, and its one test, is behind the `telemetry` feature, which nothing enables.
- `DeviceAudioConfig::is_enabled`, `discover_v4l2_device_paths`, `LatencyReport::write_to_file` (`core_pipeline`); `generate_device_name`, `DeviceMonitor::registry`, `DeviceRegistry::auto_register_all` (`device_manager`); `VideoCapture::from_config` (`core_pipeline`, no caller at all).

**Real code that no test runs**, although a test seems to cover it: the frame-rate limiting in the capture loop, `extract_plane`, `convert_yuyv422_to_yuv420p` (only its refusal path), `convert_yuv420_to_rgba8` on good input (one test calls it and asserts nothing), and the custom-value condition in the source editor.

**Tests behind the `telemetry` feature never run**, neither locally nor on GitHub.

**Two likely bugs**, found by reading, recorded in `deferred-work.md`, not fixed: frame-rate limiting may stay off after one slow frame, and Shift+Tab may go to the next source instead of the previous one.

**Moving, not deleting:** the seven `test_load_config_*` tests in `cli_interface/src/main.rs` test `device_manager::load_config` and none is fully covered there. Proposal: move them to `device_manager/src/config.rs`. They are counted as "keep".

## Ignored tests

58 tests are marked `#[ignore]` (57 on Linux, one only on macOS). **No make target, script or GitHub job runs any of them**; they are run by hand.

| Group | Tests | Needs | Proposal |
|---|---|---|---|
| `spice_client/tests/qemu.rs` | 29 | QEMU with KVM and the test guest | keep |
| `spice_client/tests/login.rs` | 4 | QEMU, openssl | keep |
| `cli_interface` SPICE and Incus end-to-end | 11 | QEMU (Incus: also the guest) | keep |
| `rdp_client/tests/windows.rs`, `rdp_e2e_tests.rs` | 7 | a real Windows computer | keep |
| `vnc_client/tests/qemu.rs` | 2 | QEMU | keep |
| `device_manager/src/secret_store.rs` | 2 | a real unlocked keyring (one of them macOS) | keep |
| `frame_converter.rs` small-frame test | 1 | a build with swscale | keep; it could probably run normally |
| `frame_converter.rs` benchmarks | 2 | a build with swscale | delete (counted above) |

**Rule for part 2:** every case and every assertion of a merged test stays, with its comment. A case that does not fit the table stays as its own test.

## Owner to decide

Nothing here is deleted or merged without your word. The counts above leave these out of merge and delete.

### Tests that look useless, or are proposed for deletion in a protected area

**windowing/src/source_editor.rs**
- `drag_through_preset_keeps_custom_mode_visible`: looks useless — it re-implements the production gate `custom_* || Custom(_)` (source_editor.rs:863/964) inside the test, so it cannot catch a regression in the real UI code. But it is the regression record for the mid-drag-hide bug (dragging FPS 90 -> 60 -> 45 used to snap back to `Preset(60)` and hide the drag value). Protected as a past-bug test.
- `custom_preset_value_stays_custom_in_ui_state`: proposed **delete**. It copies the editor's condition into the test and checks the copy; the two mapping assertions are repeated by `resolution_mapping_presets_and_custom` and `fps_mapping_presets_and_custom`. Belongs to the same past bug as `drag_through_preset_keeps_custom_mode_visible`.

**windowing/src/window_tests.rs**
- `settings_key_opens_with_kvm_on_while_waiting_for_a_password`: asserts `overlay_waiting_for_password()` is true for `PasswordNeeded` and false for `LoginRefused` with KVM on. Looks redundant — `settings_key_opens_through_the_key_handler_while_waiting` and `settings_key_does_not_open_through_the_key_handler_on_refusal` (same file) assert the same gate end-to-end through `settings_hotkey`, and `settings_key_opens_only_with_kvm_off` (windowing/src/settings_panel.rs) asserts the `settings_key_opens` decision it feeds. Protected: it guards the password-waiting gate (Plan E4 / R5), so it is not deleted or merged.
- `test_mouse_coalescing_remainder_carry`, `test_mouse_coalescing_multiple_clamped_sends`, `test_mouse_coalescing_negative_delta`: proposed **delete**. They replay the send loop by hand on top of `clamp_to_i8_with_remainder`. The clamp itself is covered by the `test_clamp_to_i8_with_remainder_*` tests, the real loop by `test_flush_kvm_mouse_drains_large_pending_delta` (same file). CH9329 mouse path, so the owner decides.

**windowing/tests/integration_input.rs**
- `shift_tab_triggers_cycle_prev`: proposed **delete**. Only checks that some event came (the `if let` has no `else`). It sits on the likely Shift+Tab bug in `deferred-work.md`: better replaced by a real test when that is fixed.

**cli_interface/src/appimage_env.rs**
- OWNER: `no_appdir_changes_nothing`, `appdir_of_another_appimage_changes_nothing`, `appdir_root_changes_nothing`, `relative_appdir_changes_nothing` — four near-identical negative rows of `plugin_env()` that guard the APPDIR-inherited-from-another-AppImage crash (a past bug; the guard exists because inheriting APPDIR crashes the app). Crash regression guards: never delete/merge. The 5th (`the_right_appdir_sets_all_five_changes`) is the positive row — keep.

**pouncelot-config/src/lib.rs**
- `spice_config_refuses_unknown_keys`: proposed **delete**. A password key inside a `spice` block must not parse; `load_config_accepts_spice_source_and_rejects_unknown_keys` (device_manager/src/config.rs) checks the same and more. Password rule, so the owner decides.

**input_forwarder/src/protocol.rs**
- `test_ack_result_equality`: only exercises the derived `PartialEq` on `AckResult` (derive is at protocol.rs:675). Looks useless, but CH9329 wire type — protected.
- `test_input_report_clone_copy`: only exercises derived `Copy`/`PartialEq`/`Debug` on `InputReport` (derive at protocol.rs:521). Looks useless, but CH9329 report type — protected.
- `test_input_report_equality`: only exercises derived `PartialEq` on `InputReport`. Looks useless, but CH9329 — protected.
- `test_mouse_report_clone_copy`: only exercises derived `Copy`/`PartialEq` on `MouseReport` (derive at protocol.rs:384). Looks useless, but CH9329 — protected.
- `test_mouse_report_equality`: only exercises derived `PartialEq` on `MouseReport`. Looks useless, but CH9329 — protected.
- `test_input_key_repr_is_u8`: the `let _: u8 = … as u8` lines are compile-time and always pass; the only runtime assert (`variant_count() <= 256`) is trivial. Looks useless, but CH9329 key enum — protected.

**input_forwarder/src/worker.rs**
- `test_mock_port_fixture_round_trip`: sanity-checks the `MockPort` test fixture itself (worker.rs:1379), not production code; `MockPort` is test-only. Under normal rules this is a delete, but it is CH9329 test infrastructure — protected.

**vnc_client/src/driver.rs**
- `scale_pointer_saturates_instead_of_overflowing`: looks useless — it has no assert macro at all, just one call whose "return" is the assertion. Protected: past-bug regression (story 9.3 review C16) — the old plain multiply overflowed on 65535 * 100_000 (panic in debug, silent wrap in release that lands the pointer at a random spot). If someone reverts `saturating_mul` to `*`, this call panics in debug builds. Never delete or merge.

### Merges in protected areas (stuck keys, CH9329, passwords)

Every case stays as a table row, but the test names go. Saves about 247 lines.

- windowing/src/window_tests.rs: MERGE `test_clamp_to_i8_with_remainder_zero`, `test_clamp_to_i8_with_remainder_within_range`, `test_clamp_to_i8_with_remainder_positive_overflow`, `test_clamp_to_i8_with_remainder_negative_overflow`, `test_clamp_to_i8_with_remainder_at_boundaries` -> one table test: test clamp_to_i8_with_remainder with values across the full range including boundaries and overflow cases. Saves ~25 lines.
- windowing/src/window_tests.rs: MERGE `test_next_mouse_report_zero_returns_none`, `test_next_mouse_report_small_values_pass_through`, `test_next_mouse_report_positive_overflow_carries_remainder`, `test_next_mouse_report_negative_overflow_carries_remainder`, `test_next_mouse_report_mixed_axes` -> one table test: test next_mouse_report with various dx/dy combinations covering zero, small values, overflow, and mixed axes. Saves ~20 lines.
- windowing/src/window_tests.rs: MERGE `test_mouse_send_allowed_capacity_one_still_sends_when_empty`, `test_mouse_send_allowed_capacity_two`, `test_mouse_send_allowed_capacity_32` -> one table test: test mouse_send_allowed with different channel capacities and queue depths. Saves ~15 lines.
- windowing/src/window_tests.rs: MERGE `hold_right_ctrl_toggles_kvm_after_the_hold_time`, `hold_right_ctrl_again_toggles_back_to_passive` -> one table test: same setup (`wm_with_fake_sink` + `focused`), same path (`hold_gesture.on_key` + `hold_fires`); only the initial KVM state and the expected result differ (Passive -> Active + `SetForwarding(true)` vs Active -> Passive + `ReleaseAll`). Fold the "poll just short of the hold time" and "no second toggle" asserts into the first row. Saves ~8 lines.
- windowing/src/window_tests.rs: MERGE `settings_open_pauses_kvm_and_close_restores_it`, `settings_open_with_kvm_off_leaves_kvm_off_on_close` -> one table test: same setup (open panel, `request_close` + `apply_panel_action`); only the initial KVM state and the expected outcome differ (paused then restored + `SetForwarding(true)` vs stays off + no `SetForwarding(true)`). Saves ~10 lines.
- windowing/src/remote_sink.rs: MERGE `auto_repeat_sends_one_press`, `spice_k6_auto_repeat_is_dropped` -> one table test: both drive the shared `send_press` auto-repeat guard (`owed_keys` dedup at remote_sink.rs:203); they differ only in dialect (Keysyms code 0x61 vs Scancodes code 0x1e) and the sink constructor (`live_sink` vs `live_spice_sink`). Shared: press twice, expect one down, then up+down. Saves ~18 lines.
- windowing/src/remote_sink.rs: MERGE `unmapped_keys_send_nothing`, `spice_k5_unmapped_keys_send_nothing` -> one table test: both hit the shared unmapped branch in `send_press` (remote_sink.rs:197-200, `return Ok(false)`, nothing queued); they differ only in dialect and the unmapped key (F25 vs F13). Saves ~4 lines.
- windowing/src/remote_sink.rs: MERGE `release_all_clears_the_local_state`, `spice_r5_release_all` -> one table test: both drive the shared dialect-independent `release_all` (remote_sink.rs:535, clears `owed_keys`/`last_mask`); identical body, differ only in constructor (VNC vs SPICE Relative) and the final assertion style. Saves ~18 lines.
- windowing/src/kvm_manager.rs: MERGE `reconcile_keeps_the_slot_of_a_removed_vnc_target`, `reconcile_keeps_the_slot_of_a_removed_spice_target` -> one table test parameterised by protocol: shared setup (Recorder + registry + new_with_factory + slot_for/begin_connection/go_online, reconcile away, removed sink still reaches the slot, source comes back with the same Arc), differ only in device builder (vnc_dev vs spice_dev), slot key ("10.0.0.9:5901" vs "spice:192.0.2.60:5900:") and expected press code (keysym 0x61 vs scancode 0x1e). The SPICE test is an explicit mirror of the VNC one; both dialects stay as rows. Saves ~22 lines.
- windowing/src/kvm_manager.rs: MERGE `reconcile_keeps_a_registry_entry_a_new_target_reuses`, `reconcile_keeps_a_spice_slot_across_a_rename` -> same treatment: shared setup (slot online, rename to a new name with the same key, registry entry survives with Arc::ptr_eq, renamed target's sink reaches the live slot), differ only in device/key/expected code (0x61 vs 0x1e). Saves ~22 lines.
- windowing/src/settings_panel.rs: MERGE `open_resets_password_state`, `discard_edits_resets_password_state`, `sources_edit_resets_password_state` -> one table test: rows = same three triggers; shared: panel_with_bound_password, assert password.bound() None after. Saves ~10 lines.
- windowing/src/gamestream_sink.rs: MERGE `release_keys_with_no_held_keys_is_ok`, `release_all_with_clean_state_is_ok` -> one test: a fresh sink's `release_keys()` and `release_all()` both return Ok(true); same setup, same kind of call. Saves ~5 lines.
- windowing/src/overlay.rs: MERGE `password_request_hidden_while_a_modal_is_open`, `password_request_hidden_while_the_error_overlay_shows`, `password_request_not_drawn_with_a_capture_problem`, `password_request_not_drawn_with_no_sources` -> one table test: rows = one blocking condition each (set_modal_open(true), set_error_state(Disconnected), set_capture_problem("No signal"), set_no_sources(true)); shared: PasswordNeeded status, assert request text "This source needs a password" not drawn. `password_request_not_drawn_after_the_status_changes` stays separate (it is a sequence: drawn, then Streaming, then None). Saves ~30 lines.
- cli_interface/src/driver_feed.rs: MERGE `no_error_retries`, `login_failures_park`, `screen_too_large_parks_with_error_status`, `transient_errors_retry`: -> one table for the VNC `session_end_action`, like `spice_session_end_action_table`. Passwords: login failures.
- cli_interface/src/driver_feed.rs: MERGE `none_login_needs_no_credential`, `store_failure_is_not_a_missing_password`: -> one table for the VNC `login_outcome`, like `spice_login_outcome_table`.

## windowing

### windowing/src/app_menu.rs
6 tests: keep 2, merge 4, delete 0, owner 0

- MERGE `filter_orders_by_filter_list`, `filter_matching_is_case_insensitive`, `empty_filter_keeps_fetched_order`, `unknown_names_skipped_and_reported` -> one table test: rows of (host apps, filter, expected kept titles, expected skipped); all four call `filter_and_order` with the same `app`/`titles` helpers and only inputs/expectations differ. Saves ~15 lines.

### windowing/src/card_modes.rs
9 tests: keep 6, merge 2, delete 1, owner 0

- MERGE `loading_then_ready_after_poll`, `query_called_once_per_by_id` -> one test: the same `counting_query` setup and `get`/`poll` calls; get five times (all Loading while in flight), poll to Ready, assert `count == 1`. The first is the second with a single get. Saves ~10 lines. The merged test also keeps the assertion that `Ready` holds the queried `modes()`.
- DELETE `poll_without_in_flight_is_false`: covered by `no_query_returns_none` (same file: `assert!(!cache.poll())` after a get without a query — the same rx-None condition). ~4 lines.

### windowing/src/clipboard.rs
31 tests: keep 29, merge 2, delete 0, owner 0

- MERGE `a_failed_write_is_retried_once_and_the_second_result_wins`, `an_always_failing_write_reports_err_after_exactly_two_attempts` -> one table test over `fails_left` (1 vs usize::MAX): same setup (FailFirstSetBackend + prewarm + wait_copy_opened + request_set_text + poll_until), same code under test (the Set retry in slot_thread), only the failure count and expected reply (Ok + text lands + 2 calls vs Err + nothing lands + 2 calls) differ. Saves ~20 lines.

### windowing/src/clipboard_flow_tests.rs
17 tests: keep 14, merge 3, delete 0, owner 0

- MERGE `paste_dropped_after_close`, `paste_dropped_after_close_and_reopen`, `paste_dropped_after_focus_change` -> one table test over the invalidation action (close / close+reopen / focused id change): same setup (spy clipboard with "host" + one-shot unblock, open Sources panel, Ctrl+V), same code under test (stale-token reply drop in the window's poll path), only the action that moves the token differs; all assert no Paste event after drop(tx) + polling. Saves ~20 lines.

### windowing/src/cursor_dot.rs
12 tests: keep 2, merge 10, delete 0, owner 0

- MERGE `should_show_master_switch_off_never_shows`, `should_show_non_kvm_only_when_cursor_hidden`, `should_show_kvm_uses_kvm_switch` -> one table test: rows of (enabled, enabled_in_kvm, kvm_active, system_cursor_visible) -> expected bool; only the booleans differ. Shared: the `should_show` call. Saves ~15 lines.
- MERGE `alpha_is_one_at_zero_ms`, `alpha_is_one_at_hold_boundary`, `alpha_fades_linearly_during_fade`, `alpha_is_zero_at_and_after_fade_end` -> one table test: rows of (elapsed ms since motion, expected alpha); only the offset and expected value differ. Shared: the `dot_moved_at(t0, true)` setup. Saves ~20 lines.
- MERGE `disabled_dot_never_shows`, `no_motion_means_no_dot`, `kvm_gate_zeroes_alpha_even_while_moving` -> one table test: the three gate cases (master off, no motion yet, KVM gate off) all assert `alpha_at == 0.0` and `!is_animating`; shared: a moved dot + the two assertions. Saves ~15 lines.

### windowing/src/feed_menu.rs
47 tests: keep 41, merge 6, delete 0, owner 0

- MERGE `status_events_update_the_matching_feed`, `reachability_events_update_spice_feeds` -> one table test over (feeds, event, expected status): shared setup (feeds array + status/claimed vecs + apply_status_event + assert), differ only in the feed list (spice feed is just FeedKind::Network on port 61000 now — the kind carries no protocol) and the event payload; the second case (two network feeds, only the named one moves) is preserved as a row. Saves ~13 lines. The row where a presence event for a network feed is ignored stays.
- MERGE `late_reachability_for_a_gone_name_is_ignored_after_reconfigure`, `late_reachability_for_an_old_host_is_ignored_after_reconfigure` -> one table test over (old feeds, new feeds, reachability event, expected status): shared setup (FeedTable::new + reconfigure + send Reachability + drain + assert), differ only in which guard mismatches (name gone vs host changed) — both guard conditions in apply_status_event stay covered. Saves ~10 lines.
- MERGE `reconfigured_probe_workers_report_under_the_feed_name`, `requested_probe_arrives_over_the_channel` -> one test parameterised over how the network feed enters the table (constructor vs reconfigure): shared setup (bind a 127.0.0.1 TcpListener, table with one capture + one network feed at that port, request_probes, 5 s poll loop, expect [Unknown, Up]); the constructor case keeps its extra initial-status assert. Saves ~12 lines.

### windowing/src/frame_rate_tests.rs
10 tests: keep 5, merge 5, delete 0, owner 0

- MERGE `sixty_pictures_in_one_second_give_sixty`, `nothing_before_the_full_second`, `zero_pictures_is_a_normal_result` -> one table test: rows of (pictures added, tick timeline -> expected); all three build `FrameRateCounter::new(start)`, `add(n)` and check `tick(at)` — only the counts and timings differ. Saves ~15 lines.
- MERGE `a_repeated_rate_does_not_bump_the_generation`, `a_repeated_zero_does_not_bump_either` -> one table test: rows of (frames per second: 30 vs 0); both enable the rate, tick twice with the same rate and compare `state_generation()`. Saves ~8 lines.

### windowing/src/gamestream_sink.rs
12 tests: keep 7, merge 0, delete 3, owner 2

- DELETE `wheel_helper_is_consistent`: covered by `wheel_notch_is_120_protocol_units` (gamestream_client/src/input.rs:278, asserts `wheel_to_protocol(4) == 120` plus ±4, 0 and i8-extreme overflow — a superset). ~4 lines.
- DELETE `translate_actions_use_protocol_constants`: its translate assertion is the identical call and expectation as the first case of `translate_button_edges` (gamestream_client/src/input.rs:291: `translate_mouse_report(0x00, 0x01, 0, 0, 0, false) == vec![ButtonPress(BUTTON_LEFT)]`); the remaining `assert_eq!(MASK, 0x07)` line is a check on a constant of our own `gamestream_client` defined at gamestream_client/src/input.rs:130 (category a). ~8 lines.
- DELETE `unused_button_action_aliases_exist`: category (a) — asserts the values of `BUTTON_ACTION_PRESS`/`BUTTON_ACTION_RELEASE`, constants of our own `gamestream_client`, taken from Limelight.h, defined at gamestream_client/src/input.rs:112-114 ("from Limelight.h"); the test's own comment calls it a wiring guard. No behaviour of ours: it pins two constant values. ~5 lines.

### windowing/src/input.rs
12 tests: keep 7, merge 5, delete 0, owner 0

- MERGE `test_edge_detection_top_edge`, `test_edge_detection_bottom_edge`, `test_edge_detection_left_edge`, `test_edge_detection_right_edge`, `test_edge_detection_no_edge` -> one table test: rows of (x, y, expected edge or empty); all five build `InputManager::new(InputConfig::default())`, call `process_mouse_motion(x, y, 1920.0, 1080.0)` and check `active_edges()`. Only the position and expectation differ. Saves ~25 lines.

### windowing/src/network_status.rs
11 tests: keep 2, merge 8, delete 1, owner 0

- MERGE `connecting_displays`, `streaming_displays`, `not_paired_displays_hint_with_host`, `host_unreachable_displays`, `login_refused_displays`, `password_login_unavailable_displays`, `password_needed_displays`, `reconnecting_displays_countdown_and_attempt` -> one table test: rows of (NetworkFeedStatus, expected display string), the same shape `spice_statuses_display` and `incus_statuses_display` already use in this file. Only the status and expected string differ. Saves ~28 lines.
- DELETE `status_equality_for_dedup`: category (a) — asserts derived `PartialEq` on `NetworkFeedStatus` (equal Reconnecting values, differing ones). The compiler/library guarantees derived equality; the overlay's dedup relies on it and its behaviour is covered by the generation tests in overlay.rs. No behaviour of ours: derived trait. ~12 lines.

### windowing/src/new_window.rs
7 tests: keep 0, merge 7, delete 0, owner 0

- MERGE `resolve_source_matches_exact_name_first`, `resolve_source_falls_back_to_case_insensitive_name`, `resolve_source_accepts_one_based_numbers`, `resolve_source_rejects_unknown_values` -> one table test: rows of (names, source, expected `Option<usize>`) covering exact, case-insensitive, 1-based number, out-of-range, empty, empty list and number-named-device; only the inputs and expectation differ. Shared: the `name_list` helper and the `resolve_source` call. Saves ~20 lines.
- MERGE `command_uses_the_appimage_when_set`, `command_falls_back_to_current_exe`, `command_passes_the_source_as_one_argument` -> one table test: rows of (appimage, current_exe, source) -> expected program + args; covers AppImage set, None, empty-string AppImage and a source containing spaces/`--source`. Shared: the `new_window_command` call and the get_program/get_args checks. Saves ~12 lines.

### windowing/src/overlay.rs
77 tests: keep 66, merge 7, delete 0, owner 4

- MERGE `toggle_indicator_active_shows_label`, `toggle_indicator_passive_shows_label` -> one table test: rows (active=true -> "Control on", active=false -> "Control off"); shared: Overlay::default, show_toggle_indicator, rendered_texts + joined. Saves ~8 lines.
- MERGE `kvm_status_pill_visible_when_osd_hidden`, `kvm_status_pill_hidden_when_connected`, `kvm_status_pill_hidden_when_see_only` -> one table test: rows (status string, expected visible bool): "Disconnected" shown, "Connected" hidden, "See-only" hidden, "Err(serial): timeout" shown; shared: set_kvm_connection_status + rendered_texts + contains check. The see-only test's comment (see-only is not a problem) moves to the row. Saves ~14 lines.
- MERGE `network_status_none_renders_nothing`, `network_status_streaming_renders_nothing` -> one table test: rows (None, Streaming) both assert no "Streaming" text drawn; shared: rendered_texts + !contains. The 2026-12-17 live-regression comment moves to the Streaming row. Saves ~8 lines.

### windowing/src/remote_editor.rs
26 tests: keep 23, merge 3, delete 0, owner 0

- MERGE `offline_host_falls_back_to_free_text`, `not_paired_host_has_no_app_list`, `paired_host_with_an_empty_app_list_uses_free_text` -> one table test: all three build an editor over a `FakeBackend` with one probe result, `sync_for`, `wait_until` for the status, then assert `!apps_from_host()`; they differ only in the probe (`Unreachable` / `NotPaired` / `Paired` with empty apps) and the expected `StatusPill`. Saves ~15 lines.

### windowing/src/renderer.rs
10 tests: keep 7, merge 2, delete 1, owner 0

- MERGE `test_vertex_buffer_geometry`, `test_index_order_clockwise` -> one test: both pin the same two constants (VERTICES/INDICES); rows of assertions on the constants, shared: nothing else. Saves ~5 lines.
- DELETE `test_rgba_passthrough`: category (d) — asserts nothing about production code: it builds a local `vec![...]` and asserts it equals the same literal (`assert_eq!(rgba, vec![255, 128, 64, 255, 0, 255, 128, 255])`). No behaviour of ours: a tautology on a test-local variable. ~10 lines.

### windowing/src/settings_panel.rs
71 tests: keep 58, merge 10, delete 0, owner 3

- MERGE `chooser_adds_a_remote_source_and_refuses_empty_host`, `chooser_adds_a_vnc_source_and_refuses_empty_host`, `chooser_adds_a_windows_machine_and_refuses_empty_host`, `chooser_adds_a_spice_source_and_refuses_empty_host` -> one table test: rows = (tab, host field, host value, default port, expected source block + kind-specific checks); shared: opened_abc, SourcesAction::Add, SelectTab, empty host refused (chooser stays open, 3 devices), type host, Add, 4 devices, selected 3, dirty, no errors. Kind-specific expectations stay as per-row checks (gamestream port 47990; vnc DEFAULT_VNC_PORT + login default + kvm enabled; rdp trims " Office ", port 3389, certificate None, has_password_section(Rdp); spice DEFAULT_SPICE_PORT + tls_port None + login default + kvm enabled). Saves ~55 lines.
- MERGE `open_resets_custom_editor_state`, `discard_edits_resets_custom_editor_state`, `sources_edit_resets_custom_editor_state` -> one table test: rows = trigger (open via request_close+open, discard_edits, duplicate via select_source+apply_sources_action); shared: opened_abc, set editor_ui.custom_resolution/custom_fps true, assert both false after. Saves ~12 lines.
- MERGE `open_resets_remote_editor_state`, `discard_edits_resets_remote_editor_state`, `sources_edit_resets_remote_editor_state` -> one table test: rows = same three triggers; shared: panel_with_bound_remote, assert remote status Unknown after. Saves ~10 lines.

### windowing/src/source_editor.rs
37 tests: keep 30, merge 5, delete 0, owner 2

- MERGE `new_vnc_source_defaults_and_rejects_empty_host`, `new_spice_source_defaults_and_rejects_empty_host`, `new_remote_source_rejects_empty_host` -> one table test: the three constructors share an identical host-gate skeleton (trim, `None` on empty/whitespace, unique `" (2)"` name, `kvm.enabled`); they differ only in the config block built (vnc / spice / gamestream) and the kind-specific default fields (`vnc.login`/`user`, `spice.tls_port`/`login`, `gs.host`/`port`, `dev.by_id`). Table rows keep the per-kind assertions. Saves ~22 lines.
- MERGE `controls_all_none_yields_none`, `controls_single_some_preserves_options` -> one table test: both call `controls_from_options`; differ only in inputs (all-`None` -> `None` vs one field `Some` -> `Some` carrying that field). Saves ~4 lines.

### windowing/src/sources_list.rs
13 tests: keep 11, merge 2, delete 0, owner 0

- MERGE `tag_follows_gamestream_block`, `a_spice_source_is_tagged_by_how_it_connects` -> one table test: rows of (device config, expected SourceTag, expected label) for Card/Remote/Spice/Incus; both build a `dev(...)` device and assert `tag()` + `label()`. Saves ~8 lines. (Note for whoever edits: Vnc and Rdp tag variants are untested by both.)

### windowing/src/spice_editor.rs
7 tests: keep 5, merge 2, delete 0, owner 0

- MERGE `the_plain_editor_warns_and_hides_the_ca_field`, `the_tls_editor_shows_the_ca_field_and_says_encrypted` -> one table test: rows of (config, texts that must show, texts that must not); both render headlessly via `rendered_texts` and assert contains/!contains. Saves ~10 lines.

### windowing/src/video_rect.rs
8 tests: keep 2, merge 6, delete 0, owner 0

- MERGE `exact_fit_maps_identity`, `letterbox_tall_window_has_top_bottom_bars`, `pillarbox_wide_window_has_left_right_bars`, `scaled_video_maps_proportionally` -> one table test: rows of (window_w, window_h, video_w, video_h, x, y, expected `Option<(i16,i16,i16,i16)>`); only the geometry and points differ. Shared: the `map_to_video_rect` call. Saves ~25 lines.
- MERGE `degenerate_geometry_returns_none`, `points_just_outside_return_none` -> one table test: rows of arguments -> expected None (zero sizes, x/y at -1 and at the far edge) plus the one just-inside Some. Saves ~8 lines.

### windowing/src/welcome.rs
13 tests: keep 11, merge 2, delete 0, owner 0

- MERGE `add_vnc_remote_builds_a_vnc_block_that_validates`, `add_spice_remote_builds_a_spice_block_that_validates` -> one table test: rows of (remote kind, expected default port, expected block); both do the identical sequence — blank host refused and buffer kept, add host, kind recorded, default port follows the kind, build_config produces the matching block with the other kinds' blocks absent, `validate_all()` empty. Only kind, port constant and block fields differ. (The GameStream remote path stays covered by `build_config_replaces_devices_and_keeps_base_settings`.) Saves ~20 lines.

### windowing/src/window_tests.rs
198 tests: keep 160, merge 17, delete 0, owner 21

- MERGE `cycle_next_wraps_around`, `cycle_prev_wraps_around`, `cycle_with_no_devices_is_none`, `cycle_single_device_stays_on_it`, `cycle_out_of_range_active_feed_is_clamped` -> one table test: test cycle_feed_index with various device counts and directions, covering wrapping, no devices, single device, and out-of-range clamping. Saves ~20 lines.
- MERGE `overlay_redraw_throttles_live_overlay`, `overlay_redraw_clear_frame_throttled_within_interval`, `overlay_redraw_generation_change_throttled_within_interval`, `overlay_redraw_idle_never_fires` -> one table test: all four call the pure `overlay_redraw_due(live, was_live, generation_changed, since)` and differ only in the flag combination and expected bool (11 rows total). Shared: the 15 ms throttle and the "never when idle" rule; keep one comment per scenario row. Saves ~40 lines.
- MERGE `open_settings_panel_selects_the_waiting_source`, `open_settings_panel_selects_the_waiting_source_without_ids`, `open_settings_panel_prefers_the_id_match_over_an_earlier_namesake`, `open_settings_panel_matches_by_id_when_the_names_differ`, `open_settings_panel_prefers_an_enabled_row_when_matching_by_name`, `open_settings_panel_keeps_the_first_source_when_not_found`, `open_settings_panel_does_not_select_in_another_status`, `open_settings_panel_does_not_select_another_section` -> one table test: identical skeleton (`wm_with_status` + `active_feed = 0` + `open_settings_panel` + assert `selected_source()`), differing only in cfg / status / section / expected row (two rows also tweak `running_config`, so the table needs an optional tweak hook). Keep each row's review comment (Plan E4 / R4). `open_settings_panel_keeps_the_selection_when_already_open` stays separate — it opens the panel twice, so it is not an input/expected copy. Saves ~65 lines.

### windowing/tests/integration_input.rs
14 tests: keep 5, merge 3, delete 5, owner 1

- MERGE `parse_key_name_parses_common_keys`, `parse_key_name_handles_modifiers`, `parse_key_name_returns_none_for_unknown_keys` -> one table test: rows of (name -> expected `Option<ParsedKey>` or None); only the name and expectation differ. Shared: the `parse_key_name` call. The unit tests in windowing/src/input.rs cover F-keys and hotkey names, so this table keeps the Tab/Right/Left/Escape/modifier/unknown cases. Saves ~20 lines.
- DELETE `custom_numeric_key_mapping_routes_correctly`: category (a) — it builds a `HashMap` in the test and asserts `map.get(...)`, pure library behaviour; no production code (no `InputManager`) runs. No behaviour of ours: HashMap lookup. ~30 lines.
- DELETE `tab_key_triggers_cycle_next`: covered by `test_cycle_next_tab` (windowing/src/input.rs: `assert_eq!(event, Some(InputEvent::CycleNext))`, stronger than this test's empty `if let`). ~13 lines.
- DELETE `numeric_keys_and_cycling_coexist`: both halves are covered — Digit5 -> FeedSwitch(5) by `test_feed_switch_numeric` (windowing/src/input.rs, assert_eq) and Tab -> CycleNext by `test_cycle_next_tab` (same file); "coexist" is just the default config both tests use. ~20 lines.
- DELETE `edge_detection_triggers_correct_events`: covered by `test_edge_detection_top_edge`, `test_edge_detection_bottom_edge`, `test_edge_detection_left_edge`, `test_edge_detection_right_edge`, `test_edge_detection_no_edge` (windowing/src/input.rs) — same calls, and those also assert `len() == 1` and the centre case. ~14 lines.
- DELETE `rapid_key_presses_are_debounced`: covered by `test_debounce_drops_rapid_events` (windowing/src/input.rs: first Some, second None). ~14 lines.

### windowing/tests/integration_monitor.rs
5 tests: keep 0, merge 0, delete 5, owner 0

- DELETE `enumerate_does_not_panic_and_reports_valid_monitors`, `primary_monitor_returns_option`, `logical_size_divides_by_scale_factor`, `backend_name_is_known_value`, `is_wayland_and_is_x11_are_exclusive`: category (c) — `windowing::monitor::MonitorInfo` (windowing/src/monitor.rs) is used by NO production code: grep for `windowing::monitor` / `monitor::MonitorInfo` across the repo matches only this test file. The public `windowing::MonitorInfo` (used by cli_interface/src/window_start.rs:152) is a DIFFERENT type re-exported from pouncelot_config (windowing/src/lib.rs:63). `enumerate()` is a stub returning `Vec::new()` and `primary()` returns `None`, so the first two tests can never fail; the other three test the dead module's logic. No behaviour of ours: delete the module with these tests. ~60 lines.

### windowing/tests/integration_state.rs
9 tests: keep 2, merge 5, delete 2, owner 0

- MERGE `e2e_first_run_defaults_to_feed_zero`, `e2e_malformed_state_falls_back_to_zero`, `e2e_state_path_supports_tilde` -> one table test: `load_state` returns None for (missing file, malformed YAML, `~/nonexistent` path); only the input setup differs. The `restored.unwrap_or(0) == 0` lines are a copy of the defaulting logic (the real default lives in `initial_feed_index`, tested by `initial_feed_index_clamps_to_device_list` in windowing/src/state_saver.rs) — drop them. The tilde test cannot actually detect expansion (a nonexistent path yields None either way). Saves ~25 lines.
- MERGE `e2e_state_survives_no_graceful_shutdown`, `e2e_atomic_write_no_partial_state` -> one test: `save_state` to a temp path, read the file, assert it parses as `State` with `active_feed == Some(n)` and no `.tmp` remnant; only the saved value differs (7 vs 42) and the check style (substring vs parse). Saves ~20 lines. Its leftover-file check looks for a name the code never writes: replace it with a look for any `*.tmp` file in the folder.
- DELETE `e2e_save_close_restart_restores_feed`: the save->load round trip is asserted by `state_saver_saves_state` (windowing/src/state_saver.rs: request_save(5) then `load_state == Some(5)`); the `state_path.exists()` assertion adds nothing (a missing file makes load_state return None). ~15 lines.
- DELETE `e2e_state_saver_persists_on_switch`: covered by `state_saver_debounced_save_lands_after_the_window` (windowing/src/state_saver.rs: save 1, then 3 inside the window, wait it out, `load_state == Some(3)` — the same "a later save lands without stop" mechanism) plus `state_saver_saves_state` (single save lands). ~20 lines.

### windowing/tests/integration_window.rs
9 tests: keep 5, merge 4, delete 0, owner 0

- MERGE `switch_feed_uses_one_based_feed_numbers`, `switch_feed_ignores_out_of_range_feeds` -> one table test: rows of (device_count, feed number, expected active_feed); both build a manager and call `switch_feed`, differing only in device count, input and expected index. Saves ~8 lines.
- MERGE `device_status_default_is_active`, `device_status_transitions_are_recorded` -> one test: same `manager(1)` setup, assert starts Active then cycles Lost/Recovering/Active. Saves ~6 lines.

Keep all, per file: src/ca_check.rs 10; src/certificate_check.rs 2; src/config_save.rs 9; src/config_watch.rs 5; src/incus_picker.rs 6; src/input_sink.rs 18; src/kvm_gesture.rs 30; src/kvm_manager.rs 28 (+4 above); src/live_apply.rs 76; src/password_editor.rs 21; src/pc_scancode.rs 3; src/rdp_editor.rs 3; src/remote_sink.rs 27 (+6 above); src/settings_sections.rs 13; src/shortcut_inhibit.rs 9; src/state_saver.rs 10; src/vnc_editor.rs 4; src/vnc_keysym.rs 16; src/welcome_flow_tests.rs 4; tests/overlay_gpu_render.rs 21.

## cli_interface

### cli_interface/src/capture_loop.rs
13 tests: keep 11, merge 0, delete 2, owner 0

- DELETE: `test_create_capture_uses_mock_when_flag_set` (src/capture_loop.rs:1389) — sets `POUNCELOT_MOCK=1` and asserts `env::var` reads it back: tests `std::env`, nothing of ours (its own comment admits it cannot reach `create_capture_for_feed`).
- DELETE: `test_shutdown_flag_stops_capture_thread` (src/capture_loop.rs:1487) — starts a TestLoop, sleeps 300 ms, `stop()`, asserts nothing. Stop/join behaviour is covered by every other TestLoop test here and in loop_tests.rs (all call `running.stop()`).

### cli_interface/src/incus_wait.rs
5 tests: keep 4, merge 0, delete 1, owner 0

- DELETE: `selecting_the_source_again_starts_the_count_over` (src/incus_wait.rs:229) — builds `ShortSessions::default()`, calls `ended()` once, asserts the action passes through; that exact first-call path is already the first loss of `two_short_sessions_in_a_row_park` (which also starts from `default()`).

### cli_interface/src/lib.rs
1 tests: keep 0, merge 0, delete 1, owner 0

- DELETE: `test_benchmark_run` — and with it the whole file: `cli_interface/src/lib.rs` (110 lines: `run_telemetry`, `run_benchmark`, an old telemetry/benchmark CLI) is a lib target nothing uses. `Cargo.toml` declares only `[[bin]] pouncelot = src/main.rs`; main.rs never declares/uses the lib (no `mod lib`, no `cli_interface::` import anywhere in the workspace — grep verified). The test is gated `#[cfg(feature = "telemetry")]`, and no build target enables `telemetry` (default = `audio,benchmark`; no Makefile/ scripts/.github mention). Dead code + a test that no target ever runs.

### cli_interface/src/main.rs
18 tests: keep 7, merge 0, delete 11, owner 0

- DELETE `test_adaptive_pacing_at_60fps_base_case`, `test_adaptive_pacing_corrects_drift`, `test_adaptive_pacing_vs_naive_drift_comparison`, `test_adaptive_pacing_30fps`, `test_adaptive_pacing_120fps`, `test_adaptive_pacing_overunder_pattern`, `test_adaptive_pacing_no_over_sleep`, `test_adaptive_pacing_accumulator_reset_on_overflow`: they test `simulate_adaptive_pacing`, a copy of the calculation written inside the tests (it lacks the cap the real loop has). The helpers `simulate_adaptive_pacing` and `simulate_naive_pacing` go too. **The real code has no test**: it is inline in the capture loop (`cli_interface/src/capture_loop.rs`, `frame_accumulator`), so testing it needs a production change, which this thread does not make.
- DELETE `test_crossbeam_channel_capacity`: checks the channel library. Our latest-frame behaviour is covered by `test_latest_frame_sender_replaces_unread_frame` (capture_loop.rs).
- DELETE `test_shutdown_flag_atomic_ordering`: checks Rust's `AtomicBool` and threads. No behaviour of ours.
- DELETE `test_signal_handler_registration_in_windowmanager`: asserts nothing; it only builds a `WindowManager`, which many `windowing` tests do.

Keep all, per file: src/appimage_env.rs 1 (+4 above); src/cli_commands.rs 2; src/config_start.rs 6; src/driver_feed.rs 18 (+6 above); src/gamestream_feed.rs 1; src/incus_e2e_tests.rs 3; src/incus_feed.rs 8; src/incus_start_tests.rs 6; src/log_setup.rs 1; src/loop_tests.rs 19; src/network_feed.rs 7; src/rdp_e2e_tests.rs 1; src/rdp_feed.rs 3; src/spice_e2e_tests.rs 8; src/spice_feed.rs 2; src/spice_session.rs 11; src/spice_start_tests.rs 6; src/vnc_e2e_tests.rs 11; src/windows_start.rs 1; tests/benchmark_start.rs 2; tests/carry_over.rs 3.

## core_pipeline

### core_pipeline/src/audio.rs
20 tests: keep 14, merge 0, delete 6, owner 0

- DELETE `audio_config_default_is_valid`: `AudioConfig::default()` has no production caller (audio_start.rs:15 builds the config field-by-field from pouncelot-config). No behaviour of ours to cover. ~10 lines.
- DELETE `audio_config_serde_roundtrip`: serde derive never exercised by production (nothing deserializes this struct). No behaviour of ours. ~16 lines.
- DELETE `audio_config_yaml_parse_partial`: same — the YAML parse path is test-only. No behaviour of ours. ~16 lines.
- DELETE `audio_config_per_device_override`: parses YAML into `per_device` and calls `is_enabled()`, which has no production caller. The real per-device gating is covered by `audio_pipeline_add_capture_disabled_device` (this file, kept). ~24 lines.
- DELETE `device_audio_config_defaults`: tests `is_enabled()` on a default config — dead code path. No behaviour of ours. ~8 lines.
- DELETE `device_audio_config_explicit_disable`: same — parses `audio_enabled: false` and calls dead `is_enabled()`. Covered by `audio_pipeline_add_capture_disabled_device` (this file). ~16 lines.

### core_pipeline/src/benchmark.rs
12 tests: keep 5, merge 7, delete 0, owner 0

- MERGE `test_compute_stats_empty`, `test_compute_stats_single_value`, `test_compute_stats_multiple_values`, `test_compute_stats_with_outliers` -> one table test: differ only in input vector and expected min/max/mean/p50/p99; shared `compute_stats` (benchmark.rs:322). Saves ~35 lines.
- MERGE `test_validate_target_pass`, `test_validate_target_fail`, `test_validate_target_boundary` -> one table test: differ only in p99 value and expected bool; shared `validate_target` (benchmark.rs:361). Saves ~25 lines.

### core_pipeline/src/buffer_pool.rs
6 tests: keep 2, merge 3, delete 1, owner 0

- MERGE `test_frame_pool_create_and_acquire`, `test_frame_pool_cycle_all_buffers`, `test_frame_pool_auto_release_on_drop` -> one table test: differ only in capacity (4/3/1) and how many buffers are held; shared `FramePool::acquire`/drop-release wiring (this pins the one-line delegations to `pouncelot_types::BufferPool`, which the pouncelot-types tests cannot). Keep per-step `available_count` asserts so lib.rs's deleted zero-alloc test loses nothing. Saves ~30 lines.
- DELETE `test_default_pool_capacity`: tautology, never checks the value 16. Covered by the merged table above (capacity pass-through). ~5 lines.

### core_pipeline/src/cli_discovery.rs
4 tests: keep 3, merge 0, delete 1, owner 0

- DELETE `test_discover_v4l2_paths`: tests `discover_v4l2_device_paths` (cli_discovery.rs:448), `#[allow(dead_code)]` with no production caller (production uses `enumerate_v4l2_devices`, covered by the other tests). No behaviour of ours. ~8 lines.

### core_pipeline/src/config.rs
12 tests: keep 2, merge 8, delete 2, owner 0

- MERGE `pipeline_config_yaml_parse`, `pipeline_config_yaml_defaults_when_fields_missing` -> one table test: differ only in YAML input (full vs `fps:` only) and expected fields; shared `serde_yaml_ng::from_str` on PipelineConfig. Saves ~12 lines.
- MERGE `pipeline_config_validation_rejects_fps_too_low`, `pipeline_config_validation_rejects_fps_too_high`, `pipeline_config_validation_rejects_buffer_count_zero`, `pipeline_config_validation_rejects_buffer_count_too_high`, `pipeline_config_validation_rejects_latency_too_high`, `pipeline_config_validation_rejects_multiple_errors` -> one table test: differ only in the invalid config and expected error count/field name; shared `PipelineConfig::validate` (pouncelot-config/src/lib.rs:525). Saves ~55 lines.
- DELETE `pipeline_config_custom_values`: field set/get is a compiler guarantee; "valid values pass" is covered by `pipeline_config_default_is_valid` and `pipeline_config_boundary_values_valid` (this file). ~12 lines.
- DELETE `pipeline_config_serde_roundtrip`: derived-trait roundtrip on a plain 3-field struct; the deserialize direction (field names) is covered by the merged YAML test. ~16 lines.

### core_pipeline/src/frame_converter.rs
36 tests: keep 18, merge 10, delete 8, owner 0

- MERGE `test_ensure_frames_no_panic`, `test_ensure_frames_realloc_on_dimension_change`, `test_ensure_frames_realloc_on_format_change`, `test_ensure_frames_reallocation_on_dimension_change` -> one table test: differ only in dimensions/format params; shared converter + `ensure_frames`. Saves ~40 lines.
- MERGE `test_conversion_rejects_too_small_input`, `test_conversion_rejects_zero_dimensions`, `test_rgba_conversion_rejects_too_small_input`, `test_convert_invalid_input_no_panic`, `test_convert_yuyv422_invalid_input_no_panic`, `test_convert_yuv420_to_rgba8_invalid_input` -> one table test: differ only in which convert function (yuv420->rgb24 :237, ->rgba8 :418, yuyv422 :601) and the bad dimensions; all assert Err/no-panic on invalid input. Saves ~50 lines.
- DELETE `test_output_size_rgb24`, `test_output_size_rgba8`, `test_rgba_output_size_1920x1080`, `test_rgba_output_size_1280x720`, `test_rgba_output_size_odd_width`: compute `w*h*channels` locally and compare to hand-written constants; never call a converter. No behaviour of ours (real output sizes are covered by `test_yuv420_to_rgb24_output_content_validated` and `test_pool_split_1080p_correctness`, this file). ~45 lines. (Those two tests convert to RGB24 only; nothing checks RGBA8 output sizes, before or after.)
- DELETE `test_frame_reuse_across_calls_rgb24`: zero assertions. Covered by `test_frames_reused_across_same_size_conversions` (this file), which asserts the alloc counter delta. ~24 lines.
- DELETE `test_benchmark_720p_runs`, `test_benchmark_1080p_runs`: ignored benchmarks that no target runs; without swscale they assert nothing. No behaviour of ours: a timing.

### core_pipeline/src/lib.rs
24 tests: keep 15, merge 2, delete 7, owner 0

- MERGE `test_mock_capture_has_default_fps_latency`, `test_mock_capture_with_pool_has_default_fps_latency` -> one table test: differ only in constructor (`new_mock` vs `new_mock_with_pool`); both assert fps()==0 and latency_target_ms()==0. Saves ~10 lines.
- DELETE `test_pool_zero_alloc_acquire_release`: same acquire/drop behaviour as buffer_pool.rs tests. Covered by the merged acquire table in core_pipeline/src/buffer_pool.rs (keep its per-step `available_count` asserts, 3,2,1,0). ~18 lines.
- DELETE `test_pool_exhaustion_try_acquire`: identical to `test_frame_pool_try_acquire_exhausted` (core_pipeline/src/buffer_pool.rs). ~8 lines.
- DELETE `test_pool_shared_clone`: covered by `test_frame_pool_clone_shares_buffers` (core_pipeline/src/buffer_pool.rs), which asserts the same sharing plus release-on-drop. ~12 lines.
- DELETE `test_default_pool_capacity`: tautology (`FramePool::new(DEFAULT_POOL_CAPACITY).capacity() == DEFAULT_POOL_CAPACITY` never checks the value 16). Covered by the merged table in core_pipeline/src/buffer_pool.rs (capacity pass-through). ~5 lines.
- DELETE `test_from_config_sets_all_values`: builds a config, `let _ = config`, never calls from_config (comment says "Verified by code review"); only checks pool capacity, already covered by `test_pool_backed_mock_capture` (this file). No behaviour of ours. ~20 lines.
- DELETE `test_from_config_boundary_values`: covered by `pipeline_config_boundary_values_valid` (core_pipeline/src/config.rs). ~14 lines.
- DELETE `test_query_device_modes_nonexistent_path_is_error`: covered by `test_query_device_modes_nonexistent_path` (core_pipeline/src/v4l2_capture.rs), which asserts the same plus the NUL-path case. ~6 lines.

### core_pipeline/src/mock_capture.rs
4 tests: keep 2, merge 2, delete 0, owner 0

- MERGE `test_mock_capture_source_frame`, `test_mock_capture_source_different_frames` -> one table test: differ only in frame count/variation expectations; shared MockVideoSource setup. Saves ~12 lines.

### core_pipeline/src/telemetry.rs
13 tests: keep 9, merge 0, delete 4, owner 0

- DELETE `test_validate_target_pass`, `test_validate_target_fail`, `test_validate_target_boundary`: `validate_target` is re-exported from benchmark.rs (:304); covered by the merged table in core_pipeline/src/benchmark.rs (which runs by default). ~30 lines.
- DELETE `test_latency_stats_default`: `LatencyStats` is re-exported from benchmark.rs (:301); covered by `test_latency_stats_default` (core_pipeline/src/benchmark.rs). Fold its extra p50/p95/p99 == 0.0 asserts into the benchmark.rs test when deleting. ~12 lines.

### core_pipeline/src/v4l2_capture.rs
76 tests: keep 12, merge 52, delete 12, owner 0

- MERGE `test_v4l2_fmtdesc_size`, `test_v4l2_frmsizeenum_size`, `test_v4l2_frmivalenum_size`, `test_v4l2_frmsize_discrete_size`, `test_v4l2_frmsize_stepwise_size`, `test_v4l2_fract_size`, `test_v4l2_frameinterval_stepwise_size`, `test_union_size`, `test_v4l2_ext_control_size`, `test_v4l2_ext_controls_size` -> one table test: differ only in type and expected size; all pin the repr(C) kernel-ABI mirrors (v4l2_capture.rs:213-456) against kernel struct sizes. Saves ~70 lines.
- MERGE `test_negotiate_exact_match_nv12_1440p60`, `test_negotiate_fps_tolerance`, `test_negotiate_fallback_resolution`, `test_negotiate_format_priority`, `test_negotiate_mjpeg_fallback`, `test_negotiate_exact_match_nv12_4k30`, `test_negotiate_nv12_4k60_fallback`, `test_negotiate_yuyv_request_preferred_nv12` -> rows of the existing `test_select_best_format_table` (same file): each builds formats + target and asserts pixelformat/(w,h)/(fps) exactly like the table does; drop any that duplicate an existing row. The `negotiate_format` wrapper's error path stays covered by kept `test_negotiate_no_compatible`. Saves ~90 lines.
- MERGE `test_device_aware_priority_macro_silicon_skips_mjpeg`, `test_device_aware_priority_macro_silicon_case_insensitive`, `test_device_aware_priority_other_devices_include_mjpeg`, `test_device_aware_priority_none_uses_default` -> one table test: differ only in device name and expected priority list. Saves ~40 lines.
- MERGE `test_ctrl_class_for_user_brightness`, `test_ctrl_class_for_user_contrast`, `test_ctrl_class_for_user_saturation`, `test_ctrl_class_for_user_hue`, `test_ctrl_class_for_any_user_range`, `test_ctrl_class_for_uvc_power_line`, `test_ctrl_class_for_any_uvc_range`, `test_ctrl_class_unknown_defaults_to_uvc`, `test_ctrl_class_vendor_default_to_uvc`, `test_ctrl_class_boundary_exact_user_base`, `test_ctrl_class_boundary_exact_uvc_base`, `test_ctrl_class_zero_id` -> one table test: differ only in control id and expected class; shared `ctrl_class_for_id`. Saves ~55 lines.
- MERGE `test_classify_raw_buffer_layout_yuyv422`, `test_classify_raw_buffer_layout_nv12`, `test_classify_raw_buffer_layout_too_small`, `test_classify_raw_buffer_layout_1080p_boundaries`, `test_classify_raw_buffer_layout_zero_dimensions` -> one table test: differ only in buffer size and expected layout. Saves ~45 lines.
- MERGE `test_copy_plane_equal_strides`, `test_copy_plane_padded_src_and_dst`, `test_copy_plane_short_source_no_panic`, `test_copy_plane_short_dst_no_panic` -> one table test: differ only in strides/buffer lengths and expected copy result. Saves ~40 lines.
- MERGE `test_expand_nv12_uv_even_height`, `test_expand_nv12_uv_odd_height`, `test_expand_nv12_uv_respects_src_stride`, `test_expand_nv12_uv_truncated_source_no_panic`, `test_expand_nv12_uv_zero_dims_no_panic` -> one table test: differ only in dims/stride and expected UV expansion. Saves ~45 lines.
- MERGE `test_capture_format_kind_from_pixelformat_nv12`, `test_capture_format_kind_from_pixelformat_yuyv`, `test_capture_format_kind_from_pixelformat_mjpeg`, `test_capture_format_kind_unknown` -> one table test: differ only in fourcc and expected kind; shared `CaptureFormatKind::from_pixelformat` (:808). Saves ~25 lines.
- DELETE `test_make_format_converts_kernel_intervals`: tests the test helper `make_format`, not production code. Production `interval_to_fps` covered by `test_interval_to_fps` (this file). ~14 lines.
- DELETE `test_mjpeg_decoder_pixel_format_constant`: asserts ffmpeg library constants (`Pixel::YUV420P == Pixel::YUV420P`, assert_ne vs other variants) — library guarantee; proves nothing about `MjpegDecoder::new`. No behaviour of ours. ~12 lines.
- DELETE `test_extract_plane_logic_correctness`: reimplements the row-copy loop inside the test; never calls production `Self::extract_plane` (v4l2_capture.rs:1491). Tests a copy of production logic. ~60 lines.
- DELETE `test_yuyv422_to_yuv420p_subsampling`: reimplements YUYV->YUV420P subsampling inside the test; never calls production `convert_yuyv422_to_yuv420p` (frame_converter.rs:601). Tests a copy of production logic. ~90 lines.
- DELETE `test_nv12_buffer_layout_1440p`, `test_nv12_buffer_layout_1080p`, `test_nv12_buffer_layout_4k`: compute `w*h` locally and compare to hand-computed constants; never call production code. No behaviour of ours. ~45 lines.
- DELETE `test_yuv420p_plane_sizes_no_padding`, `test_yuv420p_plane_sizes_with_stride_padding`, `test_yuv420p_plane_sizes_1440p_padding`, `test_yuv420p_720p_plane_sizes`, `test_yuv420p_odd_width_stride_handling`: same local-arithmetic pattern; the two "padding" tests assert the test helper `make_mock_yuv420p_frame`'s own buffer size. No behaviour of ours. ~100 lines.

### core_pipeline/tests/integration_test.rs
12 tests: keep 4, merge 0, delete 8, owner 0

- DELETE `test_mock_capture`: covered by `test_mock_capture_flow` (core_pipeline/src/lib.rs), same `new_mock` path with more frames. ~10 lines.
- DELETE `test_real_capture`: println-only, asserts nothing on any branch. No behaviour of ours. ~14 lines.
- DELETE `test_latency_logger_records_timestamps` (telemetry_tests): covered by same-named test in core_pipeline/src/telemetry.rs. ~14 lines.
- DELETE `test_validate_target_pass`, `test_validate_target_fail`, `test_validate_target_boundary` (telemetry_tests): covered by the merged table in core_pipeline/src/benchmark.rs (production fn lives there and runs by default). ~24 lines.
- DELETE `test_write_telemetry_file` (telemetry_tests): tests `LatencyReport::write_to_file` (telemetry.rs:54), which has no production caller. No behaviour of ours. ~16 lines.
- DELETE `test_capture_loop_records_latency` (telemetry_tests): despite the name, records no latency — drives `new_mock(5)` and printlns; covered by `test_mock_capture_flow` (core_pipeline/src/lib.rs). ~12 lines.

Keep all, per file: src/capture_error.rs 1; src/capture_types.rs 7; tests/ffmpeg_error_texts.rs 1.

## device_manager

### device_manager/src/lib.rs
33 tests: keep 20, merge 9, delete 4, owner 0

- MERGE `test_device_effective_path_with_video_node`, `test_device_effective_path_without_video_node` -> one table test: shared DeviceMapping literal setup; only video_node (Some -> "/dev/video0", None -> by_id_path) and the expected path differ. Saves ~8 lines.
- MERGE `test_yaml_save_load_roundtrip`, `test_yaml_save_load_without_video_node` -> one table test: shared register -> save_to_config -> load_from_config -> resolve setup; rows differ in the device registration (two devices with video nodes / one device without) and the expected video_node (Some / None). Keep a row that registers both devices so the multi-device survive case is not lost. Saves ~15 lines.
- MERGE `test_enumerate_devices_no_by_id_dir`, `test_enumerate_devices_returns_valid_mappings` -> one test: both call enumerate_devices() with no setup against the real /dev/v4l/by-id; assertions are complementary (is_ok + every name contains "usb"/"Capture"; every name non-empty + by_id_path starts with "/dev/v4l/by-id/"). Saves ~10 lines.
- MERGE `test_parse_by_id_name_basic`, `test_parse_by_id_name_no_usb_prefix`, `test_parse_by_id_name_no_video_if` -> one table test: (input, expected name) rows, e.g. ("usb-HD_Pro_C920_2011XXXX-video-if00" -> "HD_Pro_C920_2011XXXX"). `test_parse_by_id_name_long_name_truncated` stays separate — it asserts a length bound (<= 64), not equality. Saves ~10 lines.
- DELETE `test_device_state_connected`: (d) asserts nothing — matches! over all three DeviceState variants (device_manager/src/device.rs:7-14) is always true, and the test's own comment admits state depends on the real filesystem. Covered by `test_device_state_by_id_relative_symlink_connected`, `test_device_state_by_id_dangling_symlink_disconnected` and `test_enumerate_devices_in_accepts_index0_rejects_index1` (device_manager/src/lib.rs), which build real symlink layouts and assert the resulting state. ~18 lines.
- DELETE `test_auto_register_all_handles_empty_discovery`: (d) the disjunctive assertion is vacuous where it runs (no /dev/v4l/by-id in CI -> registry.is_empty() is true regardless of auto_register_all) and FAILS on a machine with capture cards (both disjuncts false). No behaviour of ours is lost: the empty-discovery branch it delegates to (enumerate_devices with a missing by-id dir) is covered by the merged `test_enumerate_devices_*` test above. Note for the owner: `auto_register_all` (device_manager/src/registry.rs:190) then has no direct test at all — it had none that worked anyway. ~9 lines.
- DELETE `test_generate_device_name_basic`, `test_generate_device_name_truncates_long_serial`: (c) `generate_device_name` (device_manager/src/discovery.rs:134) has no production caller — workspace-wide grep finds only the definition, the re-export at device_manager/src/lib.rs:42, and these two tests. No behaviour of ours to cover (the function is dead code; its basic assertion also repeats `test_parse_by_id_name_basic` with the identical input and expected output). ~13 lines.

### device_manager/src/monitor.rs
21 tests: keep 13, merge 4, delete 4, owner 0

- MERGE `test_scan_once_no_events_initial`, `test_scan_once_no_false_positives` -> one test: shared registry + with_default_config setup; one scans once and checks last_known_state is Some, the other scans three times and checks all empty. Merged: scan three times, assert empty each time, assert states tracked. Saves ~10 lines.
- MERGE `test_disconnected_devices_initially_empty`, `test_connected_devices_initially_empty` -> one test: shared setup; only the accessor differs (before any scan both lists are empty). Saves ~8 lines.
- DELETE `test_scan_once_detects_state_changes`: (b) never tests detection — it hand-builds a DeviceStateChangeEvent and asserts struct fields plus Display. Covered by `test_device_state_change_event_display` (device_manager/src/monitor.rs, Display), the merged scan-once test above (first scan empty), and `test_presence_reports_initial_state_and_transitions` (device_manager/src/monitor.rs, real fs-driven transitions). ~30 lines.
- DELETE `test_monitor_rapid_start_stop`: (d) asserts nothing — zero assert statements, just five start/stop cycles. Lifecycle covered by `test_monitor_start_stop` and `test_monitor_stop_and_join` (device_manager/src/monitor.rs); the start() self-deadlock regression is covered by `test_start_with_prepopulated_states_does_not_deadlock` (device_manager/src/monitor.rs). ~12 lines.
- DELETE `test_callback_panic_does_not_crash_monitor`: (b) the panicking callback never fires — the initial scan records baselines and no transition occurs, and callbacks only run on changes — so the test asserts exactly what `test_scan_once_no_events_initial` (device_manager/src/monitor.rs) asserts. Note: the catch_unwind safety net (device_manager/src/monitor.rs:396, 449) is not reached by this test and no other test reaches it either; deleting loses nothing that was covered. ~15 lines.
- DELETE `test_monitor_registry_access`: (c) `DeviceMonitor::registry()` (device_manager/src/monitor.rs:147) has no production caller — workspace-wide grep for `.registry()` finds only this test (device_manager/src/monitor.rs:844) and an unrelated wgpu `globals.registry()` (windowing/src/shortcut_inhibit.rs:226). The DeviceRegistry methods it calls are covered by `test_registry_device_names` and `test_registry_register_and_resolve` (device_manager/src/lib.rs). ~13 lines.

### device_manager/src/pickers.rs
10 tests: keep 7, merge 3, delete 0, owner 0

- MERGE `test_default_source_name_no_clash`, `test_default_source_name_one_clash`, `test_default_source_name_two_clashes` -> one table test: rows of (existing list, expected name) -> "Capture", "Capture (2)", "Capture (3)"; shared function and setup. Saves ~10 lines.

Keep all, per file: src/app_paths.rs 6; src/carry_over.rs 10; src/claims.rs 13; src/config.rs 22; src/modes.rs 10; src/private_file.rs 9; src/secret_store.rs 22.

## pouncelot-config

### pouncelot-config/src/lib.rs
65 tests: keep 62, merge 0, delete 2, owner 1

- DELETE `audio_enabled_for_defaults_to_enabled`: (b) same setup and assertion as the first assertion of `audio_enabled_for_per_device_map_used_when_device_level_unset` (pouncelot-config/src/lib.rs): AppConfig::default() plus a device whose audio_enabled is None (ConfigDevice::with_defaults sets None, pouncelot-config/src/lib.rs:380) -> enabled. ~7 lines.
- DELETE `validate_all_accepts_default_hotkeys`: (b) asserts AppConfig::default().validate_all().is_empty() — exactly the first assertion of `validate_all_reports_pipeline_and_audio_errors` (pouncelot-config/src/lib.rs:2410). The name promises hotkey coverage but the assertion is the generic "defaults validate clean". ~4 lines.

Keep all, per file: src/endpoint.rs 3; src/host_check.rs 3; src/rdp_config.rs 2; src/source_caps.rs 1.

## pouncelot-types

### pouncelot-types/src/frame.rs
12 tests: keep 10, merge 0, delete 2, owner 0

- DELETE `test_auto_release_on_drop`: (b) every assertion is repeated by `test_pool_acquire_after_release` (pouncelot-types/src/frame.rs): pool of 1, acquire -> count 0, drop -> count 1 (the latter also re-acquires and checks the id). The block-scope drop here behaves identically to an explicit drop — PoolBuffer's Drop releases either way. ~13 lines.
- DELETE `test_frame_operations_on_pool_buffer`: (d) asserts nothing meaningful — `video.width() == 0 || video.height() == 0` is trivially true for the empty frame the pool hands out, and "as_video() is callable" is a type-level guarantee. Covered by `test_from_video_mutators_work` (pouncelot-types/src/frame.rs), which exercises as_video/as_mut_video with real data. ~11 lines.


## gamestream_client

### gamestream_client/src/host.rs
23 tests: keep 17, merge 6, delete 0, owner 0

- MERGE `parses_paired_serverinfo`, `parses_unpaired_serverinfo`, `parses_running_game` -> one table test: same function `ServerInfo::parse`, same fixture style (UNPAIRED/paired()/running()); rows differ in fixture and expected value. Unpaired/running rows become full-struct expectations so no case is lost. Saves ~10 lines.
- MERGE `parse_session_url_extracts_url`, `parse_session_url_missing_field_is_error`, `parse_session_url_non_200_is_error` -> one table test: same function `parse_session_url`, rows differ only in XML fixture and expected (Ok(url) / MissingSessionUrl / LaunchFailed(404)). Saves ~15 lines.

### gamestream_client/src/http.rs
15 tests: keep 12, merge 3, delete 0, owner 0

- MERGE `pair_https_request_pins_the_unverified_cert`, `pair_https_with_a_different_cert_is_a_pin_mismatch`, `pair_https_without_a_cert_is_an_invalid_pin` -> one table test: same function `send_pair_request` with `use_https: true`; rows differ only in `unverified_cert_pem` (matching cert -> Ok body, other cert -> PinMismatch, None -> InvalidPin) and expected result. One shared TLS server works for all rows (the None row fails before connecting). Saves ~20 lines.

### gamestream_client/src/keymap.rs
10 tests: keep 1, merge 9, delete 0, owner 0

- MERGE `letters_map_to_uppercase_vk`, `digits_map_to_ascii_vk`, `function_keys_map_contiguously`, `arrows_and_navigation`, `modifiers_map_to_vk`, `numpad_maps_to_vk`, `editing_and_misc`, `punctuation_maps_to_vk`, `unmapped_keys_return_none` -> one table test: all nine call the same pure function `vk_for_key` and differ only in the (KeyCode, expected Option<u16>) pairs; one table of rows (including the None rows) covers every case with none lost, and future key additions become one row. Saves ~60 lines and 8 tests.

### gamestream_client/src/session.rs
8 tests: keep 6, merge 0, delete 2, owner 0

- DELETE `test_video_frame_debug`: `VideoFrame` is `#[derive(Debug, Clone)]` (session.rs:46); the test only asserts the derived Debug prints a field name. No behaviour of ours: the format is compiler-generated. ~10 lines.
- DELETE `test_session_event_debug`: same — `SessionEvent` is `#[derive(Debug, Clone)]` (session.rs:59); asserts only that derived Debug contains the variant name. ~7 lines.

### gamestream_client/src/video.rs
6 tests: keep 4, merge 2, delete 0, owner 0

- MERGE `test_decode_h264_fixture`, `test_decode_h265_fixture` -> one table test: identical setup (pool, provider, send fixture, decode loop, dimension/format asserts); rows differ only in fixture bytes, `video_format` and min decoded frames (H.264 row: >=1 + end-of-stream; H.265 row keeps its tolerance of 0 decoded — the comment concedes the fixture may not decode, so the row must not require it). Saves ~35 lines.

Keep all, per file: src/audio.rs 5; src/error.rs 1; src/identity.rs 10; src/input.rs 8; src/pairing.rs 5.

## incus_client

### incus_client/src/tls.rs
11 tests: keep 9, merge 2, delete 0, owner 0

- MERGE `right_files_give_ok_and_the_pin_connects`, `another_certificate_for_the_same_name_is_refused` -> one test: identical setup (folder(&cert) + client_config + loopback handshake), rows differ only in which certificate the server presents (its own pin -> Ok; a different self-signed cert for the same name -> Err). Saves ~8 lines.

### incus_client/tests/console.rs
21 tests: keep 19, merge 0, delete 2, owner 0

- DELETE `a_set_reply_answers_every_request_before_the_routing`: tests FakeIncus::set_reply precedence — test-only infrastructure (grep: nothing in incus_client/src or gamestream_client/src calls it). Covered by `a_failed_console_maps_to_its_fixed_error` (console.rs): its Refused/Protocol rows use empty VM lists, and those only pass if set_reply answers before routing (otherwise the console POST routes to 404 "Instance not found" -> NotFound). ~25 lines.
- DELETE `a_percent_encoded_name_finds_its_instance`: asserts the server finds "my%20vm" (202). Covered by `a_space_in_the_name_and_a_slash_in_the_project_find_the_vm` (console.rs): `server.open_console("a/b", "my vm")` succeeds only if the request went out percent-encoded (asserted on `fake.requests()[0]`) and the server decoded %20/%2F to find the VM. ~20 lines.

Keep all, per file: src/files.rs 5; tests/bridge.rs 16; tests/list.rs 10; tests/no_secrets.rs 1.

## input_forwarder

Keep all, per file: src/protocol.rs 63 (+6 above); src/worker.rs 30 (+1 above).

## moonlight_sys

Keep all, per file: tests/smoke.rs 2.

## rdp_client

### rdp_client/tests/certificate.rs
8 tests: keep 6, merge 2, delete 0, owner 0

- MERGE `an_unknown_certificate_ends_it_before_anything_is_sent`, `a_changed_certificate_ends_it_before_anything_is_sent` -> one table test: same setup (`Server::start(USE_CREDSSP)` + `error_of`) and same code path (connect -> certificate check), differing only in the trusted-certificate input (`None` vs a wrong saved fingerprint) and the expected variant (`UnknownCertificate` vs `CertificateChanged`). Shared: both assert nothing encrypted was sent and the clear-text greeting carries no username. A `(certificate, expected_error)` loop loses no case. Saves ~12 lines.

Keep all, per file: src/arrow.rs 1; src/certificate.rs 2; src/error.rs 3; src/input.rs 7; src/login_log.rs 1; tests/windows.rs 6.

## remote_input

Keep all, per file: src/lib.rs 12.

## spice_client

### spice_client/src/picture.rs
27 tests: keep 23, merge 4, delete 0, owner 0

- MERGE `rect_partly_outside_all_four_sides`, `rect_partly_outside_right_and_bottom` -> one table test: same setup (grid surface of distinct colours, `Picture::new`, one `update` with a rect hanging over edges), only surface size, rect and expected pixels differ. Saves ~25 lines.
- MERGE `rect_wholly_outside`, `rect_negative_size` -> one table test: same setup (`Picture::new(4, 4)`, before-snapshot, 0xFF surface), rects differ (right/below/left/zero-width vs negative width/height), all assert `Ok(false)` and no pixel change. Saves ~20 lines.

### spice_client/src/pointer.rs
12 tests: keep 10, merge 2, delete 0, owner 0

- MERGE `move_and_hide_return_values`, `place_return_values` -> one table test parameterised by method (`move_to` / `place`): identical setup and sequence (no shape -> false, set shape, new position -> true, same position -> false, new position -> true); the hide-specific assertions (hide true then false, move after hide) stay on the `move_to` row. Saves ~10 lines.

### spice_client/src/session.rs
18 tests: keep 16, merge 2, delete 0, owner 0

- MERGE `a_drop_while_connecting_never_calls_on_end`, `a_drop_while_connecting_over_tls_never_calls_on_end` -> one table test: identical bodies (same `silent_listener`, same [0, 1, 5, 50] ms delays, same shared `drop_while_connecting` helper), only the target differs (`target(port)` vs `tls_target(port)`); loop over both target constructors. Saves ~7 lines.

Keep all, per file: src/events.rs 2; src/glib_thread.rs 6; src/input.rs 16; src/pacing.rs 11; src/provider.rs 5; src/screen.rs 10; src/surface.rs 4; src/target.rs 10; tests/login.rs 4; tests/qemu.rs 29.

## vnc_client

### vnc_client/src/screen.rs
12 tests: keep 10, merge 2, delete 0, owner 0

- MERGE `apply_raw_writes_pixels_with_alpha_255`, `first_picture_64x48_matches_server_pixels` -> one table test: both do `ScreenImage::new` + `set_size` + one `apply_raw` of `pattern_pixels` + compare every pixel to `[r, g, b, 255]`. Only the canvas/rect geometry differs (8x8 canvas with a 4x4 rect at (2,3) vs 64x48 full-canvas rect). Shared: setup, `pattern_pixels`, `pixel_at`, alpha-255 expectation. The smaller case keeps its extra "outside the rect stays opaque black" checks as a row flag. Saves ~18 lines.

### vnc_client/tests/fake_server.rs
46 tests: keep 44, merge 2, delete 0, owner 0

- MERGE `resize_announces_new_size`, `extended_resize_announces_new_size` -> one table test: byte-identical setup (64x48 base picture, gated script, wait for the base frame, open the gate, wait for a 32x24 frame); only the wire message differs (`Update::Resize` vs `Update::ExtendedResize`). Table over the two update variants; the merged test should assert the union (32x24 size, len 32*24*4, alpha 255, not eos, no error) so the extended case gets the checks it currently lacks — no lost case. Saves ~35 lines.

Keep all, per file: src/driver.rs 6 (+1 above); tests/qemu.rs 2.

## Review and triage log

The list was reviewed with BMad's `bmad-review` skill. **Verification Gap** lens: Gemini Helium (high). **Adversarial** lens: Qwen (medium). Each finding was checked in the code by the thread's agent.

| # | Lens | Finding | Verdict |
|---|---|---|---|
| 1 | Gap | The `telemetry.rs` tests fill the maps by hand, so deleting two `integration_test.rs` tests leaves `record_with_frame_id` with no real check | Real. Both stay |
| 2 | Gap, Adversarial | The leftover `.tmp` check in the state-file tests can never fail | Real. Noted on the merge; fix it there |
| 3 | Gap | No other test reads the state file after saves with no pause between them | Real. `e2e_rapid_switches_no_corruption` stays |
| 4 | Gap | Nothing else asserts the default Shift+Tab result | Already under "Owner to decide", with the likely bug |
| 5 | Gap | The tests named as cover never convert to RGBA8 | Real. `test_frame_reuse_across_calls_rgba8` stays; wording fixed |
| 6 | Gap | `cli_interface/src/lib.rs` is only partly behind the feature | Real. Wording fixed |
| 7 | Adversarial | Deleting the pacing tests removes the only record of the intended behaviour | Rejected: they describe a copy without the cap; the gap is in `deferred-work.md` |
| 8 | Adversarial | The `card_modes` merge text drops the assertion on the `Ready` contents | Real. Added to the merge |
| 9 | Adversarial | Deleting the `set_reply` test loses the check that a refused console stays closed | Rejected: it checks the state of the fake server, not our code |
| 10 | Adversarial | `auto_register_all` has no caller | Real. Added to the unused code |
| 11 | Adversarial | `VideoCapture::from_config` has no caller | Real. Added to the unused code |
| 12 | Adversarial | The `gamestream_sink` reasons call our own constants "library" ones | Real. Wording fixed |
| 13 | Adversarial | The `feed_menu` merge text does not name the ignored-presence case | Real. Added to the merge |
| 14 | Adversarial | Merge texts do not all say to keep comments, or what to do with a row that does not fit | Real. Rule for part 2 added above |
| 15 | Adversarial | Deleting `status_equality_for_dedup` leaves equality of variants with data untested | Rejected: the equality is derived by the compiler |

Before the lenses, checking Qwen's batch reports had already changed these: `drag_helper_edits_report_change` stays (only test of the "Settings key" binding), the three `test_mouse_coalescing_*` became deletions under "Owner to decide", and a SPICE password test moved there too.

After the lenses, two more merges moved to "Owner to decide" because they touch stuck keys (`release_all_with_clean_state_is_ok`) and passwords (`password_request_hidden_*`).
