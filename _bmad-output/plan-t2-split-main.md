---
title: 'main() only calls the start-up steps in order (T2: 4.4, 7.2)'
type: refactor
ticket: ''
created: '2026-12-26'
status: built
baseline_revision: '9bb7a4ebd987e0ab1c251f3de6065c575016339a'
route: full
route_source: auto
risk: medium
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
context: ['_bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md', 'AGENTS.md']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** INV-1, INV-2, INV-3, INV-4

**Problem:** `main()` in `cli_interface/src/main.rs` is about 900 lines long and does everything from logging to shutdown.

**Approach:** Move each start-up step into a file of its own next to `main.rs`. First the sound set-up (4.4), then the rest (7.2). Text is moved, not rewritten.

**Success signal:** `main()` only calls the steps in order, and the old and the new program behave the same.

## Boundaries & Constraints

**Always:**
- INV-1: no CH9329 configuration is sent; `KvmManager::new` stays the only serial call, at the same place in the order.
- INV-2: same order, messages, exit codes and `#[cfg]` on all three systems.
- INV-3: only moves. INV-4: `cpal` stays behind `audio`.
- Every value in "Lives until the end" is still owned by `main()` until shutdown.
- Unit tests move with the function they test; none is deleted.

**Never:** `cargo fmt`; changes in other crates, `mac_start.rs` or `windows_start.rs`; new behaviour; fixing things found on the way (they go to `deferred-work.md`).

</frozen-after-approval>

## Today (lines at the baseline)

**Order.** "Needs" says what breaks if it moves.

| # | Step | Lines | Needs |
|---|---|---|---|
| 1 | `appimage_env::apply` (Linux) | 497 | Before the logger and every thread: changes the environment |
| 2 | Log set-up; Windows/macOS `app_start::prepare` first | 499-516 | `prepare` redirects the error output before the logger exists |
| 3 | Arguments; `--help`, `pair`, `--list-devices`, `--benchmark` | 518-592 | In this order; before settings or devices are touched. `pair` carries over old settings itself |
| 4 | `init_ffmpeg` | 595 | Before any device opens |
| 5 | Carry over old settings | 599 | Before anything creates the config folder or the identity |
| 6 | Config path, create folder | 602-608 | After 5 |
| 7 | `--generate-config` | 610-627 | After 6 |
| 8 | `first_run`, UTF-8 check, fingerprint, load, drop disabled sources | 629-690 | After 7; fingerprint just before loading; the full copy before the drop |
| 9 | Names, remembered feed, `--source`, first feed | 692-727 | After the drop: indexes count enabled sources |
| 10 | Conversion benchmark if asked | 729-734 | - |
| 11 | Device registry | 736-746 | - |
| 12 | Sound (`audio`) | 748-871 | Reads the registry, before 14 takes it |
| 13 | `WindowManager` and its settings | 873-994 | `set_initial_feed` before `set_device_names` |
| 14 | Feeds channel, device monitor, starts its thread | 996-1023 | Takes the registry; sends on the feeds channel |
| 15 | Channels, flags, `set_feed_switch_tx`, `set_app_switch_tx` | 1025-1059 | - |
| 16 | Telemetry recorder and thread (`telemetry`) | 1061-1138 | Before 17, which gets the logger |
| 17 | Input registry, capture thread | 1140-1169 | After 12 and 15 |
| 18 | Command thread (stdin) | 1171-1244 | - |
| 19 | `set_drop_counter`, `KvmManager` (opens serial ports), `switch_target` | 1246-1263 | Same input registry as 17 |
| 20 | Signal thread (unix) | 1265-1294 | - |
| 21 | `wm.run` | 1296-1308 | Consumes the window and with it the KVM manager; on the main thread (macOS) |
| 22 | Shutdown: flag, wait up to 0.5 s, stop and join monitor, join capture (2 s, else exit), Incus wait (1 s), error exit, drop sound, join KVM workers (2 s), restart if asked | 1310-1392 | Sound must be dropped after the capture thread is joined (it has a copy) and before the restart: the sound device is exclusive |

