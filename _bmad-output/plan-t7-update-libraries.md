---
title: 'Update libraries (T7: items 3.1 to 3.7)'
type: chore
ticket: 'T7'
created: '2026-12-28'
status: built
baseline_revision: '0d25529'
route: 'full'
route_source: 'pinned'
risk: 'high'
review: 'thorough'
review_source: 'pinned'
lenses_ran: ['blind-hunter', 'verification-gap', 'intent-alignment', 'edge-case-hunter']
review_loop_iteration: 0
context: ['AGENTS.md', '_bmad-output/initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md']
---

## Intent

**Traces:** step 3, items 3.1 to 3.7 of the tidy-sound-platforms initiative (T7).

**Problem:** Several direct dependencies are two or more majors behind, `heapless` carries advisories through IronRDP's smart-card path, the image toolchain is 1.95 against newest 1.101.0, dav1d is 1.5.5 against 1.6.0, and the CI actions are old.

**Approach:** One commit per item group, safe work first: routine update, chrono removal, the big jumps in small groups with behaviour checks, then toolchain, build scripts, submodule, then read-only research.

## Boundaries & Constraints

**Always:**
- Keep the IronRDP `=` pins (`crates/rdp_client/Cargo.toml:12-17`) and the root `[patch.crates-io]` vnc-rs entry (`Cargo.toml:30-31`) in task 1.
- Randomness for keys, tokens and IDs must stay OS-seeded (`rand::rng()` reseeds from `SysRng`).
- Passwords saved by the old keyring store must still be found by the new one.
- Telemetry timestamps must keep the exact text of `%Y-%m-%dT%H:%M:%S%.3fZ`, UTC.
- Each task is its own commit; run `make ci-local`, `make check-windows`, `make check-macos` before pushing.

**Never:**
- Touch wgpu/egui (3.8) or cpal 0.18 (item 5.1); out of scope.
- Change the CH9329 config path.
- Fill the new pairing fields with real values; they stay null/null/0.
- Run `cargo fmt` over whole files; no `.unwrap()` in production code.

## I/O & Edge-Case Matrix

| ID | Scenario | Expected Behavior | Error Handling |
|----|----------|-------------------|----------------|
| SEC-1 | Password saved by zss store 1.0.1, read after update to 2.0.0 | Found and decrypted; search attributes identical | NoEntry maps to Ok(None) as before |
| TIME-1 | Telemetry timestamp with the feature on | Same text `YYYY-MM-DDTHH:MM:SS.mmmZ` UTC | none |
| PATH-1 | dirs 7 paths on all three systems | config_dir/data_local_dir/cache_dir/home_dir identical to 6.0.0 | none |
| RAND-1 | gamestream_client identity key | Key bytes from OS-seeded CSPRNG | none |
| SIG-1 | SIGINT/SIGTERM via stop_signals | Shutdown sent as before | poison handling unchanged |
| WS-1 | Incus console websocket over rustls | Connects; Error::Http/Io mapping unchanged | 401/403 still Refused |
| FILE-1 | Config reload with notify 9 events | Same filter: skip Access, match file name | Error::new(PathNotFound) still constructs |

## Code Map

- `crates/device_manager/src/secret_store.rs` -- keyring use; classify() at :464-477
- `crates/device_manager/src/app_paths.rs` -- dirs uses
- `crates/core_pipeline/src/telemetry.rs:173` -- the only chrono use; `crates/input_forwarder/Cargo.toml:13` -- chrono declared, unused
- `crates/cli_interface/src/startup/stop_signals.rs:13-18` -- signal-hook; `crates/windowing/src/settings/config_watch.rs:78-102` -- notify
- `crates/incus_client/src/api.rs:404,436-447` -- tokio-tungstenite
- `crates/incus_client/src/tls.rs:183`, `crates/gamestream_client/src/test_support.rs:50-54`, `crates/rdp_client/tests/certificate.rs:102-103` -- rcgen
- rand: `gamestream_client` `identity.rs:145,183`, `http.rs:267`; `device_manager/src/private_file.rs:54` and tests in `secret_store.rs`; `pouncelot-config/src/lib.rs:348`. `host.rs` + `error.rs:100,219` -- quick-xml
- `Dockerfile:56`, the Rust version at `.github/workflows/build.yml:69-70,114` and in `docs/building.md`, `docs/architecture.md`, `scripts/build-ffmpeg.sh:18-19`, `.github/workflows/build.yml`, `crates/gamestream_client/src/pairing.rs:132` -- tasks 7 to 9

