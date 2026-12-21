---
title: 'Password store'
type: feature
ticket: 4
created: '2026-12-20'
status: in-review
baseline_revision: 'b03206f99f263c713db39cdc715160428effe625'
route: full
route_source: pinned
risk: medium
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 1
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
- [x] 2. `device_manager/src/secret_store.rs` (new; register in `lib.rs`), `device_manager/src/app_paths.rs`, `device_manager/Cargo.toml` -- `Password` (redacted `Debug`/`Display`, zeroed on drop), `SecretStore` with `save`, `load`, `remove` for both kinds, and `SecretError` -- E09-REQ-14, 15, 16. Tests for every matrix row; the keyring rows run against a session bus address that does not exist, so no real keyring is touched.

**Acceptance Criteria:**
- E09-REQ-16: IF the keyring call fails for any reason, THEN the error shall say whether the keyring is missing, locked or refused, and no file shall be created.
- INV-1: The module documentation shall state that calls may block and must run off the event-loop thread.

## Implementation Notes

- 2026-12-20, tasks 1+2 (task 1 in 820b676, task 2 in the commit that carries these notes):
  - **Library choice (Design Notes):** `keyring` 4.2.0 with its `v1` feature, plus `keyring-core` 1.0 named directly (the labelled entry `Entry::new_with_modifiers` and the `Error` variants) and `secret-service` 5.2 named directly (error downcasting only, `default-features = false`). On Linux the `v1` feature resolves to exactly the zbus Secret Service store the Design Notes ask for -- `zbus-secret-service-keyring-store` 1.0.1 with `crypto-rust`; the apple/windows stores `v1` also names in keyring's manifest are target-gated off there (`cfg(target_os = ...)` in keyring's Cargo.toml), confirmed with `cargo tree -p device_manager`. `secret-service` stays at 5.2, not 6: the downcast to `secret_service::Error` only matches the crate version keyring's store was built against.
  - **`cargo tree` result (Verification):** `CARGO_TARGET_DIR=target/host cargo tree -p device_manager -i tokio` -> `error: package ID specification "tokio" did not match any packages`, i.e. no tokio runtime is pulled in; the zbus store runs on the async-io/blocking stack only.
  - **Lock-file repair:** adding the zbus stack made cargo re-resolve `bindgen` 0.73.2 onto `syn` 3.0.10, which no longer type-checked against `prettyplease` 0.2.37 (syn 2): E0277 `the trait bound \`syn::file::File: syn::parse_quote::ParseQuote\` is not satisfied` at bindgen's lib.rs:1017, breaking `make native-check`. `prettyplease` cannot move to 0.3.0 (`wit-bindgen-rust-macro` 0.51.0 requires `^0.2.20`), so the two zbus dependencies that pulled syn 3 were pinned back with `cargo update -p async-recursion --precise 1.1.1` and `cargo update -p async-trait --precise 0.1.89`; bindgen is back on syn 2.0.117 and the whole workspace compiles.
  - Keyring errors are classified by downcasting the wrapped `secret_service::Error`: `Locked`/`NoResult` -> locked, `Prompt`/`PromptDisconnected` -> refused, `Unavailable` -> unavailable, anything else -> failed; the one-time store-initialisation failure (`NoDefaultStore`) quotes `keyring::Entry::store_status()` as the reason. The no-service tests point `DBUS_SESSION_BUS_ADDRESS` at a nonexistent socket, so no real keyring is touched; the real-keyring round trip is `#[ignore]`d and was not run here (manual check on a desktop session).
  - The file-mode refusal checks the group/other bits (`mode & 0o077`): a file wider than 0600 is refused with its path and never fixed silently; a narrower owner-only mode is not "wider" and stays usable.
  - Tests: device_manager 123 passed / 1 ignored; `DISPLAY=:99 make native-test` all 27 suites green (windowing 559, pouncelot-config 41, core_pipeline 193, cli_interface 43, ...); `make native-check` clean.

- 2026-12-20 (orchestrator): manual check passed on my-workstation: `real_keyring_round_trip` (run with `--ignored`) saved, read and removed an entry in KDE Wallet.

