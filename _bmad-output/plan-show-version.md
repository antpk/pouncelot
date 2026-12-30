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
review: thorough
review_source: pinned
followup_review_recommended: false
lenses_ran: [adversarial-general, edge-case-hunter, verification-gap]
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

First pass, three lenses on another model (adversarial, edge cases, verification gaps).

- medium, patched: no test ran the built program with `--version` / `-V` or looked at the first log line (new `tests/version_start.rs`).
- low, patched: no test for the hidden row with an empty version, or for the version staying after closing and reopening the panel.
- low, patched: `--version | head -n 0` would panic on the closed pipe (release aborts).
- low, patched: `wants_version` also looked at the program name, unlike the Windows check.
- low, patched: other systems such as BSD were logged as "Linux".
- low, deferred: on macOS, `--version` run from inside the app with redirected error output replaces `pouncelot.log`; `--help` already does.
- rejected: `--source --version` prints the version. `--help` behaves the same and no source is named like that.
- false: the first log line is missing at stricter log levels. `pouncelot.log` is written on Windows and macOS only, where a start without a terminal logs at info; a user's own RUST_LOG is their choice.
- false: the long dash left in the help text breaks on a Windows console. Rust writes console output as Unicode there.
- rejected: empty or blank version text given directly to `render_advanced` / `set_version`. The only caller passes the package version.
- rejected: order of `--help` against `--version`, and `pair --version`. Either answer is harmless.
- rejected: no test for the call in `window_start.rs`; it needs a real window.
- false: the snapshot test asserts nothing. It draws pictures for people; the text is asserted in `no_text_in_the_settings_is_too_small`.

## Auto Run Result

Status: built

**Summary of implemented change.** The program version now appears in three places: the first log line (`Pouncelot <version> (<system>)`, plain ASCII, replacing the old long-dash line), `--version` / `-V` (prints `pouncelot <version>` and exits 0 before any config, device or window work), and the last row of the Advanced settings page (`Version` label, dimmed value, same look as the Config file row). The number comes only from `CARGO_PKG_VERSION` of `crates/cli_interface`; `window_start::create` hands it to `WindowManager::set_version`, which the settings panel holds, so it survives closing and reopening the panel.

**Files changed.**

- `crates/cli_interface/src/main.rs`: first log line names version and system, plain ASCII.
- `crates/cli_interface/src/startup/cli_commands.rs`: `--version` / `-V` handling, help text row, `test_wants_version` (expected text built from `env!`, never a fixed number).
- `crates/cli_interface/src/startup/windows_start.rs`: `--version` and `-V` added to `TERMINAL_ARGS` and its test, so the console shows the answer on Windows.
- `crates/cli_interface/src/startup/window_start.rs`: calls `wm.set_version(env!("CARGO_PKG_VERSION"))`.
- `crates/windowing/src/settings/settings_sections.rs`: `render_advanced` takes `version: Option<&str>`; the row is last in the grid; existing test updated with `None`.
- `crates/windowing/src/settings/settings_panel.rs`: `version: String` field (empty = no row) with `set_version`; `no_text_in_the_settings_is_too_small` sets `9.9.9-test` on the Advanced page and checks it is painted.
- `crates/windowing/src/settings/settings_snapshot_tests.rs`: new `advanced_version` test draws the page wide and narrow with `0.0.0-test`.
- `crates/windowing/src/window/window.rs`: `set_version` forwards to the settings panel.
- `docs/command-line.md`: one row for `-V`, `--version`.
- `README.md`: one line at the `pouncelot.log` paragraph saying its first line names the version.
- `_bmad-output/plan-show-version.md`: this plan.

**Review:** none, no lenses launched.

**Verification performed.**

- Container test run: `podman run ... pouncelot-build-t8 bash -ec "xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked -p cli_interface -p windowing -- --test-threads=1"` — exit 0; every suite ok: windowing lib 1036 passed / 0 failed (12 ignored), cli_interface lib 224 passed / 0 failed, plus all integration and doc-test suites, 0 failures in total.
- `make check-windows` — links everything for Windows, including the changed `windows_start.rs`.
- Snapshot run with `OVERLAY_SNAPSHOT_DIR=/app/target/container/version-shots` and `cargo test --locked -p windowing --lib snapshot_tests -- --test-threads=1` — 8 passed / 0 failed; pictures `settings-advanced-version.png` (1920x1080) and `settings-advanced-version-narrow.png` (768x1024) show the Version row as the last grid row.
- Diff read against `baseline_revision` 727f2a4: no Cargo.toml touched, no fixed version number in any test, log line and `--version` output plain ASCII.

**Residual risks.** None known. The version row hides itself when no version is set, so the panel's default look is unchanged.

Second pass (another model, fixed branch).

- low, patched: the two "must not match" cases of `test_wants_version` put their word where the program name is, which is now skipped, so they checked nothing.
- low, patched: the deferred macOS entry said the log ends up empty; it ends up with the new first line only.
- rejected: `--help` and `--list-devices` still panic on a closed pipe. Older than this change.
