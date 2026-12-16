---
title: 'GameStream Config Schema'
type: feature
ticket: 2
created: '2026-12-16'
status: complete
baseline_revision: 'ca00835c035bb012ab78c2317d01b19f4a91c441'
route: full
route_source: auto
risk: low
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/initiative-remote-stream/architecture-remote-stream.md
warnings: []
deferred:
  - summary: >-
      DeviceRegistry::save_to_config cannot round-trip a gamestream device: it writes
      by_id: "" with no gamestream block, which the new exactly-one-of validation
      rejects on reload.
    evidence: |-
      Real but latent: save_to_config has no production callers (only
      device_manager/src/lib.rs:194 and :228 tests), and DeviceMapping carries no
      gamestream knowledge, so a correct fix adds registry public surface — the
      network-feed wiring story (e.g. 1.3+) should give the registry gamestream
      awareness and fix the round-trip then.
    location: >-
      device_manager/src/registry.rs:38-66
    severity: low
---

<intent-contract>

## Intent

**Traces:** R2 (ConfigDevice accepts an optional gamestream block with defaults and exactly-one-of validation; existing configs load unchanged)

**Problem:** `ConfigDevice` can only address a local V4L2 capture card (`by_id` required); there is no config surface for a GameStream network feed from a remote PC.

**Approach:** Add an optional `gamestream: Option<GameStreamConfig>` block to `ConfigDevice` with documented defaults, make `by_id` `#[serde(default)]`, and enforce exactly-one-of `by_id`/`gamestream` in the existing config-load validation path. Consumers that open V4L2 devices skip gamestream devices with a warn log; the network feed itself is a later story.

## Boundaries & Constraints

**Always:** R2 — existing `sample_config.yaml` and old-style configs (no `gamestream` block) load unchanged. AGENTS.md rules: no `.unwrap()` in production code (validation returns structured errors); library crates log via `log`, never `println!`/`eprintln!`; one file per module; config fields missing silently fall back to defaults.

**Never:** Do not open any network connection or implement the GameStream feed (later story, e.g. 1.3+). Do not change V4L2 capture behaviour. Do not change `KvmConfig` field defaults or baud-rate validation. Do not require `kvm.serial_port` when a device is a gamestream device. Do not make `gamestream` fields fall back silently to non-default values — defaults come from `#[serde(default)]` on the new types only.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| R2 | Happy path: old-style config | YAML device with `by_id` only, no `gamestream` | Parses; `gamestream` is `None`; identical to pre-change behaviour | n/a |
| R2 | Happy path: gamestream block with all defaults omitted | YAML device with `gamestream: {host: "..."}` | `port`=47989, `app`="Desktop", `apps`=[], `resolution`=1920x1080, `fps`=60, `bitrate_kbps`=20000, `codec`=auto | n/a |
| R2 | Happy path: full gamestream block | All fields supplied (arch-doc example: Office PC) | Parses with supplied values | n/a |
| R2 | Error: neither source | Device with empty/absent `by_id` and no `gamestream` | Config load fails with a validation error naming the device | Structured error naming the device |
| R2 | Error: both sources | Device with non-empty `by_id` and a `gamestream` block | Config load fails with a validation error naming the device | Structured error naming the device |
| R2 | Error: unknown field inside `gamestream` | `gamestream: {host: ..., bogus: 1}` | Parse rejected | Parse error (`deny_unknown_fields` on `GameStreamConfig`) |
| R2 | Error: fps out of 1–240 / bitrate ≤ 0 | e.g. `fps: 0` or `bitrate_kbps: 0` | Config load fails with validation error naming the device | Structured error naming the device |
| R2 | Backward compat: repo `sample_config.yaml` | Parse the shipped file | Loads with all existing fields; validation passes | n/a |
| R2 | Consumer tolerance | Loaded config containing a gamestream device reaches V4L2-opening / registry / audio paths | Device skipped or registered without a V4L2 path; `log::warn!`; no panic | No crash |

</intent-contract>

## Code Map

- `project-x-config/src/lib.rs` — all config types. `TargetResolution` (WxH string Serialize, untagged String/map Deserialize, FromStr, zero dims rejected) and `ConfigDevice` (struct at ~line 224, literal constructor `with_defaults` at ~257). `Config`-level validation does NOT live here — per-type `validate()` methods exist (PipelineConfig, AudioConfig, KvmConfig) but device checks run in device_manager.
- `device_manager/src/config.rs` — `load_config()` is THE validation site: fatal pipeline/audio errors, warn-only per-device `kvm.validate()`, then a per-device path-exists `log::warn!` loop over `device.by_id` (~line 152) that must skip gamestream devices. `ConfigError::{ValidationError(Vec<String>), ParseError(String)}`.
- `device_manager/src/registry.rs` — `~line 31` `registry.register(device.name, device.by_id, ...)` from config; `~line 43` constructs `ConfigDevice` literally (scan result); `~line 152` writes `by_id:` when saving config.
- `cli_interface/src/main.rs` — `create_capture_for_feed` (~line 232) resolves `device.by_id`/`video_node` → V4L2 open (error string names by_id); main config-load block (~line 800) registers devices and pre-maps audio inputs by `by_id`-derived serial; `test_sample_config_parses_and_validates` (~line 1511) parses embedded sample.
- `windowing/src/kvm_manager.rs` — `~line 555` test helper builds `ConfigDevice` literally.
- `sample_config.yaml` (repo root) — shipped example; also embedded in `cli_interface` tests via `generate_sample_config`.
- `_bmad-output/initiative-remote-stream/architecture-remote-stream.md` — "Config schema" section: authoritative field list, defaults, and the Office PC example.

