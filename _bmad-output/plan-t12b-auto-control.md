---
title: 'T12b: take control automatically when a source is picked'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: '5f3540fe76df25e568c9ba029b95b802b18a9e8a'
route: oneshot
route_source: auto
risk: high
review: none
review_source: pinned
lenses_ran: []
followup_review_recommended: false
review_loop_iteration: 0
context: ['AGENTS.md', '_bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** After picking a source the user must still take control by hand. The owner asked: "when im selecting a source, i'd like to indicate that it should auto connect the controls. i was thinking we have a toggle next to open in new window".

**Approach:** A per-source setting, off by default, switched by a button in the sources list, a key, or the source's settings. When the user picks such a source, control starts by itself once the picture is there and the source accepts input.

**Success signal:** tests show control starts after click, Enter, number key and new window on a marked source, and never after start-up, a source coming back, cycling, or anything that cancels it.

## Boundaries & Constraints

**Always:** Only a pick by the user starts it. Opening a list or the settings, or losing focus before control starts, cancels it; so does picking another source. Stopping control keeps it off until the source is picked again. A password, certificate or pairing question blocks it. No key or button stays stuck, and nothing typed for this computer reaches the other one. A config without the field behaves as before. With the button off, behaviour is unchanged. Nothing slow on the event loop. Linux, Windows, macOS.

**Never:** CH9329 code or device configuration; new packages; a change to T12's rule for a lost connection; a button on a watch-only source.

## I/O & Edge-Case Matrix

| Scenario | Input / State | Expected |
|---|---|---|
| Pick marked source | click / Enter / number key | control on once a picture of that source is there and it accepts input |
| Open in new window | marked source | the child takes control the same way, once it has focus |
| Start-up | normal start or `--source` without `--picked`, restart from settings | never |
| Source comes back / reconnects / card returns | no pick | never (T12's 5 s rule unchanged) |
| Cycling, stdin `feed N`, config change, rejected switch | not a pick | never; a pending wish ends |
| Cancel before start | any key, mouse press or wheel in the window; focus lost; list, settings, welcome open; another source; password needed; 15 s pass | control stays off, silently |
| Source never accepts input | view-only, no input channel | stays off, no error |
| Pick the source already showing | control off | control starts at once if the picture is live; a dead session reconnects first |
| User stops control | then nothing else | stays off; picking again starts it |
| Picking key or button still held | at start | nothing is sent for it; no repeat is forwarded |
| Watch-only source | list and settings | no button, key does nothing, no switch |
| Toggle in list | other settings, comments, another window | only that one line of `config.yaml` changes; applies without restart |
| Toggle cannot be saved | read-only file, unusual layout | mark goes back, a notice says it was not saved |

</frozen-after-approval>

## Code Map

- `crates/pouncelot-config/src/lib.rs` -- `ConfigDevice` (~272), `with_defaults`; `source_caps.rs` `caps()`.
- `crates/windowing/src/input/kvm_manager.rs:542` -- `build_target`: what makes a source controllable. Mirror it; do not change it.
- `crates/windowing/src/settings/live_apply.rs` -- `merge_live_with` (232), `same_pipeline_config` (529).
- `crates/device_manager/src/config.rs` -- `save_config`, private `write_verified` (backup, atomic, reload), `fingerprint`.
- `crates/windowing/src/settings/config_save.rs` -- `run_save` (worker thread), `restart_if_requested`.
- `crates/windowing/src/window/window.rs` -- `set_focused`, `pick_list_row`, `pick_new_window_row`, `open_settings_panel`, `set_network_status`, `can_control`, `source_connected`, `change_feed_state`, `switch_feed`, `send_capture_command`, `handle_frame`, `on_switch_rejected`, `apply_sources`, `poll_control_connection`, `handle_keyboard_input`, `IncomingFrame`.
- `crates/cli_interface/src/feeds/capture_loop.rs` -- frame send (~1803), `switch_capture_for_feed`, the `switches` loop (~1612).
- `crates/windowing/src/menus/feed_menu.rs` -- `route_key`, `new_window_button_rect`, `render_list`, `ListClick`.
- `crates/windowing/src/window/new_window.rs`; `crates/cli_interface/src/startup/{cli_commands,config_start,window_start}.rs`.
- `crates/windowing/src/settings/source_editor.rs` and `settings_snapshot_tests.rs`.

## Tasks & Acceptance

Each task: failing test first, then code.

- [x] A. `pouncelot-config`, `live_apply.rs` -- field `auto_control: bool` (default false, not written when false), `ConfigDevice::can_take_control()`, live apply without restart.
- [ ] B. `device_manager/src/auto_control.rs` (new), `config_save.rs` -- change one source's line under a file lock, verified; `run_save` takes the same lock.
- [ ] C. `capture_loop.rs`, `window.rs` -- `IncomingFrame.switch_seq`: the newest switch the capture thread has carried out.
- [ ] D. `window/auto_control.rs` (new), `window.rs` -- the wish: armed by `WindowCommand::PickFeed`, cancelled and fulfilled as in the table.
- [ ] E. `feed_menu.rs`, `window.rs` -- row button, key C on the selected row, pinned hint.
- [ ] F. `window.rs`, `window/auto_control_save.rs` (new) -- the toggle applies in memory at once and is saved by one writer thread.
- [ ] G. `new_window.rs`, `cli_commands.rs`/`window_start.rs`, `config_save.rs` -- `--picked`; dropped on restart.
- [ ] H. `source_editor.rs`, snapshot tests -- switch "Take control when I pick this source".
- [ ] I. `README.md`, `docs/configuration.md`.

**Acceptance Criteria:**
- WHEN the user picks a marked, controllable source, the system shall turn control on only after a live picture of that source arrived and it accepts input, within 15 s.
- WHILE control is on by this way, the bar shall show it and how to stop it, as after a hold.

## Implementation Notes

Run 1 (2026-12-29, oneshot, task A only, review none):

- `crates/pouncelot-config/src/lib.rs`: `ConfigDevice.auto_control: bool` with `#[serde(default, skip_serializing_if = "std::ops::Not::not")]`, `false` in `with_defaults`. Three serde tests added (absent -> false, false not written, true round-trips).
- `crates/pouncelot-config/src/source_caps.rs`: `ConfigDevice::can_take_control()` — false without `kvm.enabled`; for `InputRoute::Serial` also a non-empty `serial_port`; true otherwise. Mirrors `build_target` (kvm_manager.rs:542), which was not changed. Table test covers capture card, GameStream, VNC, SPICE, RDP with and without KVM.
- `crates/windowing/src/settings/live_apply.rs`: `merge_live_with` copies `auto_control` in the per-device branch (the live branch takes the new list wholesale, keeping the new value); `same_pipeline_config` ignores it. Test: an only-`auto_control` change gives no restart reason, no `active_reconfigured`, and the merged config carries the new value — with live sources on and off.
- Mechanical struct-literal fixes for the new field (test code only): `crates/device_manager/src/registry.rs:49`, `crates/windowing/src/input/kvm_manager.rs:1095` (test module), `crates/windowing/src/window/window_tests.rs` (4 literals), `crates/pouncelot-config/src/source_caps.rs` test literal; `every_device_field_is_classified` extended.
- Verification (in the build image via the dispatch scratchpad script): `cargo test -p pouncelot-config` 78 passed; `cargo test -p windowing --lib live_apply -- --test-threads=1` 89 passed; `cargo check --all --all-targets` clean (only pre-existing warnings).

Residual risks: tasks B–I are not implemented; the behaviour (wish, UI, save path) does not exist yet, so the field is inert. The matrix rows about picks, cancels and the list button belong to tasks B–I and are untested here; the only matrix row in this run's scope ("Toggle in list ... applies without restart") is covered by `auto_control_only_change_needs_no_restart`.

## Plan Change Log

## Review Triage Log

## Design Notes

1. **Stored in `config.yaml`** as `auto_control: true` on the source, so settings page and list share one truth and renames carry it. The settings save rewrites the whole file and drops comments, so the list button does not use it: it edits only that line of the file on disk, under `config.yaml.lock`, then checks that the parsed result differs from the parsed old file in exactly this field, else writes nothing. It records the new fingerprint as "known" only if the old one was known, so an outside edit still reaches the watcher.
2. **Controllable from settings:** `kvm.enabled`, and for a capture card also a non-empty `serial_port`. At run time `can_control()` still decides.
3. **Limit 15 s:** enough for a network login or a GameStream app start; short enough not to surprise. Any press in the window ends the wish; mouse movement does not.
4. **New window:** the child gets `--picked`. The wish waits while the window has not had focus yet; losing focus after having it cancels.
5. **Picture of the right source:** frames carry the switch number. A pick of another source needs a frame at or after that switch; a pick of the shown source accepts the picture already there, unless it is marked stopped. A network source must also report Streaming.
6. **Held keys:** repeats are already dropped, and control starts with an empty button mask. A later release of the picking key is harmless.
7. **Not picks:** Tab/Shift+Tab (the next Tab would go to the other computer mid-cycle) and stdin `feed N` (a script, not the user). The owner named click, Enter, number key, new window.

## Verification

**Commands** (in the `pouncelot-build-t8` image):
- the `ci-local` commands -- all pass
- `check-windows`, `check-macos`, `scripts/check-source-kinds.sh`, build without `audio` -- pass
- new tests 30 times in a row -- all pass
- snapshot tests with `OVERLAY_SNAPSHOT_DIR` -- pictures: button off, on, narrow window

## Auto Run Result

Status: built

Summary: task A only — the per-source setting "take control automatically when I pick this source" (`auto_control`), its config-only controllability check (`can_take_control`), and live apply without restart. No behaviour yet (tasks B–I).

Files changed:
- `crates/pouncelot-config/src/lib.rs` — `ConfigDevice.auto_control` field (default false, skipped when false), `with_defaults`, 3 serde tests.
- `crates/pouncelot-config/src/source_caps.rs` — `can_take_control()` mirroring `build_target`; table test for all five source kinds with and without KVM.
- `crates/windowing/src/settings/live_apply.rs` — `merge_live_with` copies `auto_control` live; `same_pipeline_config` ignores it; test for the only-`auto_control` change on both paths; exhaustive-field guard extended.
- `crates/device_manager/src/registry.rs`, `crates/windowing/src/input/kvm_manager.rs` (test module), `crates/windowing/src/window/window_tests.rs` — mechanical `auto_control: false` in struct literals.

Review: none, no lenses launched (pinned by the invocation).

Verification (build image): `cargo test -p pouncelot-config` — 78 passed, 0 failed; `cargo test -p windowing --lib live_apply -- --test-threads=1` — 89 passed, 0 failed; `cargo check --all --all-targets` — finished clean (only pre-existing warnings). The plan's full Verification section (ci-local, check-windows/macos, snapshots, 30x repeats) applies to the whole feature and was not run: only task A was in scope.

Residual risks: the field is inert until tasks B–I land; matrix rows about picks, cancels, the list button and saving are untested (they belong to tasks B–I).
