---
title: 'T3: welcome page and clipboard out of window.rs'
type: refactor
ticket: ''
created: '2026-12-26'
status: built
baseline_revision: '7b8af64'
route: full
route_source: auto
risk: low
review: thorough
review_source: pinned
lenses_ran: [gemini-helium, qwen]
review_loop_iteration: 0
context:
  - _bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md
  - AGENTS.md
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** `windowing/src/window.rs` (6,069 lines) also holds the welcome-page and clipboard glue (Phase 5 item 7.3, first two parts).

**Approach:** move both into files of their own, with their tests. Success: `window.rs` is shorter, behaviour is unchanged, the same tests exist and pass.

## Boundaries & Constraints

**Always:** INV-1 (no CH9329 configuration), INV-2 (Linux behaves as before), INV-3 (moves and changes never share a commit), INV-4 (nothing blocks the event loop). Order of polls and redraw requests stays. Moved test text is unchanged. Visibility `pub(super)` or `pub(crate)` at most.

**Never:** move pointer or key forwarding; delete a test; `cargo fmt` on whole files; nested module folders; redesign (no sub-structs, no new field visibility).

</frozen-after-approval>

## Code Map

Line numbers are of 7b8af64, all in `windowing/src/window.rs`; find items by name.

- Child modules of `window`, declared at the end of `window.rs` beside `mod tests`: `#[path = "welcome_flow.rs"] mod welcome_flow;` and `#[path = "clipboard_flow.rs"] mod clipboard_flow;`. Each holds one `impl WindowManager` block and sees private fields, so no field changes. Rejected: sibling modules (13 fields and 2 helpers would become crate-wide), adding to `welcome.rs`/`clipboard.rs` (same, and couples page/worker to the window).
- Welcome (to `welcome_flow.rs`): `show_welcome` 700, `welcome_open` 710, `apply_welcome_action` 720, `begin_welcome_save` 740 (stays private), `poll_welcome` 778 (becomes `pub(super)`). `modal_open` sits between them and STAYS. Only new import needed: `use log::{info, warn};` plus `use super::WindowManager;` (bodies use full `crate::...` paths).
- Clipboard (to `clipboard_flow.rs`): the chord block inside `route_panel_key` (1165-1229, from the `// Clipboard chords` comment to just before `let egui_mods`), `clipboard_token` 1261, `apply_copy_commands` 1279, `poll_clipboard` 1293, `clear_chord_memory` ~1340 (stays `pub`). The three middle ones become `pub(super)`. `route_panel_key` stays.
- The block becomes `pub(super) fn route_clipboard_chord(&mut self, pressed: bool, repeat: bool, code: Option<winit::keyboard::KeyCode>, logical: Option<&winit::keyboard::Key>, mods: crate::input::ModifiersState) -> bool`: body verbatim (both `return true` kept), ends with `false`. Call, at the same place: `if self.route_clipboard_chord(pressed, repeat, code, logical, mods) { return true; }`.
- Imports: `window.rs` lines 25-28 keep only `system_backend_factory, ClipboardWorker`; `classify_clipboard_chord, ClipboardChord, ClipboardReply, ClipboardText, ClipboardToken` go to `clipboard_flow.rs`, with `log::{debug, warn}` (adjust to what compiles without warnings).
- Stays in `window.rs`: fields `clipboard`, `welcome`, `welcome_save_rx`, `modal_session`, `consumed_chord_keys`, `focused_egui_id`; `welcome.render` and `focused_egui_id` capture in render; `copy_commands` collection; the `prewarm_copy` in `open_settings_panel`.
- Order that must not change: in `about_to_wait`, `poll_save_result`, `poll_vnc_password_saved`, `poll_welcome` (5504), `poll_clipboard` (5509), `poll_hold_gesture`. In render, `apply_copy_commands` (4403) before `apply_welcome_action` + `request_redraw` (4407). Focus loss calls `clear_chord_memory` (5158). Call sites do not move.
- `scripts/check-source-kinds.sh`: no change (no source crate or `SourceKind` in the new files; run it to confirm).

### Tests (`windowing/src/window_tests.rs`)

New files are children of `window::tests`, declared inside `window_tests.rs` with `#[path = "..."] mod ...;`, so they reach the shared helpers (`set_kvm`, `wm_with_devices`, `wm_with_fake_sink`, `two_source_config`, which stay) with no visibility change. Header: `use super::*;` plus what is needed.