## Tasks & Acceptance

**Execution:**
- [x] `project-x-config/src/lib.rs` -- add `GameStreamCodec` (auto|h264|hevc|av1, lowercase serde, default auto) and `GameStreamConfig` (`deny_unknown_fields`, all fields defaulted, doc comments, `validate()` returning `Result<(), Vec<String>>` for host non-empty + fps 1–240 + bitrate > 0); add `gamestream: Option<GameStreamConfig>` to `ConfigDevice` (`#[serde(default, skip_serializing_if = "Option::is_none")]`), make `by_id` `#[serde(default)]`; update `with_defaults`; add unit tests for defaults/full block/unknown field -- R2 schema surface.
- [x] `device_manager/src/config.rs` -- extend `load_config` validation: per device, exactly one of non-empty `by_id` / present `gamestream` (fatal, error names device); run `gamestream.validate()` (fatal, names device); skip the by_id path-exists warn loop for gamestream devices -- R2 exactly-one-of.
- [x] `device_manager/src/registry.rs` -- add `gamestream: None` to the literal `ConfigDevice` construction; ensure registering a gamestream device does not fail or panic on an empty `by_id` (register with empty path, warn) -- compile fix + consumer tolerance.
- [x] `cli_interface/src/main.rs` -- `create_capture_for_feed`: gamestream device returns a clear error/skip with `log::warn!` (no V4L2 open, no panic); audio pre-mapping loop skips gamestream devices; add `gamestream: None` where `ConfigDevice` is built literally in tests -- consumer tolerance.
- [x] `windowing/src/kvm_manager.rs` -- add `gamestream: None` to the test-helper literal -- compile fix.
- [x] `sample_config.yaml` -- add commented-out gamestream device example matching the architecture doc (Office PC, kvm enabled, no serial_port) -- docs surface.
- [x] `device_manager` + `project-x-config` tests -- cover the I/O matrix rows not already unit-tested in lib.rs: neither/both rejected naming device, sample_config.yaml loads and validates, gamestream device with kvm enabled and no serial_port passes -- R2 errors + backward compat.

**Acceptance Criteria:**
- R2: WHEN a config omits the `gamestream` block and provides `by_id`, the loaded device shall be identical to pre-change behaviour and validation shall pass.
- R2: WHEN a device supplies `gamestream` with only `host`, every omitted field shall carry the documented default (47989, "Desktop", empty apps, 1920x1080, 60, 20000, auto).
- R2: WHEN a device has neither a non-empty `by_id` nor a `gamestream` block, config load shall fail with an error naming that device.
- R2: WHEN a device has both, config load shall fail with an error naming that device.
- R2: WHEN a `gamestream` block contains an unrecognised key, parsing shall reject it.
- R2: WHEN the repo `sample_config.yaml` is parsed, it shall load and validate unchanged.
- R2: WHEN a gamestream device appears in a loaded config, no V4L2-open or audio-serial code path shall panic; it shall skip with a warn log.

## Implementation Notes

- Implemented by synchronous worker subagent (runId `del_mxqmnbv4_02ls`, exit 0) per plan; full report at `/tmp/acp-delegate/del_mxqmnbv4_02ls.out`; diff snapshot `/tmp/story-1.2-diff-1314474.patch` (7 files, +550/-7).
- `GameStreamConfig` defaults via `#[serde(default = "...")]` consts; `validate()` → `Result<(), Vec<String>>` (host non-empty, fps 1–240, bitrate > 0) mirroring `KvmConfig::validate()`.
- `load_config` fatal checks via `fn validate_device_feed_source(device) -> Result<(), Vec<String>>`; errors name the device; by_id path-exists warn loop skips gamestream devices.
- `registry.rs` `register_internal` registers empty `by_id` with a `log::warn!` instead of failing, so a gamestream device resolves without panic.
- `cli_interface` `create_capture_for_feed` returns warn + Err("...video capture not yet supported") for gamestream devices before any V4L2 open; audio pre-map/add loops skip them.
- DEVIATION: removed stale monitor keys `reconnect_wait_ms`/`auto_rebind` from shipped `sample_config.yaml` — absent from `MonitorConfig` schema (deny_unknown_fields) at baseline, so the sample was unparseable before this story; removal is a semantic no-op (runtime defaults are the same values). Reported in final reply.
- POST-PLAN: added test `gamestream_device_registers_without_by_id_path_and_no_panic` (device_manager/src/config.rs) to cover matrix row 9 after the audit found it untested.
- Pre-existing warnings (not introduced): core_pipeline/src/v4l2_capture.rs unused_parens, unused imports device_manager/src/lib.rs:33, core_pipeline/src/lib.rs:877, cli_interface/src/lib.rs:99.

