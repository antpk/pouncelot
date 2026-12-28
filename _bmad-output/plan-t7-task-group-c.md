---
title: 'T7 task group C: raise rcgen, tokio-tungstenite, rand and quick-xml'
type: chore
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: 'ac8855f9c64a0dc2a49d9abd63653db3d9577d1e'
route: oneshot
route_source: pinned
risk: low
review: none
review_source: pinned
lenses_ran: []
review_loop_iteration: 0
followup_review_recommended: false
context:
  - AGENTS.md
  - _bmad-output/plan-t7-update-libraries.md
warnings: []
deferred: []
---

<intent-contract>

## Intent

Part of item 3.5 of `_bmad-output/plan-t7-update-libraries.md` (Design Notes 5-8). Raise four
dependency version requirements: rcgen 0.13 -> 0.14, tokio-tungstenite 0.28 -> 0.30, rand
0.9 -> 0.10, quick-xml 0.41 -> 0.43. Change the requirement in every member crate Cargo.toml
that names them, including dev-dependencies and target sections; the root Cargo.toml must not
gain dependencies. Research (parent plan Design Notes 5-8) says two mechanical renames are
needed and nothing else: rcgen renames `CertifiedKey.key_pair` to `signing_key`, and rand
renames the trait `RngCore` to `Rng` (methods unchanged, `rand::rng()` still OS-seeded).
tokio-tungstenite and quick-xml need no code change and no feature change. If something else
does not compile or a test fails, make the smallest change that keeps behaviour and say so.

## Boundaries & Constraints

**Always:**
- Update the version requirement in every member `crates/*/Cargo.toml` that names the crate,
  including dev-dependencies; never add dependencies to the root Cargo.toml; keep feature
  lists exactly as they are (tokio-tungstenite `default-features = false,
  features = ["handshake"]`, quick-xml `features = ["serialize"]`).
- Randomness for keys, tokens and IDs must still come from `rand::rng()` (OS-seeded); never
  switch to a seeded or non-secure generator.
- Refresh Cargo.lock with `cargo update -p <name@oldversion> ...` for these four only, or let
  the build resolve; the Cargo.lock change belongs in the commit.
- Run the checks in the existing container image only: the podman command from `make -n
  ci-local` with the image name replaced by `pouncelot-build-public` (clippy
  `--all-targets --all-features` and all tests), output to a file in /tmp outside the repo;
  read only the `test result:` lines and errors.

**Never:**
- Change anything else; no `cargo fmt` over whole files; no plain `cargo update`.
- Build, retag or delete container images.
- Push anywhere; one local commit only.
- Put private details in the commit message (public repository).

</intent-contract>

## Implementation Notes

Oneshot route: four version-requirement edits, two known mechanical renames (rcgen
`key_pair` -> `signing_key`, rand `RngCore` -> `Rng`) and a lock refresh, verified by the
existing full check suite; no review pass was requested (review: none).

- Version requirements raised in the member `Cargo.toml`s that name them (root `Cargo.toml`
  names none and was not touched): `crates/cli_interface/Cargo.toml` (rcgen, tokio-tungstenite,
  both dev-dependencies), `crates/device_manager/Cargo.toml` (rand),
  `crates/gamestream_client/Cargo.toml` (quick-xml, rand, rcgen dev-dependency),
  `crates/incus_client/Cargo.toml` (tokio-tungstenite, rcgen dev-dependency),
  `crates/pouncelot-config/Cargo.toml` (rand), `crates/rdp_client/Cargo.toml` (rcgen
  dev-dependency). Feature lists kept exactly: tokio-tungstenite
  `default-features = false, features = ["handshake"]`, quick-xml `features = ["serialize"]`.
- rcgen `key_pair` -> `signing_key` at five sites (the three expected plus two more in the
  shared fake Incus test server): `crates/gamestream_client/src/test_support.rs:54`,
  `crates/incus_client/src/tls.rs:186`, `crates/incus_client/tests/fake_incus/mod.rs:130,253`,
  `crates/rdp_client/tests/certificate.rs:103`.
- rand `use rand::RngCore` -> `use rand::Rng` at seven import sites: `private_file.rs:15`,
  `secret_store.rs:628,1176,1254`, `gamestream_client/src/http.rs:18`,
  `gamestream_client/src/identity.rs:24`, `pouncelot-config/src/lib.rs:348`. All randomness
  still comes from `rand::rng()` (ThreadRng, reseeded from SysRng); methods unchanged.
