---
title: "Capture card editor and KVM fields"
type: feature
ticket: "3,4"
created: "2026-12-17"
status: done
---

# Plan — Settings card editor + add-source chooser + KVM section (tickets 3 & 4)

Branch: `feat/settings-card-editor` (base f51879c).
Scope guard: no `input_forwarder`/CH9329 changes; panel code never references
`SetConfig`/`Reset`/`GetConfig`/`build_set_config_frame`. KVM values are
read-only in the panel (design doc R3 / "KVM safety"); the panel only writes
`KvmConfig` fields that already exist in YAML (enabled, serial_port, baud,
mode) — never device configuration.

## 1. New module `windowing/src/source_editor.rs` (register in lib.rs)

Pure model + picker cache. Everything below is egui-free except the two
`render_*` fns, so the mapping logic is unit-testable.

### Choice enums + mapping (Auto → None everywhere)

- `FormatChoice { Auto, Nv12, Yuyv, Mjpg }` ↔ `Option<CaptureFormat>`
  (Auto → `preferred_format = None`).
- `ResolutionChoice { Auto, Preset(u32,u32), Custom(u32,u32) }` ↔
  `Option<TargetResolution>`; presets 1080p/1440p/4K.
- `FpsChoice { Auto, Preset(u32), Custom(u32) }` ↔ `Option<u32>`; presets 30/60.
- `controls_from_options(b, c, s, h: Option<i32>) -> Option<V4l2Controls>`:
  all four None → `controls = None`; otherwise `Some(V4l2Controls{..})` with
  per-field Options preserved ("Device default" checkbox per field).
- Audio: checkbox checked → `audio_enabled = None` (default true), unchecked →
  `Some(false)`; input device text empty → `None`.
- `ensure_kvm(dev) -> bool`: first enable creates `KvmConfig::default()`.
- `kvm_baud_options() -> [u32; 5]` = `KVM_VALID_BAUD_RATES` (combo offers only
  these).
- `kvm_serial_port(kvm) -> &str`: `serial_port` or default `/dev/ttyUSB0`.
- `shared_port_warnings(devices: &[ConfigDevice]) -> Vec<(usize, String)>`:
  every pair of *enabled* devices with KVM on that resolve to the same serial
  port gets a warning on the later index.

### Add-chooser builders (pure)

- `build_capture_device(cand: &CaptureCandidate, existing: &[String]) ->
  ConfigDevice` — enabled, `by_id = cand.by_id`, `video_node = cand.video_node`,
  `name = default_source_name(&cand.display_name, existing)`, rest
  `with_defaults` values.
- `build_remote_device(host: &str, port: u16, existing: &[String]) ->
  ConfigDevice` — enabled, `by_id = ""`, `gamestream =
  Some(GameStreamConfig { host, port, ..Default::default() })`, name derived
  from host via `default_source_name`.

### PickerCache (off-thread device discovery)

`/dev` reads must never run on the winit render thread (AGENTS.md hot-path
rule), same pattern as `config_save::spawn_save`:

```rust
pub struct PickerCache {
    pub cards: Vec<CaptureCandidate>,
    pub serial_ports: Vec<String>,
    pub loading: bool,
    rx: Option<Receiver<(Vec<CaptureCandidate>, Vec<String>)>>,
}
```

- `PickerCache::new()` spawns a `std::thread` that calls
  `pickers::capture_candidates(&[])` + `pickers::serial_port_candidates()` and
  sends both lists; `loading = true` until the reply lands.
- `PickerCache::from_channel(rx)` — constructor for tests (injected channel,
  no `/dev` access).
- `poll(&mut self) -> bool` — non-blocking `try_recv` each frame; applies the
  payload and clears `loading` when it arrives.

### Render fns

- `render_capture_editor(ui, s, dev: &mut ConfigDevice, cache: &PickerCache)
  -> bool` (true = changed): Device combo (candidates; configured ones dimmed
  "Already source N"), Format/Resolution/Fps/Range/Matrix combos, four control
  sliders with "Device default" checkboxes, audio enable + input device, and
  the KVM block below.
