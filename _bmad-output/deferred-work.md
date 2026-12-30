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
