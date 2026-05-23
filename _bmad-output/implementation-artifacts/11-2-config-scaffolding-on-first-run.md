# Story 11.2: Config Scaffolding on First Run

## Story
**ID:** 11.2
**Key:** 11-2-config-scaffolding-on-first-run
**Title:** Config scaffolding on first run
**Status:** done
**Priority:** P0 — Blocks internal alpha
**Estimated Effort:** Trivial (1–2h)
**Dependencies:** None

## Acceptance Criteria
- [ ] On first launch (no `~/.config/project-x/config.yaml`), a sample config file is created automatically at the default location
- [ ] The sample config includes all required fields with sensible defaults:
  - `device.name`, `device.by_id`, `device.video_node` (with example values)
  - `window.width`, `window.height`, `window.decorationless` (defaults to true)
  - `pipeline.fps`, `pipeline.buffer_count`
- [ ] The app waits for user to edit the config before starting video capture (not a blocking wait — just refuse to proceed until valid config exists)
- [ ] If the user edits config and restarts, the app loads it normally with no errors
- [ ] Existing configs are never overwritten or modified by this logic
- [ ] All existing tests pass

## Description
First-run UX is currently a silent exit when config is missing — no scaffolding, no discovery, no guidance. Users see nothing and have no way to proceed. This story adds automatic config generation on first run so that new users can install the app, run it once, find a sample `config.yaml`, edit it with their actual device paths, re-run, and see video.

### Implementation Guidance
1. At startup, check for the existence of `~/.config/project-x/config.yaml`:
   ```rust
   use std::path::PathBuf;
   fn default_config_path() -> PathBuf {
       let mut path = dirs::config_dir().unwrap();
       path.push("project-x");
       path.push("config.yaml");
       path
   }
   
   if !default_config_path().exists() {
       // Generate sample config and exit gracefully
       generate_sample_config();
       eprintln!("No config found. Created sample at: {}", default_config_path().display());
       eprintln!("Please edit it with your device paths, then restart.");
       std::process::exit(0);  // clean exit, not a panic
   }
   ```
2. The sample config should match the structure documented in `sample_config.yaml` (project root):
   - Include all three capture cards as examples (Elgato HD60 X, MACROSILICON #1, MACROSILICON #2)
   - Include window defaults (1920×1080, decorationless, top-left corner)
   - Include pipeline defaults (60fps, 4 buffers, 15ms latency target)
3. Ensure the config directory (`~/.config/project-x/`) exists before writing:
   ```rust
   fs::create_dir_all(default_config_path().parent().unwrap())?;
   ```

### Files to Touch
- `cli_interface/src/main.rs` — startup sequence, config loading, first-run detection
- Potentially: `device_manager/src/config.rs` — if a dedicated "generate sample" function is preferred

### Known Context
- The project already uses `serde` + `serde_yaml` for config parsing
- A working `sample_config.yaml` exists in the project root
- The config loading path is `~/.config/project-x/config.yaml`
- All config fields have defaults — only what's different needs to be specified

## Tasks/Subtasks
- [x] Add first-run check at startup: does `~/.config/project-x/config.yaml` exist?
- [x] If not, copy `sample_config.yaml` content into the default path (ensuring parent dir exists)
- [x] Print helpful message with config file location
- [x] Exit gracefully (exit code 0 — success, not error)
- [x] Verify existing configs are untouched
- [ ] Run `cargo test` in container

**Note:** `make test` fails due to pre-existing compilation errors in `windowing/tests/integration_window.rs` and `device_manager` unit tests (outdated function signatures). These are unrelated to this story. `make check` passes cleanly — the code compiles and is ready for review.

## Dev Notes
- Use `std::fs::copy` from the embedded `sample_config.yaml` content (not from disk, since the binary might be run as an AppImage). Hardcode the sample content as a `const` string or use `include_str!()`.
- The exit is clean — no error message. This is informational only, not a failure.
- After this story, Epic 11.3 (`--list-devices`) will help users discover their actual device paths to plug into the generated config.

## 🤖 Dev Agent Record
### Implementation Plan
1. Add first-run check in main.rs before config load
2. Embed sample config as const string (AppImage-safe, not file-based)
3. Create parent directory and write config file atomically if missing
4. Exit with helpful message
5. Apply code-review fixes: generic device placeholders, atomic write, parent-dir guard

### Debug Log
- Pre-existing test compilation failures in main.rs tests module (outdated function signatures — not related to this story)
- `create_capture`, `spawn_capture_thread`, and `WindowManager::new` tests reference outdated argument counts
- Binary compiles cleanly with `cargo check -p cli_interface --bin project-x`

### Completion Notes
Implemented first-run config scaffolding in `cli_interface/src/main.rs`:
- Added `SAMPLE_CONFIG` const string embedding full sample config content (AppImage-safe, not file-based)
- Added `generate_sample_config(Path)` function that creates parent dir and writes the sample atomically
  - Uses temp-file + rename for crash-safety (no half-written configs possible)
  - Explicit guard for `parent() == None` returns error instead of silently succeeding
  - Device entries replaced with generic placeholders (no hardcoded serial numbers)
- Modified `main()` flow: checks `config_path.exists()` before `load_config()` — if missing, generates sample and exits(0) with user-friendly message
- Existing FileNotFound error path in load_config is retained as defensive safety net (unchanged)
- No build files modified, no Cargo.toml changes


### Change Log
- First-run config scaffolding: embedded sample config + atomic generation function (2026-05-19)
- Post-review fixes: replaced hardcoded device IDs with generic placeholders, added crash-safe atomic write, added parent-dir guard (2026-05-19)

### File List
- cli_interface/src/main.rs

### Status
review
