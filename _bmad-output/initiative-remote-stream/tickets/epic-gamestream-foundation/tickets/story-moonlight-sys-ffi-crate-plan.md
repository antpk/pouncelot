---
title: 'moonlight_sys FFI Crate'
type: feature
ticket: 1
created: '2026-12-16'
status: in-review
review: quick
review_source: pinned
baseline_revision: 'ca00835c035bb012ab78c2317d01b19f4a91c441'
route: 'full'
route_source: 'auto'
risk: 'high'
review: ''
review_source: ''
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - _bmad-output/initiative-remote-stream/architecture-remote-stream.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

**Traces:** R8

**Problem:** Later stories in this epic need moonlight-common-c (GameStream protocol, pairing, RTSP) available to Project X, but the repo has no way to build or bind the C library, and no license declaration even though linking moonlight-common-c forces GPL-3.0 (decision D1).

**Approach:** Add a `moonlight_sys` workspace member that vendors moonlight-common-c as a git submodule (pinned 10f876bf, submodules enet/nanors initialized), builds it statically via the `cmake` crate in `build.rs`, generates raw FFI bindings with `bindgen` over `src/Limelight.h`, and declares GPL-3.0 repo-wide (root LICENSE + `license` in every member Cargo.toml). No safe wrappers in this story.

## Boundaries & Constraints

**Always:**
- R8: submodule pinned to commit 10f876bf14af75a18e43d4ff71c3724139b466a2 with enet (cgutman fork) and nanors checked out.
- AGENTS.md: deps in member `Cargo.toml`, never root; one file per module in `moonlight_sys/src/*.rs`; no `.unwrap()` in production code; `log` not `println!` in library crates.
- Raw FFI only — re-export bindgen output; no safe wrappers, no `gamestream_client` code.
- Builds must work on both paths: native (`make native-check`/`native-test`, target/host) and podman image (`make check`).

**Never:**
- No system libenet — the vendored cgutman enet fork is the only enet.
- No edits to `~/.config/project-x/`, the AppImage, or anything on my-desktop.
- No CH9329/`input_forwarder` changes; no config-schema changes (story 1.2 owns those).
- No `OPENSSL_BACKEND` cmake option — it does not exist upstream; OpenSSL is the default (only `USE_MBEDTLS` exists, default OFF).

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|---------------------------|----------------|
| R8-1 | HAPPY_PATH build | `make native-check` with submodule checked out | build.rs configures+builds static moonlight-common-c and enet, bindgen generates bindings, crate checks clean | cmake/bindgen failure fails the build with cargo error output |
| R8-2 | SMOKE_TEST | `LiGetLaunchUrlQueryParameters()` | returns non-empty `const char*` | test asserts non-null, non-empty |
| R8-3 | SMOKE_TEST | `LiGeneratePairingPin()` then `LiFreePairingPin()` | returns non-empty PIN string; free succeeds | test asserts non-null, non-empty |
| R8-4 | LICENSE | root `LICENSE` + member Cargo.tomls | full GPL-3.0 text present; every member declares `license = "GPL-3.0-or-later"` | — |
| R8-5 | EDGE_CASE | submodule not initialized (empty dir) | build.rs fails with a clear message telling the user to run `git submodule update --init --recursive` | explicit error, not a cryptic cmake failure |

</intent-contract>

## Code Map

- `Cargo.toml` (root) -- virtual workspace manifest; add `"moonlight_sys"` to `members`. No `[package]`, so no license field here; root `LICENSE` file carries the repo-wide declaration.
- `Dockerfile` -- pacman list already has `clang`, `openssl`, `pkgconf`; missing `cmake`, `expat`, `opus`, `git` (git is NOT in base-devel). Add those four.
- `Makefile` -- `native-*` targets set `CARGO_TARGET_DIR=target/host`; container targets bind-mount the repo so submodule files are visible without git. Add a `submodules` target and make `native-check/native-test/native-build/native-release` depend on it.
- `moonlight_sys/moonlight-common-c/CMakeLists.txt` -- library target `moonlight-common-c` (static when `BUILD_SHARED_LIBS=OFF`), `USE_MBEDTLS` option (default OFF = OpenSSL), links `${OPENSSL_CRYPTO_LIBRARY}` and EXPAT PRIVATE; `add_subdirectory(enet)`; enet builds as STATIC always (`enet/CMakeLists.txt:103`). Output libs: `libmoonlight-common-c.a`, `libenet.a`.
- `moonlight_sys/moonlight-common-c/src/Limelight.h` -- the only header bindgen needs (includes stdint/stdbool/stddef only). `LiGetLaunchUrlQueryParameters(void)` at :54, `LiGeneratePairingPin(void)`/`LiFreePairingPin(char*)` at :1067-1068.
- `moonlight_sys/moonlight-common-c/LICENSE.txt` -- full GPL-3.0 text (682 lines); copy to root `LICENSE`.
- `input_forwarder/Cargo.toml` -- example member manifest style; add `license = "GPL-3.0-or-later"` to all 7 existing members.