## Tasks & Acceptance

**Execution:**
- [x] `Cargo.lock` -- `cargo update` inside present limits (3.1) -- drops old quick-xml 0.39.4; keep IronRDP pins and vnc-rs patch; check bindgen builds with the new syn
- [x] `crates/input_forwarder/Cargo.toml`, `crates/core_pipeline/Cargo.toml`, `crates/core_pipeline/src/telemetry.rs` -- remove chrono (3.4): delete the unused dep, replace :173 with a hand-written UTC formatter, unit-test against known epoch values
- [x] member `Cargo.toml`s -- dirs 7, signal-hook 0.4, png 0.18 (3.5 group A); expect no code change (Cursor satisfies the new Decoder bounds)
- [x] `crates/windowing/Cargo.toml` -- notify 9 (3.5 group B); config_watch.rs should compile as-is; run windowing tests
- [x] member `Cargo.toml`s + rcgen/rand sites -- rcgen 0.14, tokio-tungstenite 0.30, rand 0.10, quick-xml 0.43 (3.5 group C): rename `key_pair` to `signing_key` at the three rcgen sites; `use rand::RngCore` to `use rand::Rng` (methods unchanged)
- [x] `crates/device_manager/Cargo.toml` -- secret-service 6 and zss store 2 (3.5 group D), keep `features = ["crypto-rust"]`; test SEC-1 in a container with a throwaway D-Bus session and keyring (old build saves, new build reads)
- [x] `Dockerfile` , `.github/workflows/build.yml`, `docs/` -- toolchain 1.95 to 1.101.0 (3.2), in the image and in the Windows and Mac jobs; rustup itself stays unless the toolchain needs a newer one; fix new clippy errors. Built in `pouncelot-build-t7`, never over the shared images
- [x] `scripts/build-ffmpeg.sh`, `.github/workflows/build.yml` -- dav1d 1.6.0 and newer actions (3.6); keep major-tag pins (`@v7`), softprops by commit hash, `permissions` untouched; read the release notes of every major jumped
- [x] moonlight-common-c submodule, `crates/gamestream_client/src/pairing.rs` -- bump submodule (3.3); add expectedServerId/serverAddress/httpsPort to the PAIRING_CONFIG literal as null/null/0
- [x] none -- heapless research (3.7), read-only: can our RDP login reach IronRDP's smart-card path, and can that feature be left out; findings into this plan under `## Smart card research (3.7)`, with `bmad-deep-recon`, no code

**Acceptance Criteria:**
- WHEN all tasks land, the system shall build and pass tests with `make ci-local`, `make check-windows`, `make check-macos` on Rust 1.101.
- WHEN a password was saved before the keyring update, the system shall load it (SEC-1).
- WHEN telemetry reports are sent, the system shall emit timestamps with the identical text (TIME-1).
- WHEN SIGINT or SIGTERM arrives, the system shall shut down as before (SIG-1).
- WHEN pairing runs against a real Sunshine computer, the system shall pair as before with the new identity fields left empty.

## Implementation Notes