## Plan Change Log

- 2026-12-16: matrix audit added row-9 consumer-tolerance test post-implementation (Implementation Notes). No scope change.

## Review Triage Log

### 2026-12-16 — Review pass (quick)
- verdicts: 2 findings — high 0, medium 0, low 1, false 1, maybe-false 0
- findings:
  - `[false]` `[reject]` cli_interface/src/main.rs:265–276 video-node fallback unreachable/misleading for load_config-loaded devices — refuted: ticket explicitly mandates "exactly one of non-empty by_id or gamestream" (plan AC row "neither source"), so rejecting a by_id:""+video_node device at load is the required behavior; baseline `by_id` was a required serde field so that shape had to be explicit; the fallback branch is pre-existing defensive code, unreachable in production, and its error text cannot reach a user.
  - `[low]` `[defer]` device_manager/src/registry.rs:38–66 save_to_config writes gamestream devices as by_id:"" with no gamestream block, producing a file that fails the new exactly-one-of validation on reload — latent: no production callers (device_manager/src/lib.rs:194, :228 tests only) and DeviceMapping carries no gamestream field, so the fix would add registry public surface belonging to the later feed-wiring story; recorded in `deferred`.

## Design Notes

`GameStreamConfig` mirrors the existing hand-written-Deserialize style of `TargetResolution` only where needed; all fields use plain `#[serde(default = "...")]` with consts for the defaults (port 47989, app "Desktop", fps 60, bitrate 20000, codec auto). Range checks (fps 1–240, bitrate > 0, host non-empty) live in `GameStreamConfig::validate()` like `KvmConfig::validate()`, not in serde, so error messages name the device via the caller. `resolution` reuses `TargetResolution` directly (string form "1920x1080" or map form both work for free). The exactly-one-of check goes in `load_config` beside the existing per-device `kvm.validate()` loop — it is fatal there (like pipeline errors) because a device with no source is unusable.

## Verification

**Commands:**
- `make native-check` -- expected: workspace compiles clean
- `make native-test` -- expected: all tests pass single-threaded (read output; report pre-existing failures separately)

## Auto Run Result

Status: complete

- Summary of implemented change: `ConfigDevice` gains an optional `gamestream: Option<GameStreamConfig>` block (host required; port 47989, app "Desktop", apps [], resolution 1920x1080, fps 60, bitrate_kbps 20000, codec auto defaults; `deny_unknown_fields`; `validate()` for host/fps/bitrate). `by_id` is now `#[serde(default)]`; `load_config` fatally enforces exactly-one-of non-empty `by_id`/`gamestream` per device with errors naming the device; V4L2/registry/audio consumers skip gamestream devices with `log::warn!` and no panic; commented gamestream example added to `sample_config.yaml`.
- Files changed:
  - `project-x-config/src/lib.rs` -- `GameStreamCodec`, `GameStreamConfig` (+`validate()`), `ConfigDevice.gamestream`, `by_id` serde default, unit tests.
  - `device_manager/src/config.rs` -- fatal exactly-one-of + gamestream validation in `load_config`; by_id path-exists warn loop skips gamestream; 11 tests incl. repo-sample load.
  - `device_manager/src/registry.rs` -- `gamestream: None` in literal; empty `by_id` registers with warn instead of failing.
  - `cli_interface/src/main.rs` -- `create_capture_for_feed` skips gamestream devices (warn + structured Err, no V4L2 open); audio loops skip them; test literals fixed.
  - `windowing/src/kvm_manager.rs` -- test literal `gamestream: None`.
  - `sample_config.yaml` -- commented Office PC gamestream example; removed stale `monitor.reconnect_wait_ms`/`auto_rebind` keys (absent from schema at baseline — sample was unparseable before this story).
  - `_bmad-output/.../story-gamestream-config-schema-plan.md` -- this plan.
- Review findings breakdown: 2 findings (quick lens). Patches applied: 0 (high 0, medium 0). Rejected: 1 false — cli_interface video-node fallback "dead code" (refuted: ticket mandates exactly-one-of validation; branch is pre-existing defensive code, unreachable, bad outcome impossible). Deferred: 1 low — `DeviceRegistry::save_to_config` cannot round-trip gamestream devices (latent; no production callers; fix belongs to the feed-wiring story).
- Follow-up review recommendation: false (no patched entries this pass; patched counts by verdict: none).
- Verification performed: `make native-check` clean (only pre-existing warnings); `make native-test` single-threaded 536 passed / 0 failed across all suites; matrix audit passed — every R2 row covered by a passing test (row-9 consumer-tolerance test `gamestream_device_registers_without_by_id_path_and_no_panic` added post-delegate during audit); reviewer verified all seven R2 AC rows against the worktree.
- Residual risks: none blocking. Known latent: registry `save_to_config` round-trip lossy for gamestream devices (deferred entry above). Pre-existing warnings (unused parens/imports) untouched.