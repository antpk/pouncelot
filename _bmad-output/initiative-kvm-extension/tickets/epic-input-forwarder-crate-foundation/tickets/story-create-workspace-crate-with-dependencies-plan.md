---
title: "Create Workspace Crate with Dependencies"
type: chore
ticket: "0"
created: "2026-07-05"
status: done
---

<intent-contract>

## Intent

This is the first story in Epic A (input_forwarder Crate Foundation) within KVM Extension Phase 2. It creates the `input_forwarder` workspace crate — the future host for CH9329 USB-HID-to-KVM forwarding logic.

**Problem:** The project needs a new crate to handle KVM input forwarding via CH9329 USB serial HID devices, but no such crate exists in the workspace yet.

**Approach:** Add `input_forwarder` as a new workspace member alongside the 6 existing crates (`project-x-types`, `project-x-config`, `device_manager`, `core_pipeline`, `windowing`, `cli_interface`). Configure it with the required dependencies (`serialport`, `crossbeam-channel`, `log`, `serde`, `chrono`), ensure it compiles cleanly in the containerized build, and provide meaningful stub implementations for protocol constants, command types, worker thread entry point, and crossbeam message definitions.

## Boundaries & Constraints

**Always:** Rust 2021 edition, all tool interaction through the Makefile (`make check` only — never raw `cargo` on host), panic = "abort" allowed for this crate, use crossbeam channels for thread communication, no circular dependencies with existing crates.

**Block If:** Containerized build environment is unavailable (cannot run `make check`).

**Never:** Depend on any existing workspace crate (this is the foundation — nothing else depends on it yet), add `panic = "unwind"` override, include feature flags beyond defaults.

## I/O & Edge-Case Matrix

| Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----------|--------------|---------------------------|----------------|
| workspace_member_added | Root Cargo.toml has old members list without `input_forwarder` | `members` array includes `"input_forwarder"` alongside existing 6 crates | N/A — this is a structural edit |
| crate_compiles | Fresh `input_forwarder/` with valid Cargo.toml and lib.rs stubs | `make check` succeeds with zero errors, zero warnings about dead code in pub items | Check output for any compilation errors |
| no_circular_deps | No existing crate references `input_forwarder` | Workspace graph has `input_forwarder` as a leaf node only (no path dependencies from it to other crates) | None expected at this stage |
| meaningful_stubs | protocol.rs, commands.rs, worker.rs all contain real code | Protocol defines CH9329 constants (0x57AB head, 115200 baud); Commands has Command enum; Worker has Worker struct with public methods | Public API surface is non-empty and semantically correct |

</intent-contract>

## Code Map

- `Cargo.toml` — Add `"input_forwarder"` to workspace members array
- `input_forwarder/Cargo.toml` — New crate manifest with 5 dependencies
- `input_forwarder/src/lib.rs` — Crate root: module declarations and public re-exports
- `input_forwarder/src/protocol.rs` — CH9329 protocol constants (head bytes, baud rate, frame structure)
- `input_forwarder/src/commands.rs` — Command enum and crossbeam mpsc message types
- `input_forwarder/src/worker.rs` — Worker struct skeleton with thread entry point

## Tasks & Acceptance

**Execution:**
- [ ] `Cargo.toml` -- EDIT — Append `"input_forwarder"` to workspace members array, preserving formatting style (4-space indent matching existing entries)
- [ ] `input_forwarder/Cargo.toml` -- CREATE — New package manifest: edition 2021, version 0.1.0, dependencies: serialport 4, crossbeam-channel 0.5, log 0.4, serde 1.0 with derive feature, chrono 0.4 without default features
- [ ] `input_forwarder/src/lib.rs` -- CREATE — Module declarations for protocol, commands, worker; public re-exports of main types; crate-level documentation
- [ ] `input_forwarder/src/protocol.rs` -- CREATE — CH9329 constants: HEAD_HIGH=0x57, HEAD_LOW=0xAB, ADDR_HOST=0x01, ADDR_DEVICE=0x02, BAUD_RATE=115200, FRAME_HEADER_SIZE=6, MAX_FRAME_LEN=18
- [ ] `input_forwarder/src/commands.rs` -- CREATE — Command enum with variants (Connect, Disconnect, SendKeys, ReleaseKeys); CH9329Message wrapper for mpsc communication
- [ ] `input_forwarder/src/worker.rs` -- CREATE — Worker struct with serial port path and tx channel fields; public `new()` constructor taking serial path and crossbeam Sender<CH9329Message>; `run()` method skeleton logging its start

