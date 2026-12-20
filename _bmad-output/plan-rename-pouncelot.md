# Plan: rename Project X to Pouncelot

Status: plan ready for review in its pull request. Nothing has been renamed.
Base: start from `main` after PR #7 is merged, and before work starts on the VNC, SPICE or RDP tickets.

## Decisions

Made by the user (2026-12-20):

- The name is **Pouncelot**. It is written "Pouncelot" in text and `pouncelot` for the binary, package and paths.
- The project will be open source. The licence is already GPL-3.0.
- The mascot is a tuxedo cat, modelled on the user's cat Woodsy. The user approved the drawings on 2026-12-20. The user's other cats, Link (brown tabby) and Emma (tortoiseshell tabby), are drawn as supporting characters. Drafts: `branding-pouncelot/cats-draft.html`.

Proposed, not yet confirmed:

- Tagline: "Every machine, one window."
- Cats in the app, always beside the plain message: Woodsy (app icon, welcome), Link (connecting, connected), Emma (offline, errors).
- Playful names sit beside plain labels and never replace them: Pounce (switch machine), Round Table (list of machines), Armory (settings). No "Drawbridge": Qwen's review found it misleading.
- Use "Pouncelot", never "Sir Pouncelot", which is a Genshin Impact cat.

Both reviewers (Qwen and Gemini Helium) said "approve with concerns". The concerns were Genshin results in searches, the spelling "pouncealot", and the typo "poncelot" (a British insult). Trademark registers have not been checked.

## What must not break

1. **Settings and pairings.** The user keeps their config, saved state and Sunshine pairings without doing anything.
2. **Going back.** The old AppImage still works afterwards, because the old folder is never changed.
3. **One owner per device.** An old and a new copy running together must not open the same capture card or CH9329 serial port.
4. **No CH9329 configuration writes.** This work does not touch that code path.

## Stage 1: code rename (no behaviour change)

- Binary `project-x` becomes `pouncelot` (`cli_interface/Cargo.toml`).
- Crates `project-x-config` and `project-x-types` become `pouncelot-config` and `pouncelot-types`, including their folders. The other crates have neutral names and stay as they are.
- User-visible text: welcome screen, "in use in another … window", "run `… pair <host>`", settings notes, help and usage, and the fallback pairing name `Project-X`.
- Log lines, wgpu labels, screenshot filenames and tests that check any of this text.
- Build files: `Makefile`, `scripts/build-appimage.sh`, `scripts/ci-build-appimage.sh`, `.github/workflows/build.yml`, the container image name and cargo cache volumes, `run`, `run.sh`, `run_test.sh`.
- `scripts/project-x.service` becomes `scripts/pouncelot.service`.
- `make clean-appimage` also removes old `project-x-*` AppImages.

Fix while there: `run` and `run.sh` clean up with `pgrep -f "project-x"` and `kill -9`. That matches any process with the text in its command line, including one that only mentions the `project-x-capture` folder. Kill only the child process that the script started.

## Stage 2: carry settings over

Paths today are built in several places, and they do not agree:

| Data | Built from |
|---|---|
| `config.yaml`, `state.yaml` | `$HOME/.config`, hard-coded (`device_manager/src/config.rs`) |
| `gamestream/` (identity, pinned hosts), `telemetry.jsonl` | `dirs::config_dir()`, which follows `$XDG_CONFIG_HOME` (`cli_interface/src/main.rs`, `windowing/src/remote_editor.rs`) |

- Add one new module, `device_manager/src/app_paths.rs`, that owns the app name and every path. All the places above use it.
- Keep each base folder as it is today. Making them agree is a separate change.
- At startup, for each base folder: if `pouncelot/` is missing and `project-x/` exists, **copy** `config.yaml`, `state.yaml` and `gamestream/`. Do not copy `telemetry.jsonl`.
- Copy into a temporary folder beside the target, then rename it into place, so a crash or two copies starting together cannot leave half a folder. Losing that race is not an error.
- Keep file permissions. `client.key` must stay 0600.
- Run this before `ensure_config_dir` creates the new folder, and before the `pair` command loads the identity.
- If the copy fails, stop with a clear error. Carrying on would create a new identity and lose the pairings.
- After the copy the two folders are independent: later changes in one do not reach the other. Log this once.