- 2026-12-21, review fixes A–L (one commit each, in order):
  - **A** `d1c48c1`: the file store now creates the config folder before the first save — `write_file_map` creates `path.parent()` with mode 0700 (`DIR_MODE`, same pattern as `gamestream_client/src/identity.rs`) when it does not exist. Test `file_store_creates_a_missing_parent_folder` saves into a nested folder that does not exist and checks the folder mode.
  - **K** `d1c48c1`: the no-service test builds its path from `app_paths::secrets_path()` (under a test `XDG_CONFIG_HOME`) instead of the literal "pouncelot".
  - **C** `b3478c7`: `classify_source` maps `secret_service::Error::NoResult` (no default collection, secret-service 5.2) to `KeyringUnavailable`, not locked. Transport-level `Zbus` errors also map to unavailable — secret-service's `handle_conn_error` misses `zbus::Error::Connection`, so a dead bus used to surface as "failed" once the store was built directly (E).
  - **J** `b3478c7`: `KeyringFailed`'s message is now "keyring refused the request: <library reason>"; the INV-3 test still covers it.
  - **I** `b3478c7`: new test `classify_source_maps_secret_service_errors` unit-tests `classify_source` with constructed `Locked` / `Prompt` / `PromptDisconnected` / `NoResult` / `Unavailable` values (wrapped in `keyring_core::Error` variants, no D-Bus).
  - **E** `b761173`: the store no longer relies on keyring's `v1` default store, whose first connection result is cached in a process-wide `LazyLock` (a keyring that was not running at first use stayed unavailable until restart). `device_manager` now depends on `zbus-secret-service-keyring-store` 1.0.1 directly (`crypto-rust`); `SecretStore` builds and holds a `KeyringStore` (`OnceLock`, success cached only) behind a `connect: fn() -> Result<Arc<KeyringStore>, SecretError>` seam, and retries connecting on every operation after a failure. The `keyring` crate is gone from `device_manager/Cargo.toml`; `cargo tree -p device_manager -i keyring` and `-i tokio` both report no match. `keyring_without_service_is_an_error_and_writes_no_file` still passes; new test `keyring_connect_is_retried_after_a_failure` counts connect attempts through the seam (save/load/remove each retry, no D-Bus).
  - **G** `fdc7c95`: plain `String` password copies — file map values, the file text, the serialised contents and the keyring load result — are held in `zeroize::Zeroizing` (zeroize gains the `serde` feature so the file map deserializes straight into it).
  - **H** `2c610e3`: the tests' `DBUS_SESSION_BUS_ADDRESS` / `XDG_CONFIG_HOME` overrides go through an `EnvVarGuard` whose `Drop` restores the old value, so a failed assertion no longer leaks them into the rest of the run.
  - **L** `a80d344`: `pub use secret_store::{Password, SecretError, SecretStore};` added at the `device_manager` crate root like the other modules (`SecretStoreKind` lives in `pouncelot-config`).
  - **D** `4739b2d`: `windowing::sources_list::duplicate` sets `id = None` on the copy (keeping the original's id would make both sources share one password; `ensure_id` gives the copy a fresh one on first save), and `pouncelot_config::AppConfig::validate_all` now reports two sources with the same id (`devices[i].id`). Tested on both sides (`duplicate_clears_the_password_store_id`, `validate_all_reports_duplicate_source_ids`).
  - **F** `085eacc`: `windowing::live_apply` treats the source `id` like `name` — `restart_reasons` excludes it from the capture-settings catch-all and the non-live path of `merge_live_with` copies it into the baseline — so an id-only change no longer reports a "capture settings" restart. Tested through `plan_with` on both paths (`id_only_change_needs_no_restart`).
  - Tests run for the edited files only: device_manager lib (126 passed, 1 ignored), pouncelot-config lib (42 passed), windowing `sources_list` (12), `live_apply` (64 + 11 `window::tests::live_apply_*`), `settings_panel` (46, exercises `duplicate`); windowing tests on a self-started Xvfb `:99`, stopped after. `cargo check --workspace --all-targets` clean. The pre-existing `unused import: std::io::Write` warning at `device_manager/src/lib.rs:49` (test module) is not from these changes.

## Plan Change Log

## Review Triage Log

Pass 1 (lens quick, run by Opus, Qwen and Helium). Counts: medium 4, low 7, false 1.

| # | Source | Finding | Verdict | Route | Evidence / action |
|---|---|---|---|---|---|
| A | Helium+Opus | File store fails when the config folder does not exist yet | medium | patch | `write_file_map` never creates the parent; `identity.rs` does. Create it (mode 0700) before writing |
| B | Helium | `Corrupt` error may carry the password from a bad file | false | reject | Tried serde_yaml_ng 0.10: invalid-type errors name only the type and position (`invalid type: sequence, expected a string at line 1 column 4`) |
| C | Helium | `NoResult` reported as "locked" | low | patch | secret-service 5.2 returns it when there is no default collection: report as missing/unavailable |
| D | Opus | Duplicating a source copies its `id`, so two sources share one password | medium | patch | `sources_list.rs:126` clones the device; clear `id` on the copy, and `validate_all` rejects two sources with the same id |
| E | Opus | A failed first keyring connection is cached by keyring v1 for the whole process | medium | patch | `keyring` 4.2 `v1.rs` keeps the store result in a `LazyLock`; build the zbus store ourselves and retry the connection on a later call after a failure |
| F | Opus | An id-only change asks for a restart when sources do not apply live | medium | patch | `restart_reasons` catch-all and `merge_live_with` ignore `id`; treat `id` like name; add a test |
| G | Opus | Plain `String` copies of the password are not zeroed | low | patch | Use `Zeroizing` for the file map, file text and keyring result |
| H | Opus | Tests change env vars without restoring them on failure | low | patch | Restore through a guard that runs on drop |
| I | Opus | Locked/refused mapping has no test | low | patch | Unit-test `classify_source` with constructed errors |
| J | Qwen | Other keyring failures name none of missing/locked/refused | low | patch | Make `KeyringFailed`'s message say the keyring refused the request and include the library's reason; that covers "refused" for the remaining cases |
| K | Qwen | Test builds the config path from the literal "pouncelot" | low | patch | Use `app_paths` |
| L | Qwen | `secret_store` types not re-exported at the crate root | low | patch | Follow the crate's re-export convention |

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
