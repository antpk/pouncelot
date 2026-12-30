---
title: 'T12b task G: --picked — a new window takes control of a marked source'
type: feature
ticket: ''
created: '2026-12-29'
status: built
baseline_revision: '335fe7e07a7a2a335bfa2b6bde9cfd18a659ae98'
route: oneshot
route_source: pinned
risk: medium
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context: ['AGENTS.md', '_bmad-output/plan-t12b-auto-control.md']
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Problem:** Choosing "open in new window" in the sources list is a pick, so the new window must take control of the marked source by itself once its picture is there — but start-up in any other way must never do that. Today the child process started by `new_window_command` gets only `--source <name>`, which is indistinguishable from an ordinary start-up, so the auto-control wish (task D) is never armed in the child.

**Approach:** `new_window_command` adds a `--picked` argument next to `--source`. The new process arms the wish (`WindowManager::arm_picked_start`, a new public method) only when `--picked` is present, `--source` was given, and it resolved to exactly that source (not the fallback to the remembered feed). The wish is armed with `had_focus: false` and `feed_seq` 0 so the first picture counts; all other rules (marked + controllable source, 15 s limit, cancels) are unchanged. The settings restart path (`restart_if_requested`) strips `--picked` from the reused process arguments so a restart is never a pick. `--picked` without `--source` does nothing.

</intent-contract>

## Implementation Notes

Oneshot route: the intent is pinned by the dispatch and the frozen contract of `_bmad-output/plan-t12b-auto-control.md` (case table row "Open in new window", Design Note 4). Small, localized change; no subagent investigation needed beyond the reads below.

Investigation findings (2026-12-29, at 335fe7e):

- `crates/windowing/src/window/new_window.rs` — `new_window_command` builds `--source <name>`; `spawn_new_window` is the only caller. `resolve_source(names, source) -> Option<usize>` resolves exact / case-insensitive / 1-based number.
- `crates/cli_interface/src/startup/cli_commands.rs` — `source_flag(args) -> Option<String>`; add `picked_flag(args) -> bool`.
- `crates/cli_interface/src/startup/config_start.rs` — `choose_feed` resolves `--source`; unknown value warns and falls back to the remembered feed (`source_given` stays true). `FeedChoice` carries `source_given`; add `picked`.
- `crates/cli_interface/src/startup/window_start.rs` — `create` calls `wm.set_initial_feed(choice.initial_feed)`, then `set_app_config` (which fills `running_config`, needed by `arm_auto_control`), then `show_welcome()` when first-run. Arm after these so a welcome page at start-up leaves no wish (`arm_auto_control` checks `modal_open()`).
- `crates/windowing/src/window/auto_control.rs` — `arm_auto_control(now)` arms for the active source (checks `kvm_active_state`, `modal_open`, `auto_control`, `can_take_control`); `poll_auto_control` drops the wish when a modal/list/settings/welcome opens, when unfocused (keeps waiting), when the deadline passes, on password; starts on `picture_live && picture_seq >= feed_seq && source_connected && can_control` (+ network Streaming for network sources).
- Start-up cancel audit: `apply_sources` (only on a live source-list change, not start-up), `set_kvm_state` (only on transitions/gestures; `install_kvm` calls `KvmManager::switch_target` directly, not `wm.set_kvm_state`), `set_network_status` (cancels only on PasswordNeeded — correct), `show_welcome` (cancels; arms after it, and `modal_open` blocks arming anyway), `change_feed_state` (not on start-up), `set_focused(false)` (cancels only when `had_focus` — false keeps the wait). `set_feeds`/`set_kvm_manager`/`set_device_names` do not cancel. Nothing on the normal start-up path cancels the wish before the first picture.
- Restart: the only re-exec/spawn with `std::env::args` is `restart_if_requested` in `crates/windowing/src/settings/config_save.rs` (Unix `exec`, else spawn). `log_setup.rs`/`main.rs` only read args. The welcome page's "Save and start" restarts through `restart_now` → `request_restart` → `shutdown::finish` → `restart_if_requested`, so the one filter covers it.

## Plan Change Log

## Review Triage Log