**Acceptance Criteria:**
- Given the workspace root Cargo.toml, when I read the members array, then `"input_forwarder"` appears as a member alongside the existing 6 crates
- Given `make check` is run in the project root, when it completes, then it exits with code 0 and no errors (dead-code warnings on private items are acceptable)
- Given `input_forwarder/src/protocol.rs`, when I read its public constants, then HEAD_HIGH=0x57, HEAD_LOW=0xAB, BAUD_RATE=115200 are all present
- Given `input_forwarder/src/commands.rs`, when I check the Command enum, then it contains Connect, Disconnect, SendKeys, ReleaseKeys variants
- Given `input_forwarder/src/worker.rs`, when I inspect the Worker struct, then it has a public `new(path: &str, tx: Sender<CH9329Message>) -> Self` constructor and a `run(&self)` method
- Given the crate dependency graph, when I verify Cargo.toml path dependencies from other crates, then no existing crate lists `input_forwarder` as a dependency (no circular deps)

## Spec Change Log

## Review Triage Log

## Design Notes

The crate is designed to be dependency-free with respect to the rest of the workspace. All three internal modules (`protocol`, `commands`, `worker`) are tightly coupled within this crate only. The crossbeam-channel dependency is chosen (over std mpsc) because the project already uses crossbeam 0.8 in `cli_interface` and `windowing`. The `serialport` crate at version 4 provides the async and sync APIs needed for USB HID communication.

## Verification

**Commands:**
- `cd /home/user/dev/test2 && make check` -- expected: compilation succeeds with exit code 0
- `grep -c 'input_forwarder' Cargo.toml` -- expected: at least 1 match in workspace members

**Manual checks (if no CLI):**
- `input_forwarder/` directory exists with `Cargo.toml`, `src/lib.rs`, `src/protocol.rs`, `src/commands.rs`, `src/worker.rs`
- Root `Cargo.toml` members array includes `"input_forwarder"`

## Acceptance criteria (from epics.md)

### Story A.0: Create Workspace Crate with Dependencies
**Priority:** P0 — Blocks all other KVM stories
**Description:** Add `input_forwarder` as a new workspace member alongside the existing 6 crates. Configure Cargo.toml with required dependencies and ensure it compiles within the containerized build environment.
**Acceptance Criteria:**
- `input_forwarder` appears in workspace root `[workspace]` members list
- Dependencies declared: `serialport`, `crossbeam-channel`, `log`, `serde`, `chrono`
- Crate compiles cleanly: `cargo check --package input_forwarder` passes in container
- No circular dependencies with existing crates (windowing, cli_interface, device_manager, project-x-types, project-x-config)
- `src/lib.rs` exports a minimal public API stub that can be wired into the CLI entry point later

**Files to Touch:**
- Root `Cargo.toml` — add `input_forwarder` to members
- Create `input_forwarder/Cargo.toml` — dependencies
- Create `input_forwarder/src/lib.rs` — module declarations
- Create `input_forwarder/src/protocol.rs` — CH9329 protocol constants
- Create `input_forwarder/src/worker.rs` — worker thread entry point
- Create `input_forwarder/src/commands.rs` — command types and mpsc message definitions

## v6 record frontmatter

```yaml
title: 'Story A.0 — input_forwarder Crate Foundation'
type: 'feature' # feature | bugfix | refactor | chore
created: '2026-07-05'
status: 'done' # draft | ready-for-dev | in-progress | in-review | done | blocked
review_loop_iteration: 0 # incremented by step-04 before each review loopback
followup_review_recommended: false # set by step-04 on status: done from the final review pass significance judgment
context: [] # optional: `{project-root}/`-prefixed paths to project-wide standards/docs the implementation agent should load. Keep short — only what isn't already distilled into the spec body.
warnings: [] # optional: machine-readable warnings for orchestration, e.g. oversized, multiple-goals
```
