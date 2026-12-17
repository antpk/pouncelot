---
type: epic
title: "In-App Configuration"
parent: initiative-kvm-extension
covers: [R14, R15, R16]
sources: [(private link)]
companions: []
after: [epic-configuration-integration-per-target-kvm-state]
risk: medium
---

# In-App Configuration

## Description

A settings panel in the egui overlay replaces hand-editing `~/.config/project-x/config.yaml`. It covers every source type (V4L2 capture cards and GameStream/Sunshine remote PCs), per-source KVM, and every global section (window, input and hotkeys, audio, pipeline, monitor). With no config file, the app starts on a welcome screen that builds one.

## Outcome

The user sets up and changes Project X entirely from inside the app, including the first run, and never has to open YAML.

## Requirements

- R1 (parent R14): Add, edit, reorder, duplicate, disable and remove sources; edit every config.yaml section
- R2 (parent R15): No config file → welcome screen that creates config.yaml from detected capture cards and/or a remote PC
- R3 (parent R16): The panel never sends CH9329 configuration (SET_PARA_CFG or any config sync)
- R4 (epic goal): Saving is validated, atomic and round-trip checked; v1 applies by restarting the app

## Design (decided 2026-12-17)

Visual mockups: (private link)

### Entry points and hotkeys
- `input.settings_key` (new, default `"F12"`) opens the panel. `F2` feeds and `F3` apps stay the defaults; all three are configurable with the existing `parse_key_name` syntax, and are editable in the panel (Input & hotkeys).
- Top bar gets a right-aligned "⚙ Settings F12" hint (clickable, like the feeds/apps hints). The F2 list gets a last row "＋ Add or edit sources…" that opens the panel on Sources.
- Like F2/F3, the settings key is caught locally only while KVM forwarding is off; with KVM on it goes to the target.

### Panel
- Centered modal over the video, overlay style: black fill at ~235/255 opacity, 12 px corners, cyan `rgb(0,210,220)` selection, green/grey presence dots, 48 px rows at ui_scale 1.
- Sections down the left: Sources, Display, Input & hotkeys, KVM, Audio, Advanced.
- Opening it pauses KVM forwarding exactly as a feed switch does (flush pending key/button releases to the target first); closing restores the previous KVM state. egui text fields are therefore safe: nothing typed reaches the target.
- Keyboard and mouse: Tab/Shift+Tab between fields, ↑/↓ in the source list, Alt+↑/↓ reorders, Delete removes (confirm), Ctrl+S saves, Esc closes (Save / Discard / Keep editing prompt if dirty).
- Edits go to a working copy of `AppConfig`; changed fields get a cyan marker. Nothing on the winit hot path reads the working copy.

### Sources
- List in F2 order (= number-key order) with presence dots and a type tag (Card / Remote). Disabled sources are shown dimmed.
- New per-source `enabled: bool` (default `true`, omitted when true). Disabled sources are dropped when the runtime device list is built, so they are absent from F2, number keys and cycling, but their settings are kept.
- Remove (confirm, undoable until Save), Duplicate ("Name (copy)"), reorder.
- Capture card: name, device (by-id picker from `discovery::enumerate_devices` + `DeviceRegistry::suggest_new_devices`, hot-plug refresh; a configured but unplugged card stays with a grey dot), format Auto/NV12/YUYV/MJPEG, resolution presets 1080p/1440p/4K/custom, fps 30/60/custom, colour range and matrix, V4L2 controls (slider + "device default" → `null`), audio overrides.
- Remote PC: name, host, port, pairing (in-app PIN; story 7), default app and F3 apps (from the host's app list when reachable, free text otherwise), resolution, fps, bitrate, codec, KVM toggle only.

### KVM safety (R3)
- No "apply to device", no SET_PARA_CFG, no config sync. `baud_rate` only sets the host-side port speed; the field says "Must match the baud the CH9329 is already set to. Project X never writes device settings."
- Baud is a dropdown limited to `KVM_VALID_BAUD_RATES` (the `set_baud_rate` panic stays unreachable).
- Serial port picker lists `/dev/serial/by-id/*`; two sources on one port is a warning, not an error.
- `keyboard_release_delay_ms` is not consumed today and is not shown.

### Save and apply
- Validation as you type: existing `PipelineConfig/AudioConfig/KvmConfig/GameStreamConfig::validate()`, by_id XOR gamestream, plus unique non-empty names and no by-id path used twice. Save disabled while errors remain.
- Save runs off the event loop: serialize with `serde_yaml_ng` (defaults omitted) → `config.yaml.tmp` → fsync → rename → re-load with `device_manager::load_config` to prove it round-trips.
- First save keeps the hand-written file as `config.yaml.orig`; every save rotates `config.yaml.bak`. Losing YAML comments is accepted (user, 2026-12-17).
- If config.yaml changed on disk since the panel opened, warn before overwriting.
- On save: remap `state.yaml` active feed so the app returns to the same source; move `audio.per_device[old]` to the new name on rename.
- v1 applies by restart (user, 2026-12-17): footer shows "Saved · Restart now", which re-executes `$APPIMAGE` if set, else `std::env::current_exe()`, with the same arguments. Live apply is the last story.

### First run (R2)
- No config file → do not write `SAMPLE_CONFIG` and exit. Start the window with an empty in-memory config and show a welcome screen: detected capture cards (tick to add), "Add a remote PC", and "Start". Start saves config.yaml through the normal save path and restarts.
- Requires the app to run with zero sources (no-feed state: welcome / "no sources" message instead of a capture error).

## Constraints

- No `.unwrap()` in production code; no blocking on the winit hot path (save, pairing, discovery run on worker threads).
- `deny_unknown_fields` is on every config struct; the serializer must never emit unknown keys.
- Windowing tests run single-threaded under Xvfb; panel visuals are verified with the `overlay_gpu_render` PNG dump (Xvfb cannot present wgpu).
- Never touch the my-desktop AppImage or `~/.config/project-x/` without asking.

## Done when

- Every story in this epic is done, as recorded in its plan.
- Starting with no config, the user reaches a working source through the welcome screen alone.
- Adding, editing, disabling, reordering and removing a capture card and a remote PC from the panel, then Restart now, gives the expected F2 list.

## References

- parent — _bmad-output/initiative-kvm-extension/initiative-kvm-extension.md, section Requirements
- design mockups — (private link)

## Notes

- Decision: 2026-12-17 — restart-to-apply for v1; per-source `enabled` flag; settings key defaults to F12 (F2/F3/F12 all configurable); YAML comments may be lost.
- Decision: 2026-12-17 — first run shows a welcome screen instead of writing a sample config and exiting.