- `clipboard_flow_tests.rs`: `chord_press_owns_its_repeats_and_release`, `shift_delete_cycle_is_swallowed_too`, `a_key_that_went_to_egui_keeps_its_release`, `chord_memory_clears_on_modal_close_and_focus_loss`, `a_chord_press_followed_by_a_modifiers_change_keeps_its_release`, `two_chords_held_at_once_both_keep_their_events`, `token_moves_when_the_source_list_changes_under_the_selection`, `cut_is_consumed_when_the_clipboard_cannot_open`, `paste_arrives_trimmed`, `empty_clipboard_gives_no_paste_event`, `paste_dropped_after_close`, `paste_dropped_after_close_and_reopen`, `paste_dropped_after_focus_change`, `paste_dropped_after_the_selected_source_is_removed`, `copy_and_cut_chords_give_events_and_consume_the_key`, `cut_during_a_blocked_open_is_consumed_and_works_after_it`, `copy_text_output_reaches_the_clipboard_worker`; helpers (and fake types) used only by them: `wm_with_fake_clipboard`, `wm_with_spy_clipboard`, `chord_press`, `wait_cut_ready`, `wait_for_paste`, `poll_for_a_while`, `has_paste_event`.
- `welcome_flow_tests.rs`: `welcome_token_moves_when_the_card_rows_change`, `welcome_save_bumps_the_modal_session`, `welcome_screen_owns_keys_and_skip_closes_it`, `welcome_start_writes_first_config_and_requests_restart`.
- Stay (cover staying code): `no_sources_hint_is_suppressed_while_welcome_is_open`, `sync_top_bar_passes_the_modal_state_to_the_overlay`, `config_changed_on_disk_is_ignored_while_welcome_is_open`, `masked_password_field_copies_nothing` (no window at all), the two fullscreen-key tests.
- Look for other tests whose main subject is a moved function; move them too, or say why not. A test or helper still used by a staying test stays.

## Tasks & Acceptance

One commit per bullet, in this order. Before the first, record the test count (baseline).

**Task A (welcome):**
- [x] A1 commit: new `welcome_flow.rs` with the five methods cut from `window.rs`, verbatim.
- [x] A2 commit: the four welcome tests to `welcome_flow_tests.rs`, verbatim.

**Task B (clipboard code):**
- [x] B1 commit: extract `route_clipboard_chord` in place in `window.rs` (no file change).
- [x] B2 commit: new `clipboard_flow.rs` with it and the four methods, cut verbatim.

**Task C (clipboard tests):**
- [x] C1 commit: tests and helpers to `clipboard_flow_tests.rs`, verbatim.

**Task D (forwarding, added by the owner):**
- [x] D1 commit: `flush_kvm_mouse` to `forward_kvm_key_release` to `forward_flow.rs`, verbatim; tests stay in `window_tests.rs`.

