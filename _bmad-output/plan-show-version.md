---
title: 'Show the program version'
type: feature
ticket: ''
created: '2026-12-30'
status: built
baseline_revision: '727f2a4a96fc216948ad72e4cfede78009de656b'
route: oneshot
route_source: pinned
risk: low
review: ''
review_source: ''
lenses_ran: []
review_loop_iteration: 0
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** Pouncelot shows its version nowhere, so nobody can tell which one a bug report is about. The first log line also has a long dash that shows up broken in the Windows log.

**Approach:** Name the version in the first log line, add `--version` / `-V`, and show it once, quietly, in the settings. The only source of the number is `CARGO_PKG_VERSION` of `crates/cli_interface`, handed to `windowing`. About 100 changed lines with tests. No version change, no commit number, no online check.

</frozen-after-approval>

## Implementation Notes

**Log line.** `crates/cli_interface/src/main.rs` (`info!` after `log_setup::start()`): `Pouncelot <version> (Linux|Windows|macOS)`, plain ASCII only.

**Command line.** `crates/cli_interface/src/startup/cli_commands.rs`: in `run_early_commands`, after the help check, `--version` or `-V` prints `pouncelot <version>` to stdout and exits 0, before config, devices or window. Add the line `-V, --version` to the help text. Tests beside the existing `wants_help` test; expected text is built from `env!("CARGO_PKG_VERSION")`, never a fixed number.

**Windows.** `crates/cli_interface/src/startup/windows_start.rs`: add `--version` and `-V` to `TERMINAL_ARGS` (that is how `--help` reaches the console) and to its test.

**Settings.** Last row of the grid on the Advanced page (`render_advanced` in `crates/windowing/src/settings/settings_sections.rs`): label `Version`, value the number in `OVERLAY_TEXT_DIM`, the same look and size as the `Config file` row. The page scrolls, so nothing is pushed aside. `SettingsPanel` (`settings_panel.rs`) holds the text (empty by default: no row) and `WindowManager` (`window/window.rs`) has a setter that `cli_interface/src/startup/window_start.rs` calls with `env!("CARGO_PKG_VERSION")`. It must survive closing and reopening the panel.

**Tests for the page.** `no_text_in_the_settings_is_too_small` sets a version on the Advanced page and checks it is painted; `settings_snapshot_tests.rs` draws the Advanced page with a version, wide and narrow.

**Docs.** One row in `docs/command-line.md`; in `README.md` one line at the `pouncelot.log` paragraph saying its first line names the version. No other docs.

- `--version`/`-V`: `handle_version_if_requested` in `crates/cli_interface/src/startup/cli_commands.rs`, right after the help check; prints `pouncelot <version>` from `env!("CARGO_PKG_VERSION")` and exits 0. `TERMINAL_ARGS` in `windows_start.rs` grew to 7 entries so the console shows the answer on Windows.
- First log line in `main.rs`: `Pouncelot <version> (Linux|Windows|macOS)`; the OS name comes from `std::env::consts::OS` mapped to display form; plain ASCII, the long dash is gone.
- `render_advanced` takes `version: Option<&str>` after `config_path`; the row is the last of the grid, label `text(s, "Version")`, value 19.0*s in `OVERLAY_TEXT_DIM` like the Config file row. `SettingsPanel` holds `version: String` (empty = no row) with `set_version`; `WindowManager::set_version` forwards to it; `window_start::create` calls it with `env!("CARGO_PKG_VERSION")`. The panel outlives the page, so reopening keeps the version.
- Tests: `test_wants_version` (expected text built from `env!`), the `windows_start.rs` terminal-args test, `no_text_in_the_settings_is_too_small` sets `9.9.9-test` on the Advanced page, and a new `advanced_version` snapshot test draws the page wide and narrow with `0.0.0-test`.
- Surprise: the existing `untouched_sections_report_no_change` test calls `render_advanced` directly, so it gained the new `None` argument.

Files touched: `crates/cli_interface/src/main.rs`, `crates/cli_interface/src/startup/cli_commands.rs`, `crates/cli_interface/src/startup/windows_start.rs`, `crates/cli_interface/src/startup/window_start.rs`, `crates/windowing/src/settings/settings_sections.rs`, `crates/windowing/src/settings/settings_panel.rs`, `crates/windowing/src/settings/settings_snapshot_tests.rs`, `crates/windowing/src/window/window.rs`, `docs/command-line.md`, `README.md`.

## Plan Change Log

## Review Triage Log