## Tasks & Acceptance

**Execution:**
- [ ] `.gitmodules` + `moonlight_sys/moonlight-common-c` -- commit submodule pinned to 10f876bf with enet/nanors checked out -- vendoring per R8.
- [ ] `moonlight_sys/Cargo.toml` -- new member: `[package]` with `license = "GPL-3.0-or-later"`, `links`-free lib crate; build-deps `cmake`, `bindgen`, `pkg-config`; `moonlight_sys/src/lib.rs` -- `include!` the generated bindings, `#![allow(non_upper_case_globals, ...)]` as needed -- raw FFI only.
- [ ] `moonlight_sys/build.rs` -- check submodule dir non-empty (clear error if not); `cmake::Config` with `BUILD_SHARED_LIBS=OFF`, `USE_MBEDTLS=OFF`, Release; build static libs; emit `rustc-link-lib` for `moonlight-common-c`, `enet` (+ `ssl`, `crypto`, `expat` via pkg-config probe; add `pthread`/`m` if the smoke-test link demands); run bindgen over `src/Limelight.h` with allowlist regex `Li.*`, `LI_.*`, `DR_.*`, `CAPABILITY_.*`, `VIDEO_FORMAT_.*`, `AUDIO_CONFIGURATION.*` (plus explicit `--allowlist-type` for structs referenced by allowlisted functions if bindgen drops them); rerun-on-change for CMakeLists/header -- builds the vendored C library.
- [ ] `moonlight_sys/tests/smoke.rs` -- integration test calling `LiGetLaunchUrlQueryParameters` and `LiGeneratePairingPin` (+`LiFreePairingPin`), asserting non-null non-empty -- acceptance smoke test.
- [ ] `moonlight_sys/README.md` -- document native deps (cmake, clang, openssl, expat, opus, git) and submodule init -- story requirement.
- [ ] `Cargo.toml` (root) -- add member -- workspace membership.
- [ ] `LICENSE` (root) -- full GPL-3.0 text copied from `moonlight_sys/moonlight-common-c/LICENSE.txt` -- D1 declaration.
- [ ] all member `Cargo.toml`s (core_pipeline, cli_interface, device_manager, input_forwarder, project-x-config, project-x-types, windowing) -- add `license = "GPL-3.0-or-later"` -- D1 declaration.
- [ ] `Dockerfile` -- add `cmake expat opus git` to pacman list -- podman build path.
- [ ] `Makefile` -- `submodules` target (`git submodule update --init --recursive`); native-* targets depend on it -- fresh clones build.
- [ ] `moonlight_sys/tests/smoke.rs` covers R8-2/R8-3 edge cases above.

**Acceptance Criteria:**
- R8: WHEN `make native-test` runs, the system shall build moonlight-common-c via build.rs and pass the smoke test asserting non-empty results from `LiGetLaunchUrlQueryParameters` and `LiGeneratePairingPin`.
- R8: WHEN the repo is cloned fresh and `git submodule update --init --recursive` has run, the system shall build on both the native and podman paths.
- R8: WHEN inspecting the repo root and member manifests, the system shall show a root `LICENSE` with the full GPL-3.0 text and `license = "GPL-3.0-or-later"` in every member `Cargo.toml`.

## Implementation Notes

## Plan Change Log

## Review Triage Log

## Design Notes

- `build.rs` links the static libs' transitive deps explicitly because cmake's PRIVATE linking does not propagate to the final Rust link: probe `openssl` and `expat` with the `pkg-config` crate and emit their flags; link `static=moonlight-common-c` and `static=enet` from the cmake build output dir. If the linker reports undefined symbols (e.g. `SSL_*` from libssl, `pthread_create`), add the corresponding libs — verified by the smoke test linking.
- bindgen allowlist: regexes per the ticket; if generated bindings miss structs used in allowlisted signatures (PAIRING_CONFIG, SERVER_INFORMATION, …), add them via `--allowlist-type` — verify the smoke test compiles, which exercises the reachable subset.
- Keep `moonlight_sys` a plain lib crate: no features, no re-exports beyond the bindings module content.

## Verification

**Commands:**
- `make native-check` -- expected: SUCCESS, workspace checks clean including moonlight_sys.
- `make native-test` -- expected: SUCCESS, smoke test passes (read output; single-threaded).
- `make build && make check` -- expected: podman image rebuilds with new pacman packages, `cargo check --all` succeeds inside the container. Report if not run.