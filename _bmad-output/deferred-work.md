- source_plan: `_bmad-output/plan-t12e-memory-session-disconnect.md`
  summary: No test checks that `render()` uses the in-flight limit and the pointer forwarding.
  evidence: Both types are unit tested, but `render()` needs a window and a GPU, so removing either call would not fail a test.

- source_plan: `_bmad-output/plan-t12e-memory-session-disconnect.md`
  summary: Check that the limit of 2 unfinished pictures is not reached on a real GPU at a high refresh rate (medium, unverified).
  evidence: Unfinished stayed 0 or 1 with the software renderer at 57 draws a second; counting skipped draws on a real GPU while a source is on would settle it.

- source_plan: `_bmad-output/plan-show-version.md`
  summary: On macOS, `--version` and `--help` run from inside the app with redirected error output replace `pouncelot.log` with a new, nearly empty one.
  evidence: `mac_start::prepare` starts a new log for every run from the app and, unlike `windows_start`, does not except the arguments that only answer.

- source_plan: `_bmad-output/plan-show-version.md`
  summary: In a narrow window the Advanced settings page cuts off the config file path and the note below it.
  evidence: Seen in the narrow snapshot picture; the long path widens the grid. The path row is older than this change.

- source_plan: none (documentation check for 0.2.0, 2026-12-30; no code change for that release)
  summary: A GameStream source ignores its own sound switch (`devices[].audio_enabled`, `audio.per_device`); only `audio.enabled` silences it.
  evidence: Checked by reading, not run. `gamestream_feed.rs:170` hands its sound to `sync_network_audio` (`network_feed.rs:286`), whose `activate_stream_source` (`network_feed.rs:240`) registers it without calling `audio_enabled_for`, which `spice_feed.rs:140` and `rdp_feed.rs:92` do. `audio.rs` `start` opens no output when `audio.enabled` is off. Only hand-edited files are affected: the settings have the switch for capture cards only.

- source_plan: none (documentation check for 0.2.0, 2026-12-30; no code change for that release)
  summary: Brightness, contrast and the triple Right Ctrl time come from the first source in the list even when it is switched off; after a save in the settings they come from the first enabled one.
  evidence: `cli_interface/src/startup/window_start.rs:47-56` and `:98` use `config.devices.first()`; `windowing/src/settings/live_apply.rs:269` uses the first enabled source. `docs/configuration.md` describes the start-up behaviour.
