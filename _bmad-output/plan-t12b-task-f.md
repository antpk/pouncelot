---
title: 'T12b task F: save the auto-control toggle to config.yaml'
type: feature
ticket: ''
created: '2026-12-29'
status: complete
baseline_revision: '04b20b9'
route: oneshot
route_source: invocation
risk: medium
review: none
review_source: invocation
lenses_ran: []
review_loop_iteration: 0
context: ['AGENTS.md', '_bmad-output/plan-t12b-auto-control.md', 'crates/windowing/src/window/auto_control.rs', 'crates/device_manager/src/auto_control.rs', 'crates/windowing/src/settings/config_watch.rs']
---

# Plan: T12b task F — the toggle applies in memory at once and is saved by one writer thread

## Intent

`WindowManager::toggle_auto_control` (task E) flips `auto_control` in
`running_config` and `full_config` only. Task F persists the flip to
`config.yaml` through one writer thread so two quick toggles land in order,
the event loop never does disk I/O, and a toggle just before quitting is
still written (the thread is joined on drop). A failed save puts the flag
back and tells the user (plan T12b case table: "Toggle cannot be saved").

## Design (per plan-t12b-auto-control.md Design Note 1)

- New module `crates/windowing/src/window/auto_control_save.rs` (declared
  with `#[path]` in `window.rs` like the other window modules).
- `AutoControlSaver`: ONE writer thread, started lazily on the first save,
  fed by a `std::sync::mpsc::Sender<(PathBuf, String, bool)>`; FIFO order so
  two quick toggles are written in the order they were flipped.
- `WindowManager` owns it in `Option<AutoControlSaver>`; dropping the
  `WindowManager` drops the saver, whose `Drop` closes the channel and
  joins the thread — a pending toggle is written before exit.
- The writer calls `device_manager::set_auto_control(path, name, on)` (task
  B: in-place one-line edit under `config.yaml.lock`, verified). No config
  path → memory only, no thread, no event.
- Success: `config_snapshot` is set to `after` ONLY IF it equalled `before`
  (Design Note 1: an outside edit in between must still reach the watcher).
  Compare and set happen in one lock of the mutex on the writer thread, like
  `config_save::run_save` does with its `known` slot. The watcher compares
  the file against that same slot (config_watch.rs `apply_change`) and
  ignores a file whose fingerprint it already knows, so our own save causes
  no wrong "changed on disk"; the compare is after a 200 ms debounce, well
  after the writer recorded the fingerprint.
- Failure: a new `WindowCommand::AutoControlSaveFailed { name, wanted,
  message }` goes through the existing event-loop proxy. The handler flips
  the flag back in both configs by source name (only if it still holds the
  failed-to-save value — a later toggle wins), marks the rows dirty and
  shows the overlay notice ("Auto-control for <name> was not saved.").
  `log::warn!` without secrets.
- No `.unwrap()` in production code; `log` only; no new packages.

## Tasks

- [x] 1. Tests first (window_tests.rs, temp dirs only): toggle reaches the
  file and only that source's line changes; two quick toggles end with the
  second value; the known fingerprint follows only when it was current
  before; a failed save puts the flag back and shows a notice; no config
  path means memory only. No sleeping: drop the saver to join, or wait on a
  channel.
- [x] 2. `auto_control_save.rs`: `AutoControlSaver` (lazy thread, Drop
  join), `poll_auto_control_saves` (drain outcomes into the proxy).
- [x] 3. `window.rs`: `#[path]` module declaration, `auto_control_saver`
  field, `persist_auto_control_change` wired to the saver, the new
  `WindowCommand` variant, its handler, and a `poll_auto_control_saves`
  call in `about_to_wait`.

## Verification

- `cargo test -p windowing --lib -- --test-threads=1` in the build image
  (`pc.sh`), new tests green.
- `cargo check --all --all-targets` with no new warnings.

## Implementation Notes

- The fingerprint compare-and-set runs ON THE WRITER THREAD, immediately
  after `set_auto_control` returns and before the outcome is sent — the same
  ticket-12 review fix `config_save.rs` uses for the settings-panel save.
  Recording there closes the watcher race at its source: the slot is updated
  microseconds after the rename, far inside the watcher's 200 ms debounce,
  so the debounced compare sees no change and no wrong "changed on disk"
  event is ever sent. `on_config_changed_on_disk`'s existing
  fingerprint-equals-snapshot check is the second line of defence.
- `AutoControlOutcome::Saved` is a unit variant: the writer already recorded
  the fingerprint, so the outcome carries nothing the event loop needs.
- `persist_auto_control_change` treats "writer thread could not be started
  or reached" as a save failure (same rollback path).
- `roll_back_failed_toggle` only flips the value back while it still holds
  the failed-to-save value; a later toggle or external change wins, and no
  notice is shown when there is nothing to roll back.

## Auto Run Result

- `cargo test -p windowing --lib -- --test-threads=1` (build image):
  984 passed, 0 failed. New tests: `a_toggle_reaches_the_file_and_only_that_source_changes`,
  `two_quick_toggles_end_with_the_second_value`,
  `the_known_fingerprint_follows_only_when_it_was_current_before`,
  `a_failed_save_is_reported_and_puts_the_flag_back`,
  `no_config_path_means_memory_only`.
- `cargo check -p windowing --all-targets`: no warnings. Workspace
  `cargo check --all --all-targets`: only the pre-existing warning backlog
  in other crates; nothing new from this change.
- Files: `crates/windowing/src/window/auto_control_save.rs` (new),
  `crates/windowing/src/window/auto_control.rs`,
  `crates/windowing/src/window/window.rs`,
  `crates/windowing/src/window/window_tests.rs`.
- Open risks: (1) a pathological scheduler stall of >200 ms between the
  writer's rename and its fingerprint record could let the watcher fire
  once; the reload would be of identical content (harmless per the plan,
  though it would show the "updated from another window" notice). (2) The
  notice is only shown when a rollback actually happens; a failure whose
  value was already superseded is log-only.
