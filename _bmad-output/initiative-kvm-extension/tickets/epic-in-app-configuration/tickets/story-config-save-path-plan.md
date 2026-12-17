---
title: "Config save path, enabled flag and validate_all"
type: story
ticket: "0"
epic: epic-in-app-configuration
created: "2026-12-17"
status: in-progress
---

## Implementation Plan

Pure logic, no UI. Story 0 of epic 8 (in-app configuration). Design:
`../epic-in-app-configuration.md` ("Save and apply" section).

### 1. `project-x-config/src/lib.rs`

- `ConfigDevice`: new `pub enabled: bool` field — `#[serde(default = "default_true")]`,
  `#[serde(skip_serializing_if = "is_true")]` so `enabled: true` is never emitted.
  Helpers `fn default_true() -> bool` and `fn is_true(b: &bool) -> bool`.
  `ConfigDevice::with_defaults` sets `enabled: true` (the struct has no `Default` derive).
- `pub struct FieldError { pub path: String, pub message: String }`.
- `AppConfig::validate_all(&self) -> Vec<FieldError>` — collects, never panics:
  - `pipeline.validate()` → path `"pipeline"`
  - `audio.validate()` → path `"audio"`
  - per device `i`: `kvm.validate()` (if `Some`) → `"devices[i].kvm"`;
    `gamestream.validate()` (if `Some`) → `"devices[i].gamestream"`;
    exactly-one-of non-empty `by_id` XOR `gamestream` → `"devices[i]"`;
    non-empty name → `"devices[i].name"`
  - cross-device: unique non-empty names (case-sensitive) → `"devices[i].name"`;
    no non-empty `by_id` used by two devices → `"devices[i].by_id"`
- `AppConfig::active_device_indices(&self) -> Vec<usize>` — indices of enabled devices.

### 2. `device_manager/src/config.rs`

- `pub enum SaveError { Invalid(Vec<FieldError>), Io(String), RoundTrip(String) }`
  with `Display` + `std::error::Error`.
- `pub fn save_config(path: &Path, cfg: &AppConfig) -> Result<(), SaveError>`:
  1. `validate_all` non-empty → `Invalid`;
  2. `serde_yaml_ng::to_string` (serialization failure → `Io`, original untouched);
  3. if `path` exists: copy to `<path>.orig` when that sibling is absent (first save
     preserves the hand-written file), else copy to `<path>.bak` (overwrite);
  4. write `<path>.tmp`, `File::sync_all`, `rename` over `path` (atomic);
  5. re-load via `load_config`; failure → `RoundTrip(msg)`.
- `pub fn remap_active_feed(old_names: &[String], new_names: &[String], active: Option<usize>) -> Option<usize>`
  — maps the active source by name to its new index; `None` when removed/renamed
  (rename is removal). Indices are over enabled sources.
- `pub fn rename_audio_key(cfg: &mut AppConfig, old: &str, new: &str)` — moves
  `cfg.audio.per_device[old]` to `new` (no-op when `old` absent).
- `pub struct ConfigFingerprint { mtime: Option<SystemTime>, hash: u64 }`,
  `fingerprint(path) -> ConfigFingerprint` (std `DefaultHasher` over file bytes),
  `changed_since(path, &ConfigFingerprint) -> bool` (mtime or content hash differs).

### 3. `cli_interface/src/main.rs` + `sample_config.yaml`

- After `load_config`, `let mut config` + `config.devices.retain(|d| d.enabled)` with an
  `info!` log of skipped count — disabled sources are absent from F2/number keys/cycling.
- One comment line documenting `enabled: false` in the device block of both
  `sample_config.yaml` and the `SAMPLE_CONFIG` const (kept parseable; existing test
  `test_sample_config_parses_and_validates` must pass).

### 4. Compile fixes required by the new field

- `device_manager/src/registry.rs` `save_to_config` literal: add `enabled: true`.
- `windowing/src/kvm_manager.rs` test helper `make_test_device`: add `enabled: true`
  (one-line compile fix only — no windowing/KVM logic touched).

### 5. Tests

`project-x-config` (lib.rs tests): enabled default/serde behavior (`enabled: true` not
emitted, `false` emitted, omitted → true); every `validate_all` rule produces a
`FieldError` with the right path; `active_device_indices` excludes disabled devices.

`device_manager` (config.rs tests, `tempfile` already a dev-dependency):
- round-trip `sample_config.yaml` through `save_config` → `load_config`, compare
  devices/pipeline/input fields and serialized YAML;
- first save writes `.orig` (hand-written content), second writes `.bak`;
- save into non-writable path (chmod 0o555 dir, and missing parent) → `Err`, original
  file unchanged;
- `validate_all` errors on a saved-then-reloaded broken config;
- `remap_active_feed`: reorder, removal, rename-is-removal, `None`/out-of-range;
- `rename_audio_key`: move, missing-old no-op;
- `ConfigFingerprint`: unchanged file false; modified content true; same-mtime content
  edit true; missing file true.

### Verification

`make native-check` then `make native-test` (single-threaded; read output, not just exit
code). Plain `cargo` forbidden. `input_forwarder` and CH9329 code untouched.

## Dev Agent Record

(to be filled on completion)
