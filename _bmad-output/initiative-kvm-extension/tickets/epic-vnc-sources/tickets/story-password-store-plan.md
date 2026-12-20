---
title: 'Password store'
type: feature
ticket: 4
created: '2026-12-20'
status: in-progress
baseline_revision: 'b03206f99f263c713db39cdc715160428effe625'
route: full
route_source: pinned
risk: medium
review: ''
review_source: ''
lenses_ran: []
review_loop_iteration: 0
context: [AGENTS.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** E09-REQ-14, E09-REQ-15, E09-REQ-16, E09-REQ-17, INV-1, INV-3

**Problem:** VNC, SPICE and RDP sources need a password, and none may ever land in `config.yaml` or a log.

**Approach:** A small module saves, reads and removes one password per source, keyed by a stable source id, in the freedesktop Secret Service (system keyring) by default or in a private file the user chose. The settings panel and drivers use it from story 9.2 onwards; nothing calls it yet.

## Boundaries & Constraints

**Always:**
- INV-1 — the module's calls may block (keyring unlock prompt); its documentation says so and nothing on the event-loop thread calls it.
- INV-3 — no password in logs, errors, `Debug` or `Display` output.
- Keyring entries use the service name `pouncelot` (`app_paths::APP_ID`) from the start.
- Paths come from `device_manager/src/app_paths.rs`.

**Never:**
- Falling back from keyring to file by itself (E09-REQ-16): a keyring failure is an error the caller shows.
- A UI, editor field or driver change (story 9.2), or any VNC code (9.5).
- Pulling `tokio` into the build for this module.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| E09-REQ-15 | Save then read, file store | save `id-a` "s3cret", new store instance, load `id-a` | `Some("s3cret")` | No error |
| E09-REQ-15 | File permissions | after any save | file mode 0600, replaced whole through a temp file and rename | No error |
| E09-REQ-15 | Missing entry | load `id-b` never saved | `None` | No error |
| E09-REQ-15 | Remove | save, remove, load | `None`; other ids untouched | Removing a missing id is not an error |
| E09-REQ-16 | No keyring service | keyring store, no Secret Service on the session bus | distinct "keyring unavailable" error; no file is written | Error names the problem, never the password |
| E09-REQ-17 | Store choice is the default | config with no `secrets` section saved | `config.yaml` has no `secrets` key and no password | No error |
| E09-REQ-17 | Store choice is file | `secrets: {store: file}` | loads and round-trips | No error |
| INV-3 | Debug and errors | `format!("{:?}")` / `{}` of the password type and of every error | contain no password text | — |
| E09-REQ-14 | Rename | source renamed, id unchanged | password still found by id | No error |

</frozen-after-approval>

## Code Map

Lines checked at dc8d11a.

- `device_manager/src/app_paths.rs` -- `APP_ID` 31, `default_config_dir` 66, `gamestream_dir` 82. Add the secrets file path here (`secrets.yaml` in the config dir, following `$XDG_CONFIG_HOME` like `gamestream_dir`).
- `gamestream_client/src/identity.rs` -- `KEY_MODE` 33 and `write_file` 276: the 0600 temp-file-and-rename pattern to copy (device_manager must not depend on gamestream_client).
- `device_manager/Cargo.toml` -- add dependencies here, never the root.
- `pouncelot-config/src/lib.rs` -- `ConfigDevice` 224 (add an optional stable `id`), `AppConfig` ~1117 with `deny_unknown_fields` on it and its sections (keep it), `ConfigDevice::with_defaults`.
- `windowing/src/live_apply.rs` -- `same_pipeline_config` (~476+) must treat `id` as non-pipeline, and `every_device_field_is_classified` (~1271) must name it; the section test for unlisted top-level sections must accept a new `secrets` section as restart-free or restart-only consistently (pick restart-only, the default for unlisted sections).

## Tasks & Acceptance

**Execution:**
- [x] 1. `pouncelot-config/src/lib.rs` -- add `id: Option<String>` to `ConfigDevice` (skipped when `None`) with `ensure_id()` that sets a random 128-bit hex id when missing, and `AppConfig.secrets: SecretsConfig { store: SecretStoreKind }` (`keyring` default, `file`), skipped on save while it is the default -- E09-REQ-14, 17. Update every `ConfigDevice` literal the compiler reports and `windowing/src/live_apply.rs` as in the Code Map. Tests for the two config rows.
- [ ] 2. `device_manager/src/secret_store.rs` (new; register in `lib.rs`), `device_manager/src/app_paths.rs`, `device_manager/Cargo.toml` -- `Password` (redacted `Debug`/`Display`, zeroed on drop), `SecretStore` with `save`, `load`, `remove` for both kinds, and `SecretError` -- E09-REQ-14, 15, 16. Tests for every matrix row; the keyring rows run against a session bus address that does not exist, so no real keyring is touched.

**Acceptance Criteria:**
- E09-REQ-16: IF the keyring call fails for any reason, THEN the error shall say whether the keyring is missing, locked or refused, and no file shall be created.
- INV-1: The module documentation shall state that calls may block and must run off the event-loop thread.

## Implementation Notes

## Plan Change Log

## Review Triage Log

## Design Notes

- **Library:** `keyring` 4.2.0 with `default-features = false` and only its zbus Secret Service store (crate `zbus-secret-service-keyring-store`, `crypto-rust`). Check with `cargo tree -p device_manager -i tokio` that it adds no `tokio`; if the zbus store needs one, use the async-io runtime feature instead. If the keyring 4 API makes this awkward, `secret-service` 6 used directly is acceptable; record the choice in Implementation Notes.
- **Keyring entry:** service `pouncelot`, account = source id. Label "Pouncelot source password".
- **File store:** YAML map `id -> password` at the path from `app_paths`, mode 0600, written whole through a temp file and rename (copy the `identity.rs` pattern, including fixing the mode after open because of the umask). Read refuses a file whose mode is wider than 0600 with an error that names the path, never fixing it silently.
- **Id:** `ensure_id()` is called by the editor when it first saves a password (9.2). Generating with `rand` (already in the lock file) is fine.

## Verification

**Commands:**
- `make native-check` -- expected: no errors
- `make native-test` -- expected: all tests pass (windowing tests need `DISPLAY=:99` with Xvfb running)
- `cargo tree -p device_manager -i tokio` (with `CARGO_TARGET_DIR=target/host`) -- expected: tokio not pulled in by the new dependency

**Manual checks (if no CLI):**
- On my-workstation: a test binary or test marked `#[ignore]` saves, reads and removes one entry in the real keyring (run with `--ignored`); the entry shows up under "pouncelot" in KDE Wallet while it exists.
