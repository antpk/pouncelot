---
title: 'T12b: take control automatically when a source is picked'
type: feature
ticket: ''
created: '2026-12-29'
status: done
baseline_revision: '5f3540fe76df25e568c9ba029b95b802b18a9e8a'
route: full
route_source: auto
risk: high
review: full
review_source: pinned
lenses_ran: ['adversarial', 'edge-case', 'verification-gap']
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


Added by the owner on 2026-12-29 (items 6.7 and 6.8):

| Scenario | Input / State | Expected |
|---|---|---|
| 6.7 Countdown ends | network source or card, attempt starts | "Connecting…", never "in 1s" during the attempt |
| 6.7 Attempt fails | retry wait follows | the countdown returns for the new wait |
| 6.7 Clear message | wrong password and the like | stays visible, not hidden by "Connecting…" |
| 6.7 Control after a loss | T12's 5 s rule | unchanged |
| 6.8 Click outside an open list | left, right or middle | list closes; press and release are used up: not sent, no drag, no hold |
| 6.8 Click on the bar | list open | its button acts at once; the opener closes the list, the other switches |
| 6.8 Inside the panel without a row, drag out, wheel | list open | list stays |
| 6.8 Settings and questions | click outside | unchanged |
| 6.8 with 6.6 | list closed by a click outside | not a pick: control does not start |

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
- [x] B. `device_manager/src/auto_control.rs` (new), `config_save.rs` -- change one source's line under a file lock, verified; `run_save` takes the same lock.
- [x] C. `capture_loop.rs`, `window.rs` -- `IncomingFrame.switch_seq`: the newest switch the capture thread has carried out.
- [x] D. `window/auto_control.rs` (new), `window.rs` -- the wish: armed by `WindowCommand::PickFeed`, cancelled and fulfilled as in the table.
- [x] E. `feed_menu.rs`, `window.rs` -- row button, key C on the selected row, pinned hint.
- [x] F. `window.rs`, `window/auto_control_save.rs` (new) -- the toggle applies in memory at once and is saved by one writer thread.
- [x] G. `new_window.rs`, `cli_commands.rs`/`window_start.rs`, `config_save.rs` -- `--picked`; dropped on restart.
- [x] H. `source_editor.rs`, snapshot tests -- switch "Take control when I pick this source".
- [x] I. `README.md`, `docs/configuration.md`.
- [x] J. `capture_loop.rs` and drivers -- item 6.7, own commit.
- [x] K. `feed_menu.rs`, `window.rs` -- item 6.8, own commit.

**Acceptance Criteria:**
- WHEN the user picks a marked, controllable source, the system shall turn control on only after a live picture of that source arrived and it accepts input, within 15 s.
- WHILE control is on by this way, the bar shall show it and how to stop it, as after a hold.

## Implementation Notes

- A built (4bf17ca). Later tasks write their own `plan-t12b-task-*.md`.

Run 1 (2026-12-29, oneshot, task A only, review none):

- `crates/pouncelot-config/src/lib.rs`: `ConfigDevice.auto_control: bool` with `#[serde(default, skip_serializing_if = "std::ops::Not::not")]`, `false` in `with_defaults`. Three serde tests added (absent -> false, false not written, true round-trips).
- `crates/pouncelot-config/src/source_caps.rs`: `ConfigDevice::can_take_control()` — false without `kvm.enabled`; for `InputRoute::Serial` also a non-empty `serial_port`; true otherwise. Mirrors `build_target` (kvm_manager.rs:542), which was not changed. Table test covers capture card, GameStream, VNC, SPICE, RDP with and without KVM.
- `crates/windowing/src/settings/live_apply.rs`: `merge_live_with` copies `auto_control` in the per-device branch (the live branch takes the new list wholesale, keeping the new value); `same_pipeline_config` ignores it. Test: an only-`auto_control` change gives no restart reason, no `active_reconfigured`, and the merged config carries the new value — with live sources on and off.
- Mechanical struct-literal fixes for the new field (test code only): `crates/device_manager/src/registry.rs:49`, `crates/windowing/src/input/kvm_manager.rs:1095` (test module), `crates/windowing/src/window/window_tests.rs` (4 literals), `crates/pouncelot-config/src/source_caps.rs` test literal; `every_device_field_is_classified` extended.
- Verification (in the build image via the dispatch scratchpad script): `cargo test -p pouncelot-config` 78 passed; `cargo test -p windowing --lib live_apply -- --test-threads=1` 89 passed; `cargo check --all --all-targets` clean (only pre-existing warnings).

