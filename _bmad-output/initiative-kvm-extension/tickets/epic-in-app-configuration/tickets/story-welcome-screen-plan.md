---
title: "First-run welcome screen"
type: feature
ticket: "5"
created: "2026-12-18"
status: done
---

# Plan / record — First-run welcome screen (ticket 5)

- `windowing/src/welcome.rs`: `WelcomeScreen` model (detected cards via
  `PickerCache`, tick + editable name, remote host/port list), `build_config`
  (unique names, base settings kept), egui render (fixed 900x540 frame,
  footer pinned to the bottom).
- `window.rs`: `show_welcome` / `modal_open`; all keys go to egui while it
  shows (no Esc/Ctrl+S, nothing reaches KVM); "Save and start" validates,
  saves through `config_save::spawn_save` with the missing-file fingerprint
  (a file created meanwhile = Conflict) and restarts on success; Skip runs
  with no sources (disabled while saving).
- `main.rs`: no config file → empty in-memory `AppConfig` + welcome screen
  (nothing written until Start). `--generate-config` writes the commented
  sample and never overwrites.
- Zero enabled sources already run with "No sources — press F12" (batch 1).

Verified: unit tests (welcome model, window routing, Start writes a valid
config and requests restart), GPU snapshot `welcome.png` reviewed. A real
window under Xvfb is not possible (wgpu cannot present there), so the live
first-run check needs a real display. "Add a remote PC" on the welcome screen
only collects host/port; pairing is done afterwards in F12 (story 7 editor).
