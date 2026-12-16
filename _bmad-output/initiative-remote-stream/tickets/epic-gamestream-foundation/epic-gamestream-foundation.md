---
type: epic
title: "GameStream Foundation"
parent: initiative-remote-stream
covers: [R1, R2, R8]
sources: [_bmad-output/initiative-remote-stream/initiative-remote-stream.md]
companions: [_bmad-output/initiative-remote-stream/architecture-remote-stream.md]
after: []
risk: high
---

# GameStream Foundation

## Description

Make moonlight-common-c buildable inside Project X's build paths, declare the GPL-3.0 licensing it forces, teach `project-x-config` about a `gamestream` device block, and build the `gamestream_client` crate's identity + mTLS HTTP layer and the `project-x pair` CLI. Nothing streams yet — this epic is the ground every later epic stands on.

## Outcome

Project X builds with moonlight-common-c on all three paths (native, podman image, AppImage), a config device can declare a Sunshine host, and the user can pair a host with a PIN from the command line, with identity and pinned certificate persisting across restarts.

## Requirements

- R1 (parent R8): `moonlight_sys` workspace member vendors moonlight-common-c (submodule pinned to 10f876bf14af75a18e43d4ff71c3724139b466a2) and builds via cmake + bindgen; repo declares GPL-3.0.
- R2 (parent R2): `ConfigDevice` accepts an optional `gamestream` block with defaults and exactly-one-of `by_id`/`gamestream` validation; existing configs load unchanged.
- R3 (parent R1): client keypair/uniqueid and per-host pinned certificate persist; `project-x pair <host[:port]>` completes PIN pairing against a real Sunshine host.

## Constraints

- AGENTS.md: one file per module in `<crate>/src/*.rs`; no `.unwrap()` in production code; `log` not `println!` in library crates; deps in member `Cargo.toml`, never root; non-blocking winit event loop; never write CH9329 config (SET_PARA_CFG); never edit `~/.config/project-x/` or replace the AppImage on my-desktop without asking (runtime-created identity files under the app's own `gamestream/` dir are new files, not config edits).
- moonlight-common-c is GPL-3.0; linking it makes Project X GPL-3.0 (user decision D1).

## Done when

- Every story in this epic is done, as recorded in its plan.
- `make native-test`, `make check` and `make appimage` all build with the vendored library.
- Pairing verified against the user's real Sunshine host (story 1.4).

## References

- parent — _bmad-output/initiative-remote-stream/initiative-remote-stream.md, sections Requirements and Decisions
- architecture — _bmad-output/initiative-remote-stream/architecture-remote-stream.md, sections "New crates" and "Config schema"

## Notes

- Assumption: story ids are 1-based within each epic (story 1.1 = entry id 1).
- Assumption: epic-level `after` in the initiative tickets.toml encodes build order; story-level `after` lives in each epic's tickets/tickets.toml.