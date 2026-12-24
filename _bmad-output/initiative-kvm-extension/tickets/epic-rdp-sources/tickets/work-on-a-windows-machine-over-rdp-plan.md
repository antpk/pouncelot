---
title: 'Work on a Windows machine over RDP'
type: feature
ticket: 2
created: '2026-12-24'
status: ready-for-dev
baseline_revision: ''
route: full
route_source: auto
risk: medium
review: ''
review_source: ''
lenses_ran: []
review_loop_iteration: 0
context: [AGENTS.md, _bmad-output/initiative-kvm-extension/tickets/epic-rdp-sources/epic-rdp-sources.md, _bmad-output/initiative-kvm-extension/tickets/epic-rdp-sources/tickets/story-one-interface-for-network-sources-plan.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Traces:** E11-REQ-03 to E11-REQ-12, INV-1, INV-2, INV-3, INV-4

**Problem:** A Windows machine can only be used through a capture card, Sunshine or a VM console.

**Approach:** An `rdp_client` crate on IronRDP, shaped like `vnc_client`, plugged in through story 1's `SourceDriver`. The certificate is accepted once in the source's editor and its fingerprint kept in the source's settings.

## Boundaries & Constraints

**Always:**
- INV-1 — connecting, login and decoding run on the driver's own thread.
- INV-2 — input goes through the registry slot and its generation, as for VNC and SPICE.
- INV-3 — the password lives in the secret store only; never in the config, a log line, an error or a status.
- The certificate is compared before any credential is sent. No setting switches the check off.
- Exact version pins for the IronRDP crates.

**Never:**
- No sound, clipboard, drives, gateway, or several screens.
- No reconnecting inside the RDP crate: the capture loop does that.
- No kind check outside config, editors, labels, `drivers.rs` and `rdp_feed.rs`.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected | Error handling |
|----|----------|---------------|----------|----------------|
| REQ-03 A | Open | trusted certificate, right password | desktop shown, mouse pointer visible in it | — |
| REQ-04 B | First connection | no fingerprint saved | stops before the login, asks the user to check the certificate in the settings | parks |
| REQ-04 C | Trust | user accepts the fingerprint in the editor and saves | connects by itself, never asks again | — |
| REQ-05 D | Changed certificate | saved fingerprint differs | no login; says that the certificate changed | parks |
| REQ-06 E | Keys, pointer, buttons, wheel | keyboard and mouse on | scancodes; positions scaled to the desktop; wheel up and down | view-only sends nothing |
| REQ-07 F | Unreachable or Remote Desktop off | no answer / port refused | says so, tries again | retries |
| REQ-07 G | Wrong password / none saved | login refused / missing | says so; the missing one asks for it | parks |
| REQ-08 H | Connection lost with a key held | network gone | reconnects, releases everything first; old input never arrives | retries |
| REQ-12 I | Someone else logs in | server says "replaced by another connection" | says so, waits for the user | parks |
| REQ-12 J | User signs out / administrator ends it | server's reason | says the session was ended | parks |
| REQ-09 K | Editor | add, change, remove | host, port, user, screen size, password, certificate | validation as for other sources |
| REQ-10 L | Editor | RDP source open | says that connecting locks the machine's own screen | — |

</frozen-after-approval>

## Code Map

- `vnc_client/src/lib.rs`, `driver.rs` -- the pattern to follow: target, provider, error slot, driver thread with a current-thread tokio runtime, input drained from the slot.
- `remote_input/src/lib.rs` -- `InputSlot`, `RemoteInput`; scancodes are PC set 1, plus 0x100 for extended keys, `PAUSE`, `MODIFIERS`.
- `spice_client/src` -- how scancode input, releases at the start and at the end are done.
- `cli_interface/src/{source_driver,drivers,vnc_feed}.rs` -- the interface, the registration, a small example (story 1).
- `windowing/src/{spice_editor,ca_check,password_editor}.rs` -- editor pattern, a background check, the shared password section.
- `pouncelot-config/src/lib.rs` (`SpiceConfig` and its validation), `source_caps.rs`.

## Tasks & Acceptance

**Execution:**
- [ ] 1. `rdp_client/` -- the crate: connect, certificate check, login, picture with pointer, input, end reasons, `fetch_certificate` for the editor; unit tests and an ignored test against a real machine -- ~1,200 lines, separate worktree, not for Qwen
- [ ] 2. `pouncelot-config` -- `rdp` block (`host`, `port` 3389, `user`, `domain`, `resolution` 1920x1080, `certificate`), `SourceKind::Rdp`, `caps()`, slot key, validation, round-trip tests -- ~250
- [ ] 3. `cli_interface/src/rdp_feed.rs`, `drivers.rs` -- the driver and the words for every end reason -- ~250
- [ ] 4. `windowing` -- add tab, editor, certificate check and trust button, labels, lock notice -- ~450, two tasks
- [ ] 5. End-to-end tests against the Windows VM; `make check-windows`, `check-macos`, `ci-local`; README and list of files changed outside the allowed places -- ~150

**Acceptance Criteria:**
- Every matrix row has a test, or a check against the real Windows machine noted below.
- Adding RDP changed only its crate, config, editor and labels, `drivers.rs` and `rdp_feed.rs`; every exception is listed.

## Implementation Notes

## Plan Change Log

- 2026-12-24: the owner asked to go on to RDP overnight and allowed the use of the Windows VM.

## Review Triage Log

## Design Notes

- Fingerprint: SHA-256 of the DER certificate, `sha256:` and lower-case hex, in the source's `certificate` setting. Saving it changes the source, which already restarts it.
- The editor asks the machine for its certificate itself (`rdp_client::fetch_certificate`, no login) on a background thread, shows it, and the user presses "Trust". What was trusted is then what the driver compares.
- `caps()`: `saved_password`, `Slot(Scancodes)`, everything else off. RDP takes input at any time, so no new session on a KVM switch.

## Verification

- As story 1, plus the ignored RDP test against the VM (address and login from the environment, never in a file).