Residual risks: tasks B–I are not implemented; the behaviour (wish, UI, save path) does not exist yet, so the field is inert. The matrix rows about picks, cancels and the list button belong to tasks B–I and are untested here; the only matrix row in this run's scope ("Toggle in list ... applies without restart") is covered by `auto_control_only_change_needs_no_restart`.

## Plan Change Log

## Review Triage Log

Helium (`gemini-helium`), three lenses over `origin/main...HEAD`. A = adversarial, E = edge cases, V = verification gaps. Fixes are in d85437c, written by the orchestrating agent.

| Finding | Verdict | Evidence and route |
|---|---|---|
| A1, E2: a failed switch's number lands on a card that returns by itself | medium, patch | `pending_switch` outlived the failed open; cleared there and on a new list, and a capture problem now ends the wish |
| A2: the setting switched off from outside does not end the wish | medium, patch | `apply_saved_config` cancels |
| A7, V2: pairing, certificate and login questions do not end the wish | medium, patch | `needs_the_user` |
| A9: a rejected restart of the shown source leaves the wish | low, patch | `on_switch_rejected` cancels |
| V1: a plain switch to the shown source leaves the wish | low, patch | `switch_feed` cancels; `pick_feed` arms after it |
| E7: turning off a quoted or spaced key is reported as saved | medium, patch | the unchanged text is verified too |
| V3, V4, V5: thin tests (switch beside a new list, key on the dash line, held button) | low, patch | tests added or tightened |
| A5, A6: releases of the picking key or Alt+Tab reach the source | false | every sink drops a release of a key it never pressed (`remote_sink.rs`, `gamestream_sink.rs` `key_up`; the CH9329 sink only releases all) |
| E4: repeats of the held picking key are forwarded | false | `handle_keyboard_input` returns on `event.repeat` |
| A3: a re-pick trusts the live picture | false | intended (Design Note 5); a stopped picture does not count |
| A8: a late `Streaming` of the old source opens the gate | false | a frame of the new switch is still required, and only the new source sends it |
| A10: side buttons do not close a list | false | 6.8 names left, right and middle |
| A11, E12: two sources with one name | false | config validation requires unique names |
| E5, E6: hold and swallow flags after a used-up press or focus loss | false | the consumed button is never told to the gesture; a fresh press clears the flag |
| A4, E1: a switch folded into a full channel loses its number | low, reject | control does not start (safe side); needs a new command field |
| E3: a press held on the bar when the pick arrives | low, reject | the press itself already ran before the wish exists; no input reaches the source |
| A12, E8-E11, E13-E15: odd YAML layouts, dead writer thread, missing fingerprint, save without lock | low, reject | each fails safe or cannot happen in everyday use (release builds abort on panic) |
| V6: `window_event` wiring has no test | low, reject | winit events cannot be built; checked by reading |

Qwen (medium), on the fixed branch including d85437c: control cannot start without a pick, nothing typed here reaches the other computer, and no part of the fix is wrong.

| Finding | Verdict | Evidence and route |
|---|---|---|
| R1: a question status of the old source, already queued when a new pick is processed, ends the new wish | low, reject | control stays off (safe side); closing it needs a source tag on every status |

After the review: 645274f, a test-only fix asked for by the planning thread. `loop_tests::the_limit_follows_the_active_source` failed once in CI on `main`: a late test thread can time two gaps of 196 ms instead of three, under the old 400 ms bound. The bound is 250 ms now; no fault in the limiter.

Verification of the final branch (2026-12-30): the `ci-local` commands (2,294 passed, 0 failed, 59 ignored), `check-windows`, `check-macos`, `scripts/check-source-kinds.sh` and `cargo check -p cli_interface --no-default-features` passed; the window tests and the new tests in `device_manager` and `cli_interface` passed 30 times in a row. Not tried on a real computer.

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