## Verification

**Commands** (in the build image via the dispatch scratchpad script `pc.sh`):
- `cargo test -p windowing --lib -- --test-threads=1` -- expected: all pass, including the new `--picked` tests.
- `cargo test -p cli_interface -- --test-threads=1` -- expected: all pass, including the new `picked_flag` / `choose_feed` tests.
- `cargo check --all --all-targets` -- expected: no new warnings.

## Auto Run Result

Status: built

A new window opened from the sources list (`--source <name> --picked`) arms the auto-control wish for that source once its picture is there; start-up in any other way never does. `arm_picked_start` sets `feed_seq = 0` and `had_focus = false`, so the wish waits for focus and the first picture under all the usual rules (marked + controllable source, 15 s limit, cancels). A welcome page at start-up leaves no wish. The settings restart path strips `--picked` from the reused process arguments, so a restart is never a pick. `--picked` without `--source` does nothing.

Files changed:
- `crates/windowing/src/window/new_window.rs` — `new_window_command` adds `--picked`; table test updated.
- `crates/windowing/src/window/auto_control.rs` — new `pub fn arm_picked_start(&mut self, now: Instant)`.
- `crates/windowing/src/window/window_tests.rs` — three new tests: waits for focus then the first picture; unmarked source arms nothing; welcome open leaves no wish.
- `crates/cli_interface/src/startup/cli_commands.rs` — `picked_flag`; test.
- `crates/cli_interface/src/startup/config_start.rs` — `FeedChoice.picked` (both flags + resolved source); test.
- `crates/cli_interface/src/startup/window_start.rs` — arms the wish when `choice.picked`, after `set_app_config` and the welcome page.
- `crates/windowing/src/settings/config_save.rs` — `restart_args` strips `--picked`; test.

Review: none, no lenses launched (pinned).

Verification: `cargo test -p windowing --lib -- --test-threads=1` 988 passed / 0 failed; `cargo test -p cli_interface -- --test-threads=1` 220 + 2 + 3 passed / 0 failed; `cargo check --all --all-targets` no new warnings. Diff judged against the baseline (202 insertions, 15 deletions, 7 files + plan).

Residual risks: the arm call sits in `window_start::create`, so a future start-up step that opens a modal or cancels the wish after it would drop the pick — the welcome-order test guards the known case. The 15 s deadline starts at window creation, not at first picture; a very slow start (slow capture init) could expire the wish before the first picture — matches the frozen contract (limit is from the pick).

Run 1 (2026-12-29, oneshot, review none):

- Tests first, then code. New/updated tests: `new_window_command_table` (args now carry `--picked`), `test_picked_flag` (cli_commands), `test_picked_needs_both_flags_and_a_resolved_source` (config_start), `restart_args_drop_the_picked_flag` (config_save), and three windowing tests: `a_picked_start_waits_for_focus_then_the_first_picture`, `a_picked_start_of_an_unmarked_source_arms_nothing`, `a_picked_start_with_the_welcome_open_leaves_no_wish`.
- Code: `new_window_command` adds `--picked`; `cli_commands::picked_flag`; `FeedChoice.picked` (only when `--picked` and `--source` resolved, not the fallback); `window_start::create` calls `WindowManager::arm_picked_start(Instant::now())` after `set_app_config`/welcome; `arm_picked_start` sets `feed_seq = 0`, arms via `arm_auto_control`, forces `had_focus = false`; `config_save::restart_args` strips `--picked` and `restart_if_requested` uses it.
- Start-up cancel audit confirmed (see findings above): nothing on the normal path cancels the wish before the first picture; a welcome page at start-up leaves no wish (armed after `show_welcome`, and `arm_auto_control` checks `modal_open`).
- Verification (build image via pc.sh): `cargo test -p windowing --lib -- --test-threads=1` 988 passed, 0 failed; `cargo test -p cli_interface -- --test-threads=1` 220 + 2 + 3 passed, 0 failed; `cargo check --all --all-targets` — no new warnings (the cli_interface warnings are pre-existing: dead `SwitchOutcome::Rejected`, unused `mut` in rdp_feed tests).