- Approval: the planning thread's brief (owner asleep, "continue with the tasks") stands for checkpoint 1. Easy-to-undo choices are listed in the report.
- Images: `pouncelot-build-public` before task 7, `pouncelot-build-t7` from task 7 on. Take commands from `make -n`.
- Tests at the start: 1847 passed, 57 ignored.
- The two new timestamp tests (3.4) are behind the `telemetry` feature, so `cargo test --all` does not run them; `cargo test -p core_pipeline --all-features` does (120 passed).
- SEC-1 done in a container with a throwaway D-Bus session and gnome-keyring: a password saved by the old build is found by the new one, and the other way round (so the update can be taken back). `zbus` 6 brings its own runtime (`zruntime`) in place of the async-io one.
- rand 0.9 stays in the lock file beside 0.10 (IronRDP needs it), quick-xml 0.41 beside 0.43 (`wayland-scanner`).
- png 0.18 made `output_buffer_size` optional: one small change in `welcome.rs`.
- `cargo deny` and `cargo audit` are neither installed nor in the image, so there is no before/after comparison.
- 3.3, read before planning: the library's new server identity check runs only when `expectedServerId` is set. With null the pairing state machine and the stored host certificate are as before (`Pairing.c` gains 461 lines and loses 2). So 3.3 stays in; using the check is an open question for the owner.

- Final run on the finished tree: the `ci-local` commands (1847 passed, 57 ignored, as at the start), `check-windows`, `check-macos`, `check-source-kinds.sh`, the AppImage and the Windows zip all pass. The AppImage still needs glibc 2.35 at most and bundles the same libraries as T6b's. A debug build under Xvfb shut down cleanly on SIGTERM.
- The review patch that put egui and wgpu back also moved `bindgen` to `syn` 2, which does not compile; only the final run caught it. Fixed in its own commit: after any `cargo update`, compare the lock file's dependency choices, not only its versions.

## Plan Change Log

- 2026-12-28: scope added by the planning thread after the pull request was open. The Mac build failed on `vnc_input_switch_away_and_back_releases_everything`. Cause: the refresh request's stop arm in the VNC driver released nothing (older than T7). Fixed with a test. Measured on a throwaway branch (deleted), 150 runs per commit on GitHub's Mac: before the update 150 passed (2 runs took the faulty path, where no check followed), after it 149 passed and 1 failed on that path, with the fix 150 passed. Too rare to compare rates.

## Review Triage Log

Lenses: adversarial, verification gaps and intent alignment by Gemini Helium; edge cases by Qwen (medium). Qwen's edge-case result was empty (`[]`) after comparing the library sources, the test dates and the action inputs.