**Lives until the end.** Sound pipeline (until its explicit `drop`), capture thread handle, shutdown flag, monitor and its handle, window proxy holder, input registry, telemetry logger, `config`. At the normal end the remaining ones drop in reverse order: input registry, telemetry logger, proxy holder, flag, monitor, config. The sound pipeline is the only one whose drop does something; the telemetry logger is also held by its endless thread, so it is never freed. Moved into other owners today, so must not be kept alive by anyone else: `frame_tx`, `frame_rx` (one copy in the capture thread, one in the window), `feed_status_tx` (window and monitor), `device_state_rx`, both switch channels, the first registry.

**Exits.**

| Where | Code | Message |
|---|---|---|
| `--help` | 0 | usage on stdout |
| `pair` | 0/1 from `run_pair` | its own |
| `--list-devices` | 0 | list on stdout |
| `--benchmark` | 1 for `--fps 0`, `--duration <= 0`, failure, target missed; else 0 | on stderr |
| `--benchmark` without the feature | no exit, start goes on | on stderr |
| Carry-over, config folder, UTF-8, load, validation | 1 through `cannot_start` (also a message box on Windows/macOS) | texts unchanged |
| `--generate-config` | 0 written; 1 exists or failed | stdout / stderr |
| Capture thread stuck | 1 if the event loop failed, else 0; no restart, nothing dropped | warning |
| Event loop failed | 1 after shutdown, message box on Windows/macOS | log |
| Normal | 0, or the process is replaced by a restart | log |

**`#[cfg]`.** `linux`: `appimage_env`. `not(any(windows, macos))` / `any(windows, macos)`: logger, `cannot_start`, last error box. `windows`, `macos`: `app_start`. `unix`: signal thread. `audio`: step 12, argument of 17, the drop in 22. `telemetry`: 16, argument of 17. `benchmark`: inside `--benchmark`. The crate builds today with no features, with all, and with the defaults; it must stay so.

**Allowed difference:** log lines carry the new file's name (`pouncelot::audio_start`), as they already do for `capture_loop`. `RUST_LOG=pouncelot=...` still covers all.

## Code Map

New files in `cli_interface/src/`:

- `audio_start.rs` (whole module behind `audio`): `start(&AppConfig, &DeviceRegistry) -> Arc<Mutex<AudioPipeline>>`
- `log_setup.rs`: `quiet`, `QuietLogger`, `start()`
- `cli_commands.rs`: `wants_help`, `source_flag`, `handle_help_if_requested`, `run_pair`, `run_benchmarks`; `run_early_commands(&args)`, `generate_config_if_requested(&args, &path)`, `run_startup_benchmark_if_requested()`
- `config_start.rs`: `resolve_config_path`, `carry_over_settings_or_exit`, `cannot_start`, `ensure_config_dir`, `SAMPLE_CONFIG`, `generate_sample_config`; `prepare_config_path()`, `load(PathBuf) -> (AppConfig, SettingsSeed)`, `choose_feed(..) -> FeedChoice`, `build_registry(..)`
- `window_start.rs`: `to_windowing_config`; `create(&AppConfig, SettingsSeed, &FeedChoice) -> WindowManager`, `install_kvm(..)`
- `monitor_start.rs`: feeds channel and monitor; returns `RunningMonitor { monitor, handle }` and the receiver
- `telemetry_start.rs` (whole module behind `telemetry`): `start(&mut WindowManager)` returns the logger
- `capture_start.rs`: channels, flags, telemetry, input registry, capture thread; returns `RunningCapture` and `frame_rx`
- `stdin_commands.rs`: `start(..)`; `stop_signals.rs` (whole module behind `unix`): `start()`
- `shutdown.rs`: step 22

`capture_loop.rs:750` `spawn_capture_thread` is called as before. `cli_interface/tests/carry_over.rs` already guards steps 5 to 7.

## Tasks & Acceptance

