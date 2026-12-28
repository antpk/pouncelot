---
title: 'T6b: source folders for windowing and cli_interface'
type: refactor
ticket: ''
created: '2026-12-28'
status: done
baseline_revision: '5018be2'
route: full
route_source: pinned
risk: low
review: thorough
review_source: pinned
lenses_ran: ['blind-hunter', 'edge-case-hunter', 'verification-gap', 'intent-alignment']
review_loop_iteration: 0
context: ['AGENTS.md', '_bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** `crates/windowing/src` (52 files) and `crates/cli_interface/src` (35 files) are too many files in one place to find anything by folder.

**Approach:** Move the files into folders, exactly one level deep (plan item 2.7). Success: the same 1904 tests (1847 pass, 57 ignored), the same behaviour, every file in a folder except `lib.rs` and `main.rs`.

## Boundaries & Constraints

**Always:** INV-1: no CH9329 configuration change. INV-2: Linux behaves as before. INV-3: moves and behaviour changes never share a commit. `git mv`; one group per commit; every commit builds. `windowing::...` public paths stay the same and no other crate's code changes.

**Never:** New `pub`; renames of types or functions; clean-ups; `cargo fmt`; nested folders; folders in other crates.

</frozen-after-approval>

## Code Map

**Both crates keep a flat module tree.** Each declaration stays where it is (`lib.rs`, `main.rs`, or the file that has it) and gains or changes a `#[path = "<folder>/<file>.rs"]`. So module names, `use` lines, visibility, log targets and test names do not change. No `mod.rs` files.

- Why not real nested modules: in `windowing` the folders `window` and `input` would collide with the modules of the same name, and every `crate::...` path would need a rewrite. `cli_interface` could nest, but one rule for both crates is easier to learn. Easy to change later (owner's choice).
- `#[path]` resolves from the declaring file's folder. So the `#[path]` lines inside `window.rs`, `window_tests.rs` and `frame_rate.rs` need no edit once their files move with them.
- Secrets filter (`log_setup::quiet`, `rdp_client::is_login_target`) matches only third-party targets and is not affected.
- Comment-only path mentions to update: `docs/architecture.md:30`, `crates/windowing/tests/integration_input.rs:153`, `crates/windowing/tests/integration_state.rs:41`.

### File table — windowing (52, verified against `ls`)

| New place | Files |
|---|---|
| `src/` (top) | lib.rs |
| `src/window/` (13) | window.rs, window_tests.rs, forward_flow.rs, clipboard_flow.rs, clipboard_flow_tests.rs, welcome_flow.rs, welcome_flow_tests.rs, welcome.rs, new_window.rs, window_surface.rs, clipboard.rs, state_saver.rs, telemetry.rs |
| `src/settings/` (17) | config.rs, config_save.rs, config_watch.rs, live_apply.rs, settings_panel.rs, settings_sections.rs, sources_list.rs, source_editor.rs, card_modes.rs, vnc_editor.rs, spice_editor.rs, rdp_editor.rs, remote_editor.rs, password_editor.rs, ca_check.rs, certificate_check.rs, incus_picker.rs |
| `src/menus/` (4) | overlay.rs, app_menu.rs, feed_menu.rs, network_status.rs |
| `src/input/` (8) | input.rs, input_sink.rs, gamestream_sink.rs, remote_sink.rs, kvm_gesture.rs, kvm_manager.rs, pc_scancode.rs, vnc_keysym.rs |
| `src/render/` (6) | renderer.rs, cursor_dot.rs, frame_rate.rs, frame_rate_tests.rs, video_rect.rs, trigger_latency.rs |
| `src/platform/` (3) | mac_gl.rs, mac_quit.rs, shortcut_inhibit.rs |

Group rationale: *window* — the window, its event-loop flows (clipboard, KVM forward,
welcome), the welcome screen, new windows, the surface it draws on, persisted session state
and the pipeline-end telemetry it records; *settings* — the settings panel, its sections and
lists, every source editor and the config types/save/watch/live-apply; *menus* — the on-screen
overlay that carries the top bar, drop-down lists, status line and OSD; *input* — winit input
handling and every `InputSink` (local, GameStream, remote), KVM gestures/manager, key maps;
*render* — drawing the picture, the pointer dot, the frame-rate display, video geometry,
input-to-photon latency; *platform* — OS glue: the macOS GL fallback, the macOS Quit menu,
compositor shortcut inhibition.

### File table — cli_interface (35, verified against `ls`)

| New place | Files |
|---|---|
| `src/` (top) | main.rs |
| `src/startup/` (14) | appimage_env.rs *(linux)*, windows_start.rs *(windows)*, mac_start.rs *(macos)*, audio_start.rs *(audio)*, cli_commands.rs, config_start.rs, window_start.rs, monitor_start.rs, capture_start.rs, stdin_commands.rs, stop_signals.rs *(unix)*, telemetry_start.rs *(telemetry)*, log_setup.rs, shutdown.rs |
| `src/feeds/` (12) | capture_loop.rs, source_driver.rs, drivers.rs, driver_feed.rs, network_feed.rs, gamestream_feed.rs, vnc_feed.rs, spice_feed.rs, rdp_feed.rs, incus_feed.rs, incus_wait.rs, spice_session.rs |
| `src/tests/` (8) | test_support.rs, loop_tests.rs, vnc_e2e_tests.rs, rdp_e2e_tests.rs, spice_start_tests.rs, spice_e2e_tests.rs, incus_start_tests.rs *(unix)*, incus_e2e_tests.rs *(unix)* |

`startup` = the ordered start-up steps `main()` calls plus logging and shutdown; `feeds` = the
capture loop and everything that feeds it (drivers, one file per network source); `tests` =
the unit/e2e test files (all were `#[cfg(test)]` in `main.rs`).

## Tasks & Acceptance

**Execution** (one commit each; a task lands with its `scripts/check-source-kinds.sh` path edits so that `scripts/check-source-kinds.sh` passes in every commit):
- [x] W1 `crates/windowing/src/input/` -- move 8 files; `#[path]` in `lib.rs`; script: `gamestream_sink`, `vnc_keysym`
- [x] W2 `crates/windowing/src/render/` -- move 6 files; `#[path]` in `lib.rs` (5; `frame_rate_tests.rs` moves with `frame_rate.rs`)
- [x] W3 `crates/windowing/src/menus/` -- move 4 files; `#[path]` in `lib.rs`
- [x] W4 `crates/windowing/src/platform/` -- move 3 files; `#[path]` in `lib.rs` (keep the `cfg` lines)
- [x] W5 `crates/windowing/src/settings/` -- move 17 files; `#[path]` in `lib.rs`; script: `settings_panel`, `source_editor`, `sources_list`, `certificate_check`, `incus_picker`, `remote_editor`
- [x] W6 `crates/windowing/src/window/` -- move 13 files; `#[path]` in `lib.rs`; `welcome.rs` `include_bytes!` gets one more `../`
- [x] C1 `crates/cli_interface/src/tests/` -- move 8 files; `#[path]` in `main.rs`; one more `../` in the `#[path]` lines of `incus_start_tests.rs` and `spice_e2e_tests.rs`; script
- [x] C2 `crates/cli_interface/src/feeds/` -- move 12 files; `#[path]` in `main.rs`; script
- [x] C3 `crates/cli_interface/src/startup/` -- move 14 files; `#[path]` in `main.rs` (the two `app_start` lines become `startup/windows_start.rs` and `startup/mac_start.rs`); script
- [x] G `scripts/check-source-kinds.sh` -- fail when a listed folder or file does not exist (own commit)
- [x] D `AGENTS.md`, `docs/`, the comments above, item 2.7 ticked in the initiative plan

**Acceptance Criteria:**
- WHEN the tests are listed, the system shall show the same test names per test program as before (1904).
- WHEN `make ci-local` (image `pouncelot-build-public`), `make check-windows`, `make check-macos` and `scripts/check-source-kinds.sh` run, they shall pass.
- WHEN a line that breaks the source-kind rule is planted in a moved file, `scripts/check-source-kinds.sh` shall fail.
- WHEN `git diff -M 5018be2` is read, the system shall show only renames, `#[path]` and include path edits, the script, docs and plans.
- WHEN an RDP or tungstenite login line is logged below Info, the logger shall drop it (existing tests).

## Implementation Notes

- Checkpoint 1: no human was available. The planning thread told this row to run through to a pull request; the plan was approved on that basis.
- Draft by Qwen (medium); changed by the row's agent from real nested modules in `cli_interface` to the flat tree.
- `check-source-kinds.sh`: git pathspec `*` also matches `/`, so the search still reaches the folders.
- W1 to C3 were built by Qwen (low) with `bmad-build-auto`, one task plan each (`plan-t6b-task-*.md`). G and D were small single-file edits, made by the row's agent.

## Plan Change Log

## Review Triage Log

Pass 1, diff `5018be2..b47018f` with renames detected, plan files left out. Lenses: adversarial (`bmad-review/references/lens-adversarial.md`, in the place of blind-hunter) by Qwen (medium) and by Gemini Helium; edge cases, verification gaps and intent alignment by Gemini Helium. Q = Qwen, H = Helium adversarial, E = edge cases, V = verification gaps.

Counts: high 0, medium 0, low 16, false 7, maybe-false 0. No intent gap, no bad plan, no loopback.

| Finding | Verdict | Route | Evidence or action |
|---|---|---|---|
| E1 search paths had `src//*.rs` | low | patch | Trailing slash dropped. |
| Q1, H4 nothing proves the search matches a file | low | patch | The script now fails when a search pattern matches no file, and says that `*` also matches `/`. Shown with a made-up crate name. |
| H5 `driver_feed.rs` comment names the old place | low | patch | Comment updated. |
| H10, Q8 log names not recorded at item 2.7 | low | patch | One sentence added to the initiative plan. |
| H11, Q6 `AGENTS.md` rule vague about where to declare | low | patch | The rule is part of this task's own intent, so it was fixed here and not deferred. |
| H12 architecture tree shows no folders | low | patch | Folders named for both crates. |
| Q2 a failing `grep -vE` passes | low | defer | Older than this change; in `deferred-work.md`. |
| H3 allow entries that are no longer used | low | defer | Older than this change. |
| Q11 `tests/` folders not searched | low | defer | Older than this change. |
| Q4, H1, E5 `*_feed.rs` allows more names than `[a-z]+_feed.rs` | low | reject | Only a new file with `_` or a digit in its first part; it would be a feed all the same. |
| Q9, E2 only the first missing path is named | low | reject | The next run names the next one. |
| V1 no automatic test for the script's failure paths | low | reject | Needs a new test harness; checked by hand (planted lines, missing file, empty search). |
| Q10 folder `input` has a module of the same name | low | reject | The `#[path]` line is right above the declaration; a wrong one does not build. |
| Q12 older planning files name old paths | low | reject | Records of their time; not rewritten. |
| H9 `capture_loop` sits between start-up lines in `main.rs` | low | reject | Lines did not move; reordering is a clean-up. |
| H13 no check enforces the folder rule | low | reject | New machinery for a style rule. |
| Q3 only `.` is escaped | false | reject | Every listed path is fixed text without other pattern characters. |
| E3 same, metacharacters | false | reject | As above. |
| E4 `allow` with no paths | false | reject | Every call passes fixed paths. |
| H2 a deleted file under a glob is not noticed | false | reject | Nothing stale is left: the pattern holds only files that exist. |
| H6 `include_bytes!` depth is fragile | false | reject | A wrong path stops the build. |
| H7, H8 gated files and test hooks may not be compiled | false | reject | `--all-features` clippy and tests and `check-windows` pass; the macOS-only paths were checked to exist and the GitHub Mac build compiles them. |
| Q5, intent audit | false | reject | No defect named: plan files are the build's own account, and the audit only describes (folders only, flat module tree). |

## Verification

Result 2026-12-28, on the finished tree: `ci-local` in `pouncelot-build-public` passes (1847 passed, 0 failed, 57 ignored; the same per-program totals and clippy warning counts as before); the same 1904 test names (three doc-test names hold the new file path); `check-windows`, `check-macos` and `scripts/check-source-kinds.sh` pass. `check-macos` compiles four library crates only, so the macOS-only files are left to the Mac build on GitHub.

**Commands:**
- `make ci-local` with the image name replaced by `pouncelot-build-public` -- expected: passes, 1847 passed, 57 ignored
- `cargo test --locked --all -- --list` in that image -- expected: same names per test program
- `make check-windows`, `make check-macos`, `scripts/check-source-kinds.sh` -- expected: pass
- "Build downloads" with `only=macos` after the push -- expected: passes (`check-macos` does not cover `windowing`)
