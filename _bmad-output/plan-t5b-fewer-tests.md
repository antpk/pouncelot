---
title: 'T5b: fewer tests (item 4.6, part 2)'
type: refactor
ticket: ''
created: '2026-12-27'
status: in-review
baseline_revision: 'ce50d52'
route: full
route_source: auto
risk: medium
review: thorough
review_source: pinned
lenses_ran: [adversarial-gemini-helium, verification-gap-gemini-helium, edge-case-hunter-qwen, intent-alignment-gemini-helium]
review_loop_iteration: 0
context:
  - _bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md
  - _bmad-output/initiative-tidy-sound-platforms/test-review.md
  - AGENTS.md
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** About 2,150 test functions, many near-copies or unable to fail, cost upkeep.

**Approach:** Carry out the agreed list in `test-review.md`, including "Owner's decision (2026-12-27)" (owner: "Yes to all"; this is the approval of this plan). Success: the test names before and after differ by exactly that list, minus the entries noted below as kept.

## Boundaries & Constraints

**Always:** Every case and assertion of a merged test stays; each table row has a name shown when it fails; comments move along. The notes inside list entries are followed. A merge that reads worse, or a deletion whose cover does not hold, keeps the test and is noted in Implementation Notes. Only tests and helpers that nothing uses any more change.

**Never:** Production code (the two bugs stay for T5d; code only tests use stays for T6, even if left untested). CH9329 configuration code; in `input_forwarder` only the six listed tests go. No `cargo fmt` over whole files.

</frozen-after-approval>

## Code Map

- `test-review.md` -- per file: which tests merge or delete, why, and what covers them. The section "Owner to decide" says which of its entries are done (merges: all; deletions: the ten named in "Owner's decision").
- `device_manager/src/config.rs` -- receives the seven `test_load_config_*` tests from `cli_interface/src/main.rs`.

## Tasks & Acceptance

**Execution** (one Qwen task per line, at low thinking; commit per crate or large file):

- [x] `core_pipeline/src/v4l2_capture.rs` -- delete the 12 listed tests
- [x] `core_pipeline/src/v4l2_capture.rs` -- the listed merges, first half
- [x] `core_pipeline/src/v4l2_capture.rs` -- the listed merges, second half
- [x] `core_pipeline/src/{frame_converter,config}.rs` -- listed entries
- [x] `core_pipeline/src/{lib,audio,telemetry,cli_discovery}.rs`, `tests/integration_test.rs` -- listed deletions and merge
- [x] `core_pipeline/src/{benchmark,buffer_pool,mock_capture}.rs` -- listed entries
- [x] `windowing/src/window_tests.rs` -- listed merges and the three coalescing deletions
- [x] `windowing/tests/*.rs` -- listed entries
- [x] `windowing/src/{settings_panel,source_editor,remote_editor,spice_editor,sources_list}.rs` -- listed entries
- [x] `windowing/src/{overlay,network_status,renderer,gamestream_sink}.rs` -- listed entries
- [x] `windowing/src/{remote_sink,kvm_manager}.rs` -- protected merges
- [x] `windowing/src/{app_menu,card_modes,clipboard,clipboard_flow_tests}.rs` -- listed entries
- [x] `windowing/src/{cursor_dot,feed_menu,frame_rate_tests,input}.rs` -- listed merges
- [x] `windowing/src/{new_window,video_rect,welcome}.rs` -- listed merges
- [x] `cli_interface/src/main.rs`, `device_manager/src/config.rs` -- move the seven tests; delete the listed ones and their unused helpers
- [x] `cli_interface/src/driver_feed.rs` -- two tables
- [x] `device_manager`, `pouncelot-config`, `pouncelot-types` -- listed entries
- [x] `gamestream_client`, `incus_client`, `rdp_client` -- listed entries
- [x] `spice_client`, `vnc_client`, `input_forwarder` -- listed entries

**Acceptance Criteria:**
- WHEN test names are listed after the work, the difference to the "before" list shall be exactly the agreed list minus the noted entries (telemetry, Windows-only and macOS-only tests checked from the source).
- WHEN a sampled behaviour is broken on purpose, the merged test shall fail and name the row.
- The system shall pass `make ci-local`, `make check-windows` and `make check-macos`.

## Implementation Notes

- Kept, not merged (vnc_client/src/screen.rs): `apply_raw_writes_pixels_with_alpha_255` and `first_picture_64x48_matches_server_pixels`: the table saved no line and read worse.
- Kept, not merged (driver_feed.rs): `none_login_needs_no_credential` and `store_failure_is_not_a_missing_password`: the table came out 10 lines longer and needed a `match` to pick the expected result.
- Kept, not merged, because the table came out longer or needed branches: the three `should_show_*` tests (cursor_dot.rs); `degenerate_geometry_returns_none` and `points_just_outside_return_none` (video_rect.rs); the three `paste_dropped_after_*` tests (clipboard_flow_tests.rs); all six listed in feed_menu.rs (status events, late reachability, probe over the channel).
- Kept, not merged (settings_panel.rs): the four `chooser_adds_*_and_refuses_empty_host` tests: the table needed two closures of long asserts per row and came out longer than the originals.
- Kept, not merged (window_tests.rs): the 8 `open_settings_panel_*` tests of the third entry: the table came out as long as the originals and harder to read (four rows need their own configuration).
- Kept, not merged (window_tests.rs): `hold_right_ctrl_toggles_kvm_after_the_hold_time` / `..._again_toggles_back_to_passive` and `settings_open_pauses_kvm_and_close_restores_it` / `..._with_kvm_off_leaves_kvm_off_on_close`: as tables they needed `if` branches per row, grew longer and read worse (stuck-key guards).
- Kept, not merged: `test_mock_capture_source_frame` and `..._different_frames` (core_pipeline/src/mock_capture.rs): the table needed a loop with a "previous frame" to fit both and read worse.
- Kept, not merged: `test_copy_plane_padded_src_and_dst` (v4l2_capture.rs): checks every cell and padding byte, does not fit the table.
- Name comparison (Linux `--list`, plus test attributes in source for feature-, Windows- and macOS-only tests): nothing disappeared that the list does not name; every listed test still present is noted above or its merged test reuses the name. Test functions in source: 2,151 before, 1,863 after.
- Spot checks: breaking `cycle_feed_index` clamping, `mouse_send_allowed`'s floor, a `vk_for_key` entry, `device_aware_priority`, the auto-repeat guard and the password reset on discard each made the merged test fail and name the row.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**
- `CARGO_TARGET_DIR=target/host cargo test -p <crate> -- --test-threads=1` -- after each task, all pass
- `CARGO_TARGET_DIR=target/host cargo test --workspace -- --list` -- name comparison at the end