| # | Lens | Finding | Verdict | Route | Evidence |
|---|------|---------|---------|-------|----------|
| 1 | adversarial | `licenses/ffmpeg/NOTICE` still names dav1d 1.5.5 | medium | patch | The AppImage ships this file (`build-appimage.sh:120`). Version, address and checksum updated. |
| 2 | adversarial | Windows stays on dav1d 1.5.5 | false | rejected | 1.5.5 is the newest MSYS2 package; said in the commit. |
| 3 | adversarial | Actions pinned by floating tag, Windows job image unpinned | false | rejected | The intent says to keep the way actions are pinned; the image is older than this change. |
| 4 | adversarial | `as_secs() as i64` can wrap in the timestamp function | false | rejected | No `SystemTime` on these systems holds more than `i64::MAX` seconds. |
| 5 | adversarial | Keyring error comment still describes secret-service 5.2 | low | patch | 6.0.0 returns `NoResult` for a missing default collection as 5.2 did (`lib.rs:222-227`); version number dropped from the comment. |
| 6 | adversarial | New status `LI_PS_SERVER_ID_MISMATCH` is not mapped | false | rejected | It cannot happen while `expectedServerId` is null. |
| 7 | adversarial | The new CMake link of libssl may be missing | false | rejected | `build.rs` probes `openssl` (libssl and libcrypto); the AppImage already bundles `libssl.so.3`; all builds link. |
| 8 | adversarial | tungstenite 0.30 may log the console secret above Debug | false | rejected | Its only `warn!` calls are about redirects without `Location` and certificate loading. |
| 9 | adversarial | No `rust-version` in the manifests; docs say 1.101 | false | rejected | There was none before; the image and jobs pin the version. |
| 10 | gaps | No test sends SIGINT/SIGTERM | low | defer | Older than this change. Tried by hand, see Implementation Notes. |
| 11 | gaps | No test checks the full `dirs` paths | low | rejected | The 6.0.0 to 7.0.0 source differs only in Windows `preference_dir`, which we do not use. |
| 12 | gaps | The real keyring round trip is an ignored test | medium | defer | Older than this change; old-to-new and new-to-old were tried in a container. |
| 13 | gaps, intent | `cargo update` moved egui to 0.34.3 and wgpu to 29.0.4 | medium | patch | The intent leaves those versions to T8. Put back with `--precise`. |
| 14 | gaps | Pre-epoch times under 1 ms round toward the epoch | low | rejected | Needs a clock set before 1970. |
| 15 | intent | dav1d and the actions share one commit | false | rejected | They are one item (3.6). |
| 16 | intent | png's new `None` branch has no test | low | rejected | The embedded icon is fixed and `embedded_icon_decodes_to_128x128` covers decoding. |
| 17 | intent | Pairing, real keyring, Windows and Mac runs were not tried | low | rejected | Listed as open for the owner under Verification. |

### Review of the VNC release fix

Added after the pull request was open, when the Mac build failed. Lenses: adversarial by Gemini Helium, edge cases by Qwen (medium), which returned `[]`.

| # | Finding | Verdict | Route | Evidence |
|---|---------|---------|-------|----------|
| F1 | The test held only Ctrl, which is released anyway, and no button | medium | patch | It now holds Ctrl, `a` and a button, and fails without the fix. |
| F2 | The test never fills the channel or times the 250 ms limit | low | rejected | The hook stands in for a full channel; the limit is in `release_on_stop`, which did not change. |
| F3 | Test hook: thread-local state, `_stop` in the production signature | low | rejected | One test uses it; the doc comment now says what `_stop` is for. |
| F4 | `stop_watcher` polls every 100 ms | low | rejected | Older; the whole stop stays well inside one second. |
| F5 | No log line when the connection is already gone and keys are held | low | rejected | Nothing can be sent, and the next connection releases them. |
| F6 | The stop path gives up at the first failed release | low | defer | Older than the fix. |
| F7 | A button lift with no known position goes to (0,0) | low | rejected | A position is recorded whenever a button went down. |

## Design Notes

Changelog sources read for this plan (all fetched, none from memory):

