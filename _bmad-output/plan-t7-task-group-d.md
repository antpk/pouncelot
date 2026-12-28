---
title: 'T7 task group D: raise secret-service and zbus-secret-service-keyring-store'
type: chore
ticket: ''
created: '2026-12-28'
status: built
baseline_revision: 'd3b2147ff8c1f3b86b66cc6af3a9ec914afc6808'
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

Part of item 3.5 of `_bmad-output/plan-t7-update-libraries.md` (Design Note 9). Raise two
dependency version requirements in `crates/device_manager/Cargo.toml`: secret-service 5.2 -> 6
(latest 6.0.0) and zbus-secret-service-keyring-store 1.0.1 -> 2 (latest 2.0.0), keeping the
feature settings (`default-features = false` on secret-service, `features = ["crypto-rust"]` on
the store) unless the new versions require otherwise. Check which async runtime the old and the
new version use by default (`cargo tree -e features` before and after) and do not switch the
runtime. Passwords already saved must still be found: service names, ids, labels and modifiers
in `crates/device_manager/src/secret_store.rs` stay exactly as they are.

## Boundaries & Constraints

**Always:**
- Update Cargo.lock with `cargo update -p` for these two crates only, plus whatever they
  themselves need; the Cargo.lock change belongs in the commit.
- Keep the feature settings unless a new version forces a change; if one must change, say why.
- Update the Cargo.toml comments only where the bump makes them wrong.
- Run the checks in the existing container image only: the podman command from `make -n
  ci-local` with the image name replaced by `pouncelot-build-public` (clippy
  `--all-targets --all-features` and all tests), output to a file in /tmp outside the repo;
  read only the `test result:` lines and errors. Expected totals: 1847 passed, 57 ignored.

**Never:**
- Change anything else; no `cargo fmt` over whole files; no plain `cargo update`.
- Open, read or write a real keyring: nothing against D-Bus on the host, no ignored tests.
- Change service names, ids, labels or modifiers in `crates/device_manager/src/secret_store.rs`
  (items saved by 1.0.1 must still be found by 2.0.0 -- SEC-1).
- Build, retag or delete container images.
- Push anywhere; one local commit only. No private details in the commit message.

</intent-contract>

## Implementation Notes

Oneshot route: two version-requirement edits in one member `Cargo.toml`, a two-package lock
refresh and the existing full check suite; no review pass was requested (review: none).
Research (parent plan Design Note 9) plus the downloaded 6.0.0/2.0.0 crate sources: no code
change is expected -- `secret_service::Error` keeps Locked, Prompt, PromptDisconnected,
NoResult, Unavailable and Zbus (Zvariant is gone, ZbusFdo is new; `classify()` never matched
Zvariant), the store's search attributes (service, username, optional target) and default label
are identical, and zss 2.0.0 still depends on keyring-core 1, so the direct keyring-core dep
matches. Features: v6 renames the runtime features to `rt-default`/`rt-tokio` and turns them on
by default (`default = ["rt-default"]` -> `zbus/default-rt` -> zruntime); `crypto-rust` stays;
the current feature lines need no edit. Runtime before: zss 1.0.1 pulls zbus 5.19.1 with default
features, i.e. the zbus 5 async-io executor, and no tokio (`cargo tree -i tokio` empty). Runtime
after, with the feature settings kept: zss 2.0.0's default `rt-default` -> zbus 6 `default-rt`
-> zruntime, still no tokio. zbus 6 dropped the async-io executor entirely, so the old executor
is not reachable; the only alternative (tokio) would be a runtime switch, which is forbidden --
keeping the defaults is the no-switch choice. MSRV 1.89 (secret-service 6.0.0, zss 2.0.0, zbus
6.x), below the image's toolchain.

### Implementation notes (appended during the run)

- Files changed: `crates/device_manager/Cargo.toml` (two version requirements: zss `"1.0.1"`
  -> `"2"`, secret-service `"5.2"` -> `"6"`; feature settings kept exactly), `Cargo.lock`
  (the two crates and what they themselves need), `_bmad-output/plan-t7-task-group-d.md`
  (this plan). No code change: `secret_store.rs` untouched -- service name (`app_paths::APP_ID`),
  ids, the `label` modifier and the `classify()` downcast all still compile against 6.0.0,
  whose `Error` keeps Locked, Prompt, PromptDisconnected, NoResult, Unavailable and Zbus.
- Feature settings needed no change. v6 renamed the runtime features (`rt-default`/`rt-tokio`,
  on by default) and kept `crypto-rust`; v2 of the store added optional `+password-content-type`
  /`+secret-content-type` modifiers (we pass none) -- both additive, as Design Note 9 said.
- Cargo.toml comments checked, none became wrong: the store comment ("The blocking API only: no
  tokio runtime is pulled in") still holds (`cargo tree -p device_manager -i tokio` empty after
  the update), and the secret-service comment ("already in the tree via keyring, same version")
  still holds (zss 2.0.0 depends on secret-service 6, keyring-core 1).