**Then (the thread's own agent):**
- [x] Review, checks, tick the two finished parts of 7.3 in the initiative plan, answer about pointer and key forwarding (below).

**Acceptance Criteria:**
- WHEN the branch is built, the system shall compile with no new warnings, and `windowing` shall list the same number of tests as at 7b8af64, all passing.
- WHEN the moved lines are compared with the removed lines, they shall be the same except `pub(super)`, the chord method's signature, call and final `false`, imports and module declarations.
- WHEN the branch is finished, `make ci-local`, `make check-windows` and `make check-macos` shall pass, and the Mac job of "Build downloads" shall pass (after the push).

## Rules for this thread (T3)

From the planning thread `b1e9c6e4-d160-402c-ba01-b71c6364f9ee`; also follow the initiative plan's "Invariants", "Threads", "Rules for every thread" and "Saving Opus usage".

### How
- Qwen (`delegate_task`, provider `pi`, model `llama-swap/unsloth/Qwen4-35B-A3B-GGUF`, thinking `low`) builds, one task at a time, with exact places. Before EVERY Qwen start check that it is free, in the T3 thread list (all projects, subagents too) and on the server: check the server as in the owner's global instructions. Never cancel another thread's task. Tell Qwen: no sudo, no installs, no push, no research, no whole-file reads. Check the diff and tests after each task.
- Send builds, tests and long diffs to a file; read only the result and the errors.
- At the end a BMad review of the whole branch by Gemini Helium (provider `antigravity`, model `gemini-helium`) and Qwen (`medium`); give both the plan and the commits. Check every finding in the code before acting; say which are rejected and why.
- At the end `make ci-local` (on this computer it needs the image `pouncelot-build-public`; the local `pouncelot-build` is old), `make check-windows` and `make check-macos` pass.
- `check-macos` does not cover `windowing`, and GitHub skips the Mac job on pull requests: after the push run `gh workflow run build.yml -R antpk/pouncelot --ref refactor/split-window -f only=macos`.
- Pointer and key forwarding: do NOT move it. When the two parts are done, write in this file, in at most 20 lines, whether moving it is worth it: which functions, how many lines, what it depends on, the risk. The owner decides after reading that.

### Reports
`t3_thread_send` to thread `b1e9c6e4-d160-402c-ba01-b71c6364f9ee`, mode `queue`, starting with "T3:", a few lines, only:
- at once when stuck, a task fails twice, the plan is wrong, or there is a decision with real risk (do not guess);
- when the work and the review are finished and the owner's OK is needed: `window.rs` lines before and after, findings, and the answer about pointer and key forwarding;
- when merged, with the merge commit.

### Needs the owner's own OK
Pushing (and with it the Mac build), opening the pull request, merging, showing windows on the owner's desktop, and using any real machine or VM. Finish the work and the review first, then ask in this thread. The owner may also answer in the planning thread; it passes on their words, which can be checked by reading that thread. An opinion of the planning thread itself is not permission.

## Implementation Notes

- Commits: A1 `25f68e1`, A2 `a1bcdd1`, B1 `219c19b`, B2 `5a2365d`, C1 `a655809` (Qwen, low thinking). 963 tests in `windowing` before and after; 961 passed, 2 ignored. `window.rs` 6,069 → 5,802 lines.
- Review is the two reviewers this thread's rules name, so `review: thorough` stays.

### Pointer and key forwarding: is moving it worth it?

- What: one block, `flush_kvm_mouse` to `forward_kvm_key_release` (lines 1761-2547), about 790 lines: mouse motion, wheel, buttons, key press/release and the retry queues for releases.
- Depends on: about 20 `WindowManager` fields (input manager, KVM manager and sink, pending queues). Nearly all are used elsewhere too, so it would be a child module like the two new files; no field visibility changes.
- Stays behind: the winit event arms, `handle_keyboard_input` (267 lines, mixed with hotkeys and dialogs), `set_kvm_state` and `flush_release_before_target_change`.
- Result: `window.rs` about 5,000 lines. Its tests (spread through `window_tests.rs`) could stay, or follow in a second step.
- Risk: low as a pure move (compiler and tests check it; stuck keys only threaten if logic changes). Merge risk is higher for 6.2 (Windows system keys) if done after it.
- Advice: worth it as one pure-move task, but a smaller gain than it sounds. Do it before 6.2 or not at all. The owner decides.

## Plan Change Log

- 2026-12-26, owner: forwarding may move too ("yes to all three" in the planning thread). This lifts the "Never" line and "do NOT move it" above; pushing, the pull request, the Mac build and the merge once all pass are approved. The advice below is carried out: task D, `ef2eed4`.
- `scripts/check-source-kinds.sh` did need a change after all: `forward_flow.rs` uses `map_to_video_rect`, which `window.rs` was allowed to.

## Review Triage Log

- low (Helium, Qwen): the two new flow files ended without a newline. Fixed in `8af3132`.
- false (Qwen): `clipboard_flow_tests.rs` lacks a blank line at its end. A file must not end with a blank line; it ends with a newline.
- false (Helium): plan items still open and no risk or advice in the forwarding answer. It read a half-written working copy; both are in the text.

## Verification

2026-12-26, at `a655809`: `make ci-local` (image `pouncelot-build-public`) passed, 2,026 tests, none failed; `make check-windows` and `make check-macos` passed; `scripts/check-source-kinds.sh` passed. `8af3132` only adds two newlines. Then at `ef2eed4` plus the script change: the same checks passed again (2,026 tests, none failed). `window.rs` is 4,996 lines. Helium and Qwen reviewed the move and found nothing: moved text identical, every press still gets its release. Clippy warnings in `forward_flow.rs` moved with the code. Still open: the Mac job of "Build downloads", after the push.

- `make native-check` -- no errors, no new warnings.
- `Xvfb :99 -screen 0 1024x768x24 & env -u WAYLAND_DISPLAY DISPLAY=:99 CARGO_TARGET_DIR=target/host cargo test -p windowing -- --test-threads=1` -- all pass, count unchanged. Never run tests on the owner's desktop: keep `env -u WAYLAND_DISPLAY`; stop the Xvfb afterwards.
- At the end: `make ci-local` (image note above), `make check-windows`, `make check-macos`.