1. **dirs 6 to 7** -- repo moved to codeberg.org/dirs/dirs-rs, no changelog file; diffed the 6.0.0 and 7.0.0 sources: the only change is Windows `preference_dir()` moving from Local to Roaming AppData. We use only config_dir/data_local_dir/cache_dir/home_dir, identical on all three systems (PATH-1). No rust-version field.
2. **signal-hook 0.3 to 0.4** -- CHANGELOG.md on github.com/vorner/signal-hook: the only break is `low_level::pipe` taking `OwnedFd` instead of `IntoRawFd`; we use `iterator::Signals` and `consts` only. 0.4.7 adds a nonblocking-write fallback for sandboxes that deny socket sends. MSRV 1.66.
3. **png 0.17 to 0.18** -- CHANGES.md on github.com/image-rs/image-png: `Decoder::new` now needs Seek + BufRead (our `Cursor` at welcome.rs:87 satisfies both); removed deprecated `Info::encode`/`Encoder::set_srgb` (unused); compression-settings API changed (unused); `set_color`/`set_depth` kept. MSRV 1.73.
4. **notify 8 to 9** -- notify/CHANGELOG.md and UPGRADING_V8_TO_V9.md on github.com/notify-rs/notify: 9.0.0 needs Rust 1.91. Breaks: `paths_mut` replaced by `update_paths`, `watched_paths` returns `Vec<WatchedPath>`, `Config` no longer Copy, `ErrorKind`/`PathOp` non_exhaustive, `Error` gained a private field so use the constructors `Error::new(kind)` and `.add_path()` (verified present in the 9.0.1 source). `Config::default()` excludes ACCESS_CLOSE_NOWRITE, restoring the v8 event kinds. 9.0.1 fixes macOS FSEvents stop and inotify. Our uses are unaffected (FILE-1).
5. **rcgen 0.13 to 0.14** -- release notes for v0.14.0 on github.com/rustls/rcgen: `CertifiedKey.key_pair` is renamed `signing_key`; `generate_simple_self_signed` and `Certificate::pem()` still exist (docs.rs 0.14.12). The `signed_by`/`Issuer`/`SigningKey` changes do not touch us. Dev-only dependency. MSRV 1.88.
6. **tokio-tungstenite 0.28 to 0.30** -- CHANGELOG.md on github.com/snapview/tokio-tungstenite: 0.29 and 0.30 only re-export tungstenite updates; 0.30.0 rejects non-compliant clients on the server side, and we are client only. `client_async` unchanged. tungstenite 0.30.0 keeps `Error::Io` and `Error::Http` (Http is boxed now; `.status()` still works). We build TLS ourselves with tokio-rustls, so no TLS setting changes. MSRV 1.85.
7. **rand 0.9 to 0.10** -- CHANGELOG.md on github.com/rust-random/rand: the trait `RngCore` is renamed `Rng` (no alias re-exported, rand-0.10.5/src/lib.rs:59), so only the imports change; `next_u64`/`fill_bytes` keep their names (rand_core-0.10.0/src/lib.rs:54,62). `rand::rng()` still exists and ThreadRng is reseeded from `SysRng` (src/rngs/thread.rs:60-64,223), so identity keys and UUIDs stay OS-seeded (RAND-1). StdRng output unchanged despite the chacha20 swap. `ReseedingRng` and the `small_rng` feature are removed (unused). MSRV 1.85. 0.10.5 is already in the lock as a transitive dep.
8. **quick-xml 0.41 to 0.43** -- Changelog.md on github.com/tafia/quick-xml: we only use `de::from_str` and `DeError` through `#[from]` plus one catch-all match, so the 0.42 reader/event refactor and the 0.43 serde variant split (DuplicateField/MissingField replace Custom, same message text) do not reach us. The old 0.39.4 leaves with task 1. MSRV 1.86.
9. **secret-service 5 to 6 and zss store 1 to 2** -- release pages on github.com/open-source-cooperative, plus the 1.0.1/2.0.0 and 5.2.0/6.0.0 crate sources: `Error::Zvariant` is removed and `ZbusFdo` added; Locked, Prompt, PromptDisconnected, NoResult, Unavailable and Zbus all remain, so classify() is untouched (we never match Zvariant). The store's search attributes are identical (service, username, optional target) and the default label is identical, so items saved by 1.0.1 are found by 2.0.0 (SEC-1). v2 adds optional `+password-content-type`/`+secret-content-type` modifiers (we pass none) and a synthetic `keyring:content-type` read attribute (additive). zss 2.0.0 still depends on keyring-core 1, so the trait matches our direct dep. Features: `crypto-rust` stays; runtime features were renamed and default on, so the current line needs no edit. secret-service 6 moves to zbus 6 and pads the DH public key to 128 bytes before the session opens (#128), more spec-compliant; the blocking module stays. MSRV 1.89.
10. **chrono removal** -- the only code use is telemetry.rs:173 behind the "telemetry" feature; input_forwarder declares it but never uses it. Replace with about 25 lines: SystemTime to days since epoch, civil-date conversion, then `YYYY-MM-DDTHH:MM:SS.mmmZ`; unit-test against known epoch values. The `time` crate is in the tree only through dev-side deps, so adding it directly would compile it into core_pipeline for nothing; hand-written avoids that.
11. **Minimum Rust and build scripts** -- the highest MSRV in this plan is notify 9.0.1 at 1.91, below the image's 1.95, so no jump raises the minimum before task 7 moves the image to 1.101.0. `scripts/*.lock` and the `build-macos-*.sh` scripts hold no Rust crates, so tasks 1 to 6 change nothing there; the only lock entry involved is dav1d 1.5.5-1 in windows-libs.lock, which task 8 leaves at the MSYS2 package version.
12. **dav1d 1.6.0** -- sha256 `bf6e056c1260cd0de03bacc41a49c738809750c7c3544ec2629070dc512562b7`, verified against the tarball's `.sha256` file on the videolan download server. Update scripts/build-ffmpeg.sh:18-19.
13. **Actions** -- build.yml uses checkout@v4, upload-artifact@v4, download-artifact@v4, cache@v4 and a commit-pinned softprops/action-gh-release (# v2). Targets: checkout v7.0.1, upload-artifact v7.0.2, download-artifact v8.0.2, cache v6.1.0, softprops v3.1.1 pinned by its commit hash.

## Verification

**Commands:**
- `make native-check` -- expected: compiles after each task
- `make test` -- expected: all tests pass, single-threaded
- `make check-windows` and `make check-macos` -- expected: link for both systems after every dependency task
- `make ci-local` -- expected: clippy errors and all tests pass in the project image (after task 7, on 1.101)

**Manual checks:**
- Open for the owner: load a really saved password with the updated build (SEC-1 is only tried with a throwaway keyring).
- Pairing: run the pairing flow against a real Sunshine computer after task 9 and confirm it behaves as before.
## Smart card research (3.7)

Read only, 2026-12-28, at the T7 branch, with `bmad-deep-recon` in a short form (codebase question, no run folder, no subagents). Library paths are the crate versions in `Cargo.lock`.

**Can our RDP login reach `heapless`? No, as far as the code shows.**

- `cargo tree -i heapless@0.7.17`: `heapless` 0.7.17 ← `iso7816` 0.1.4 ← `winscard` 0.5.0 ← `sspi` 0.24.0 ← `ironrdp-connector` 0.14.0 ← `rdp_client`. It is the only path.
- `iso7816` uses it as the data buffer of card commands (`iso7816-0.1.4/src/lib.rs:9`); `winscard`, a smart card, reads those commands (`winscard-0.5.0/src/scard.rs:8`).
- `sspi` makes a smart card only for smart card credentials (`sspi-0.24.0/src/kerberos/client/kdc/as_exchange.rs:207-213`, `smartcard.rs:164`), and `ironrdp-connector` passes such credentials on only for `Credentials::SmartCard` (`ironrdp-connector-0.14.0/src/credssp.rs:303-334`).
- `rdp_client` only ever builds `Credentials::UsernamePassword` (`crates/rdp_client/src/driver.rs:154` and `:266`). Nothing a server sends can change the kind of credentials we hand over.

Limit: this is a reading of the call paths, not a test with a hostile server.

**Can the smart card part be left out? Not from our side.**

- `ironrdp-connector` 0.14.0 asks for `sspi` with `features = ["scard"]`, not behind a feature of its own (`ironrdp-connector-0.14.0/Cargo.toml:113-115`). Cargo features only add up, so we cannot switch it off.
- 0.14.0 is the newest release. Leaving it out would need a change in IronRDP, or our own patched copy of `ironrdp-connector` (like the `vnc-rs` patch).

**Decision (owner, 2026-12-28):** keep it as it is and only document it here. We do not ask IronRDP to put `scard` behind a feature. A patched copy is not worth it for code we cannot reach.