**Execution** (one commit each):
- [x] T2-1 `audio_start.rs` (4.4)
- [x] T2-2 `log_setup.rs` and its test
- [x] T2-3 `cli_commands.rs`, `config_start.rs`: the free functions and their tests only
- [x] T2-4 `cli_commands.rs`: steps 3, 7, 10
- [x] T2-5 `config_start.rs`: steps 6, 8, 9, 11, with a test each for `load` and `choose_feed`
- [x] T2-6 `window_start.rs`: step 13, and step 19
- [x] T2-7 `monitor_start.rs`: step 14 with the feeds channel
- [x] T2-8 `telemetry_start.rs`, `capture_start.rs`: steps 15-17
- [x] T2-9 `stdin_commands.rs`, `stop_signals.rs`: steps 18, 20
- [x] T2-10 `shutdown.rs`: step 22; `main()`'s description brought up to date

**Acceptance Criteria:**
- INV-2: WHEN the old and the new program start with the same settings and arguments (19 cases: every early exit, first run, two sources, `--source`, sound on, no display, with a window on Xvfb; each in a throwaway home folder, with sources that do not exist, no serial port and no sound device), the system shall give the same output, exit code, files and order of log lines.
- INV-2: The system shall pass the same 155 tests of the program (12 of them ignored) and the 3 `carry_over` tests, plus the new ones.
- INV-4: The system shall build with no features, `telemetry` only, all features and the defaults.
- WHEN `main()` is read, it shall contain only the calls of the steps in the order above.

## Implementation Notes

- `main()` is 67 lines, was 901. Compared line by line with the old file, only names, paths, the wrapper lines and the replaced description of `main()` differ.
- The sound pipeline was an `Option` that was always filled; it is now the value itself, so an `expect` is gone.
- Parameters of `shutdown::finish` and fields of `RunningCapture` are declared so that they drop in the old order.
- Not run by the comparison: the message boxes on Windows and macOS, stopping by signal (Xvfb cannot show the window, so the program ends by itself first), a restart, a stuck capture thread. That code is unchanged text.
- Three tests are new: `load` with and without a file, and `choose_feed`.

- After the review, on the owner's word: 13 capture loop tests moved from `main.rs` to `capture_loop.rs` and one Incus test to `spice_feed.rs`, text unchanged. The 18 left in `main.rs` are for T5b.
- Also the owner's wish: six files that hold only tests now end in `_tests.rs` (`spice_start`, `incus_start`, `vnc_e2e`, `rdp_e2e`, `spice_e2e`, `incus_e2e`), so that they are not taken for start-up steps. Older plans still use the old names.

## Plan Change Log

## Review Triage Log

2026-12-26, Gemini Helium (high) and Qwen4 (medium), whole branch. Verdicts: high 0, medium 0, low 2, false 1, maybe-false 0. Qwen: no findings.

| Finding (Helium) | Verdict | Route |
|---|---|---|
| The `choose_feed` test does not show that `--source` wins over a remembered source | low | patch, af6373a: `--source one` while the state file says 1 |
| `drop_counter` keeps one more reference until shutdown | low | rejected: a plain counter nobody waits for; nothing depends on when it is freed |
| `config_path` is freed with the window, not at the end of `main()` | false | rejected: a path has no effect when it is freed, and nothing after the window uses it |

Found by the checks, not by the reviewers:
- `scripts/check-source-kinds.sh` allowed `main.rs` to use the GameStream, RDP and Incus crates. Those uses moved, so it now names `cli_commands`, `log_setup` and `shutdown` and no longer `main`.
- One new unused import in the Windows test build; fixed.

Checks on the final code (b3ee88a): `make ci-local` 2026 tests passed (T1: 2023), with the current image `pouncelot-build-public`; `make check-windows` and `make check-macos` passed.

## Design Notes

- Small structs (`SettingsSeed`, `FeedChoice`, `RunningMonitor`, `RunningCapture`) instead of one big "app" struct: a big one would hide who owns what and in which order it is dropped.
- `load` hands the full config over inside `SettingsSeed`, so the window takes it as today and no second copy (it can hold passwords) stays behind.

## Verification

**Commands:**
- `cargo check -p cli_interface --bin pouncelot` with `--no-default-features`, `--no-default-features --features telemetry`, `--all-features`, defaults -- expected: no error, no new warning
- Tests of `cli_interface`, single-threaded -- expected: all pass, no name missing
- Comparison of the old and the new program -- expected: no difference
- `make ci-local`, `make check-windows`, `make check-macos` -- expected: pass