- Runtime comparison (`cargo tree -e features` before vs after): before, zss 1.0.1 pulled zbus
  5.19.1 with default features, i.e. the zbus 5 async-io executor (async-io/async-executor/
  event-listener crates), no tokio. After, with the feature settings kept, zss 2.0.0's default
  `rt-default` -> secret-service `rt-default` -> zbus 6 `default-rt` -> zruntime 0.2.5, still no
  tokio. The runtime was not switched by a feature choice: zbus 6 dropped the async-io executor
  entirely (zbus 6.9.0 has no `async-io` feature), so the old executor is unreachable with
  secret-service 6; the only alternative, `rt-tokio`, would pull tokio in and be a real runtime
  switch, which the task forbids. Keeping the defaults is the no-switch option.
- Lock refresh: `cargo update -p secret-service@5.2.0 -p zbus-secret-service-keyring-store@1.0.1`.
  Updated: secret-service 5.2.0 -> 6.0.0, zbus-secret-service-keyring-store 1.0.1 -> 2.0.0,
  zbus 5.19.1 -> 6.9.0, zbus_macros 5.19.1 -> 6.9.0. Added: zbus_utils 6.2.0, zocket 0.2.2,
  zruntime 0.2.5. Removed (zbus 6 no longer needs them and nothing else in the graph does):
  async-broadcast 0.7.2, async-channel 2.5.0, async-executor 1.14.1, async-io 2.7.0,
  async-lock 3.5.0, async-process 2.6.0, async-signal 0.2.15, async-task 4.8.0, blocking 1.7.0,
  enumflags2 0.7.12, enumflags2_derive 0.7.12, event-listener 5.4.2,
  event-listener-strategy 0.5.4, futures-lite 2.7.0, parking 2.2.1, piper 0.2.5, zbus_names
  4.3.5, zvariant 5.15.1, zvariant_derive 5.15.1, zvariant_utils 4.2.0. No other package
  changed (verified hunk by hunk in the staged diff).
- SEC-1 (saved passwords still found) verified against the 2.0.0 source, not run: the search
  attributes are `{service, username, target?}` (`cred.rs:138-146`), the search call is the same
  `search_items`/`find_matching_items` path as 1.0.1, the default label is unchanged, and the
  store.rs diff adds only the two optional content-type modifiers. Nothing in
  `secret_store.rs` changed, so items saved by 1.0.1 keep the same service/username/label and
  are found by 2.0.0. No real keyring was opened; the ignored `real_keyring_round_trip` was not
  run. MSRV of the new crates is 1.89, below the image's 1.95.
- Container registry volume: the seven new/changed `.crate` files, their extracted `src/`
  directories and their index cache entries were copied from the host registry into the
  `pouncelot-cargo-registry` volume so the `--locked` container run resolves offline. No image
  was built, retagged or deleted.

## Auto Run Result

Status: built

- Implemented: secret-service 5.2 -> 6 (6.0.0) and zbus-secret-service-keyring-store 1.0.1 -> 2
  (2.0.0) in `crates/device_manager/Cargo.toml`; feature settings kept (`crypto-rust`,
  `default-features = false`); no code change needed; Cargo.lock refreshed with a two-package
  `cargo update`.
- Review: none, no lenses launched.
- Verification: podman image `pouncelot-build-public`, command from `make -n ci-local` with the
  image replaced: `cargo clippy --locked --all-targets --all-features` -- no errors (the 387
  warnings are the existing backlog); `xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked
  --all -- --test-threads=1` -- 1847 passed, 0 failed, 57 ignored, exactly the expected totals
  (output: /tmp/t7d-check.log). The `XDG_RUNTIME_DIR not set` lines are the existing no-D-Bus
  secret-store test noise; all those tests pass.
- Residual risks: none known. The runtime moved from the zbus 5 async-io executor to zruntime
  because zbus 6 removed async-io; tokio is still not in the tree and the blocking API is
  unchanged. A real saved password was not loaded (no keyring touched); SEC-1 rests on the
  unchanged search attributes and identifiers.

## Plan Change Log

## Review Triage Log

## Verification

**Commands:**
- Podman (image `pouncelot-build-public`, command from `make -n ci-local` with the image
  replaced): `cargo clippy --locked --all-targets --all-features` then
  `xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked --all -- --test-threads=1`,
  output to a file in /tmp. Expected: clippy with no errors, 1847 passed, 57 ignored, 0 failed.
- `cargo tree -p device_manager -e features` after the update -- expected: secret-service 6,
  zss 2, zbus 6 with `default-rt`/zruntime; still no tokio.
- `git diff Cargo.lock` -- expected: only secret-service, zbus-secret-service-keyring-store
  and what they themselves need change (zbus 6, zvariant out, zruntime/zocket/zbus_utils in).