- `render_kvm_block(ui, s, dev, cache, warning: Option<&str>) -> bool`:
  "KVM forwarding" checkbox (creates defaults on first enable); capture cards
  only (`dev.gamestream.is_none()`): serial port combo from
  `cache.serial_ports` + free-text field, baud combo restricted to
  `KVM_VALID_BAUD_RATES`, dim hint "Must match the baud the CH9329 is already
  set to. Project X never writes device settings.", relative/absolute mode
  combo. Remote sources: checkbox + hint "Input goes over the stream; no
  serial port needed". `warning` shown amber (warn only, never blocks save).

## 2. `windowing/src/settings_panel.rs`

- `SourcesUi` gains `chooser: Option<AddChooser>` and the panel gains
  `pickers: PickerCache` (refreshed on `open()`; polled non-blocking in
  `render()`; "Refresh" button in the chooser re-spawns).
- `render_source_detail`: replace the "Card settings — coming in the next
  story" placeholder with `source_editor::render_capture_editor` (capture
  cards) / a remote-PC editor (host + port fields, port default 47989). Call
  `mark_edited()` when the render fn reports a change.
- `SourcesAction::Add` opens the chooser instead of `add_placeholder`:
  - "Add capture card": candidate list; unconfigured+connected selectable,
    configured dimmed "Already source N"; Add → `build_capture_device`, push,
    select, `mark_edited()`.
  - "Add remote PC": host + port (default 47989) fields; Add →
    `build_remote_device`, push, select, `mark_edited()`.
  - Cancel closes the chooser.
- `Section::Kvm` arm in `render_content`: read-only table of enabled sources
  with KVM on (name, serial port, baud) + `shared_port_warnings` lines + note
  "Project X never writes CH9329 settings." Returns `false`.
- `sources_list::add_placeholder` + `NEW_SOURCE_NAME` stay (Duplicate/other
  callers untouched) but the Add path no longer uses them; panel tests that
  asserted placeholder behaviour are rewritten for the chooser.

## 3. Tests (pure functions; no egui interaction)

In `source_editor.rs`:
- Format/Resolution/Fps: Auto → None; preset → Some; custom → Some.
- Controls: all-None → `controls == None`; single Some → `Some(V4l2Controls)`
  with the other fields None.
- Audio mapping: checked → None, unchecked → Some(false).
- `ensure_kvm` creates defaults once, keeps edits after.
- `kvm_baud_options` ⊆ `KVM_VALID_BAUD_RATES` (and equal).
- `shared_port_warnings`: same-port pairs flagged, disabled KVM excluded,
  distinct ports clean.
- `build_capture_device`: enabled, by_id set, unique name, no
  `validate_all` errors for a non-empty by_id.
- `build_remote_device`: enabled, empty by_id, gamestream present, host-named,
  passes `validate_all` gamestream checks.
- `PickerCache::poll` with an injected channel: empty → false/None; pushed
  payload → applied + loading cleared.

In `settings_panel.rs`: update `removing_the_last_row_selects_the_new_last`
and `add_source_is_disabled_and_blocks_save_via_validation` (placeholder-era)
to chooser-era behaviour; add chooser add/cancel tests driving
`apply_sources_action` + the pure builders.

## 4. GPU snapshot — `windowing/tests/overlay_gpu_render.rs`

Copy `settings_sources_section_reaches_pixels` →
`settings_card_editor_reaches_pixels`: config with a capture source that has
KVM enabled, select it, render the panel, write `settings-card-editor.png`
under `OVERLAY_SNAPSHOT_DIR` (default `/tmp/claude-1000/png`), assert bright
(text) pixels are drawn so nothing is blank/clipped.

## 5. Verification

`make native-check` then `make native-test` until green, including
pre-existing tests. No `.unwrap()` in production code; `log` crate only; no
new dependencies (device_manager + project-x-config already in
windowing/Cargo.toml). Commits end with
`Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.