**Environment variables:** `POUNCELOT_CONFIG`, `POUNCELOT_LIVE_SOURCES`, `POUNCELOT_STARTUP_BENCHMARK` and `POUNCELOT_MOCK` (where used) come first. The `PROJECT_X_*` names still work and log a warning.

**Device locks:** keep the lock folder at `$XDG_RUNTIME_DIR/project-x/claims` (and its `/tmp` fallback) for now, with a comment explaining why. Old and new copies then still see each other's locks. Move it once no old AppImage is in use.

## Stage 3: branding

- Turn the approved drafts into clean SVG files. Keep the photos out of the repo unless the user says otherwise.
- Make two drawings: the full one, and a face-only one for 16 to 24px.
- Store them in `assets/`. Both AppImage scripts use those files instead of the inline "X" icon.
- Set the window's app ID to `pouncelot`, matching `pouncelot.desktop`. No app ID is set today, so Wayland desktops cannot match the window to its icon.
- Update the `.desktop` name and comment, the welcome screen and the README header.
- Colours so far: teal `#0D9488`, near-black `#111827`, white.

## Stage 4: documents

- `AGENTS.md`, `README.md`, `sample_config.yaml`, current pages in `docs/`, and the active initiative's main pages.
- Leave finished tickets, reviews and the archive alone. Add one line to `_bmad-output/index.md`: "Pouncelot was called Project X until December 2026."
- The README's first line includes "pounce a lot", so people searching for that spelling find it.

## Stage 5: GitHub and the installed copy (each step needs the user's OK)

- Rename the repo to `pouncelot`. GitHub redirects the old address.
- Keep the local folder name for now. Worktrees and saved agent memory are tied to it.
- my-desktop: ask first. Then copy the new AppImage beside the old one, start it, and check sources and pairings before removing anything. Update any shortcut that names the old file.

## Before making the repo public

- [ ] User: check trademark registers (UK, EU and US at least).
- [ ] User: claim the GitHub organisation name and a domain, if wanted.
- [ ] Scan the full git history for secrets, not just the current files.
- [ ] Decide what to do about private details. Home machine names, home paths or local addresses appear in 12 files outside `_bmad-output/` and 25 inside it. Some are only test values. Removing them from current files does not remove them from history.
- [ ] Decide whether `_bmad-output/`, `.pi/` and editor settings belong in the public repo.
- [ ] crates.io: names are claimed by publishing, so do this with a real first release.

## How to check it

- `make native-check` and `make native-test`, and read the output.
- New tests for the copy step, using temporary folders:
  - old folder only: everything is copied and the old folder is unchanged
  - both folders exist: nothing is copied
  - neither exists: normal first run
  - only `gamestream/` exists (this is the case on my-workstation today)
  - `client.key` stays 0600
  - an interrupted copy leaves no half-made folder
  - two copies start together
  - `$XDG_CONFIG_HOME` points somewhere else
- Test that `POUNCELOT_CONFIG` beats `PROJECT_X_CONFIG`, and that the old name works alone.
- Test that the lock folder path has not changed.
- Search for leftover `project-x`, `project_x`, `PROJECT_X` and `Project X`. Every match outside history must be on a short list: the copy step, the old environment names and the lock folder.
- Build the AppImage, start it, and check the icon and window name.

## Suggested pull requests

1. Stages 1 and 2 together. Shipping the new name without the copy step would show users an empty setup.
2. Stage 3, once the logo is agreed.
3. Stage 4.

Stage 5 follows after all three are merged.