- One change beyond the research, found by the container clippy run: rcgen 0.14 made
  `CertifiedKey` generic (`CertifiedKey<S: SigningKey>`; `generate_simple_self_signed`
  returns `CertifiedKey<KeyPair>`). The explicit annotation in
  `crates/incus_client/tests/fake_incus/mod.rs:245` (`server_config`) now reads
  `&rcgen::CertifiedKey<rcgen::KeyPair>`; every other use infers the type. Test-only.
- tokio-tungstenite and quick-xml: no code change, as the research expected.
- Lock refresh: `cargo update -p rcgen@0.13.2 -p tokio-tungstenite@0.28.0 -p
  quick-xml@0.41.0` (rand needed no update command: 0.10.5 was already in the lock and the
  manifest change re-wired the three workspace crates to it). Result: rcgen 0.13.2 -> 0.14.12,
  tokio-tungstenite 0.28.0 -> 0.30.0, tungstenite 0.28.0 -> 0.30.0, pem 3.0.6 -> 4.0.1,
  yasna 0.5.2 -> 0.6.0; added quick-xml 0.43.0, x509-parser 0.18.1, oid-registry 0.8.1,
  lazy_static 1.5.1; removed base64 0.22.1, sha1 0.10.7, utf-8 0.7.6. rand 0.9.5 stays in
  the lock (ironrdp-connector 0.14.0 needs it, with rand_chacha 0.9.0 / rand_core 0.9.5);
  quick-xml 0.41.0 stays (wayland-scanner 0.31.11 requires `quick-xml = "0.41"`).

## Auto Run Result

Status: built

- Implemented: rcgen 0.13 -> 0.14 (0.14.12), tokio-tungstenite 0.28 -> 0.30 (0.30.0),
  rand 0.9 -> 0.10 (0.10.5), quick-xml 0.41 -> 0.43 (0.43.0) in every member Cargo.toml
  that names them; the two expected renames (rcgen `signing_key`, rand `Rng`) plus the
  generic-`CertifiedKey` annotation fix in the fake Incus test server.
- Files changed: six member `Cargo.toml`s (version requirements, features untouched);
  `crates/gamestream_client/src/test_support.rs`, `crates/incus_client/src/tls.rs`,
  `crates/incus_client/tests/fake_incus/mod.rs`, `crates/rdp_client/tests/certificate.rs`
  (rcgen rename + generic annotation); `crates/device_manager/src/private_file.rs`,
  `crates/device_manager/src/secret_store.rs`, `crates/gamestream_client/src/http.rs`,
  `crates/gamestream_client/src/identity.rs`, `crates/pouncelot-config/src/lib.rs`
  (rand trait import); `Cargo.lock` (the four crates and what they themselves need);
  `_bmad-output/plan-t7-task-group-c.md` (this plan).
- Review: none, no lenses launched.
- Verification: podman image `pouncelot-build-public`, command from `make -n ci-local` with
  the image replaced: `cargo clippy --locked --all-targets --all-features` -- no errors;
  `xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked --all -- --test-threads=1` --
  1847 passed, 0 failed, 57 ignored, exactly the expected totals. The `XDG_RUNTIME_DIR not
  set` lines in the log are the existing no-D-Bus secret-store test noise, all those tests
  pass. First run caught the rcgen generic-`CertifiedKey` error; after the one-line fix the
  whole run is clean (output: /tmp/t7-group-c-check.log).
- Residual risks: none known. TLS features and settings unchanged; randomness still
  OS-seeded via `rand::rng()`.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**
- Podman (image `pouncelot-build-public`, command from `make -n ci-local` with the image
  replaced): `cargo clippy --locked --all-targets --all-features` then
  `xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked --all -- --test-threads=1`,
  output to a file in /tmp. Expected: clippy with no errors, 1847 passed, 57 ignored, 0 failed.
- `git diff Cargo.lock` -- expected: only rcgen, tokio-tungstenite (+ tungstenite), rand,
  quick-xml and whatever they themselves need change; rand 0.9.5 may stay (ironrdp-connector
  needs it) and quick-xml 0.41.0 may stay (wayland-scanner 0.31.11 requires `quick-xml = "0.41"`).
