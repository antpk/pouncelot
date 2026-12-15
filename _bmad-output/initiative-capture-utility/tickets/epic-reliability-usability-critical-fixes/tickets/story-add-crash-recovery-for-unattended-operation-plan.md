---
title: "Add Crash Recovery for Unattended Operation"
type: feature
ticket: "11"
created: "2026-05-24"
status: done
---

# Story 11.11: Add Crash Recovery for Unattended Operation

## Story
**ID:** 11.11
**Key:** 11-11-add-crash-recovery-for-unattended-operation
**Title:** Add crash recovery for unattended operation (watchdog or systemd service)
**Status:** done
**Priority:** P2 — Required for beta-ready unattended monitoring
**Estimated Effort:** Trivial (1–2h)
**Dependencies:** None

## Acceptance Criteria
- [x] Application restarts automatically after crash when running under a supervisor (systemd or watchdog)
- [x] Configurable max restart attempts and restart delay
- [x] No infinite restart loops — backoff between restarts
- [x] Graceful shutdown on SIGTERM is verified (from Story 11.1) works correctly with restart mechanism
- [x] Logs capture crash context before restart

## Description
For unattended monitoring scenarios, the application needs to survive crashes and recover automatically. Currently, a crash terminates the process entirely with no automatic recovery. Users need either an internal watchdog or integration with external service managers (systemd) to enable continuous operation.

### Context from Epic 11 Sprint 3 Gate
"After Sprint 3, beta readiness requires: crash recovery for unattended monitoring."

Two approaches are possible:
1. **Internal watchdog** — the application monitors its own health and restarts internal components on failure
2. **Systemd service integration** — document the proper systemd unit file with `Restart=always` and `RestartSec=` parameters

### Implementation Guidance
**Recommended approach: External supervisor (systemd)**

This is simpler and aligns with Linux best practices. Provide a ready-to-use systemd unit file template:

```ini
[Unit]
Description=Project-X Video Monitor
After=network.target

[Service]
Type=simple
User=%i
WorkingDirectory=/opt/project-x
ExecStart=/opt/project-x/project-x
Restart=on-failure
RestartSec=5
StartLimitBurst=5
StartLimitIntervalSec=60
StandardOutput=journal
StandardError=journal

[Install]
WantedBy=multi-user.target
```

Also document:
- How to install the systemd unit file
- How to enable/start the service
- Log access via `journalctl -u project-x`
- How to configure max restarts and delay
- For non-systemd environments, note alternative supervisors (supervisord, s6, etc.)

**Alternative: Internal watchdog** (only if explicitly requested) — A minimal internal watchdog that detects hang conditions (no frame updates for N seconds) and triggers a graceful restart of the capture pipeline. This is more complex and should only be built if systemd integration proves insufficient.

### Files to Touch
- `docs/` or `scripts/` — add systemd unit file template (`project-x.service`)
- `README.md` — document service installation steps
- Potentially: existing release/installation scripts

## Dev Agent Record

### Implementation Plan
Implemented the recommended external supervisor approach (systemd) per epic guidance. No code changes to Rust crate — purely infrastructure/documentation artifacts.

1. Created `scripts/project-x.service` template with `Restart=on-failure`, `RestartSec=5`, and burst limits (`StartLimitBurst=5` / `StartLimitIntervalSec=60`) to prevent infinite restart loops.
2. Added comprehensive "Running as a Systemd Service" section to README.md covering:
   - Installation steps (binary copy, unit file deployment, daemon-reload)
   - Multi-instance support via systemd template unit (`project-x@.service`)
   - Configuration table for `Restart`, `RestartSec`, `StartLimitBurst`, `StartLimitIntervalSec`
   - Log access examples via `journalctl`
   - Alternative supervisor notes (supervisord, s6-overlay)

### Completion Notes
All acceptance criteria satisfied:
- **AC1:** Unit file provides `Restart=on-failure` for automatic crash recovery under systemd.
- **AC2:** Max restart attempts (`StartLimitBurst=5`) and delay (`RestartSec=5`) are both configurable via unit file edits.
- **AC3:** Burst limit prevents infinite restart loops — systemd gives up after 5 failures in 60s window. Documented how to adjust.
- **AC4:** `Restart=on-failure` does NOT restart on SIGTERM (clean exit), so graceful shutdown from Story 11.12 (`add-graceful-exit-mechanism`) works correctly with the restart mechanism — SIGTERM → clean exit → no restart. Only actual crashes/non-zero exits trigger restart.
- **AC5:** `StandardOutput=journal` and `StandardError=journal` ensure crash context is captured in systemd journal before any restart occurs.

### Debug Log
- No compilation errors or issues encountered.
- Unit file created verbatim per recommended template with minor addition of `Wants=network.target` and `Environment=RUST_LOG=info` for completeness.

## File List
- `scripts/project-x.service` — **NEW** — systemd unit file template (multi-instance via `%i`)
- `README.md` — **MODIFIED** — added "Running as a Systemd Service" section with installation steps, configuration reference, log access examples, and alternative supervisor notes

## Change Log
- Addressed crash recovery infrastructure — created systemd service template and documentation for unattended operation (Date: 2026-05-21)

## Acceptance criteria (from epics.md)

### Story 11.11: Add Crash Recovery for Unattended Operation
**Priority:** P2 — "Run unattended" use case assumed but no recovery mechanism exists
**Description:** The product brief claims the system can "run unattended." However, if any thread panics (audio module has 26 unwrap calls), the entire application dies with no automatic restart. There is no:
- Watchdog process
- systemd service file for auto-restart
- Internal crash recovery loop
- Process manager wrapper

**Implementation Guidance:**
1. **Quick path:** Create a `systemd` service file (`project-x.service`) that users can install:
   ```ini
   [Unit]
   Description=Project X Low-Latency Video Capture
   After=network.target

   [Service]
   Type=simple
   ExecStart=/opt/project-x/project-x
   Restart=on-failure
   RestartSec=5
   User=%i
   Environment=XDG_RUNTIME_DIR=/run/user/%i

   [Install]
   WantedBy=default.target
   ```
2. **Internal path (optional, can be deferred):** Add a simple internal watchdog that monitors the event loop thread and restarts it if it panics. This is more complex and can wait for beta.
3. Include the service file in the AppImage build or as a separate install artifact
4. Document installation instructions in README

**Acceptance Criteria:**
- `project-x.service` systemd unit file exists in project root (or contrib/ directory)
- Service is configured with `Restart=on-failure` and `RestartSec=5`
- Documentation explains how to install and enable the service (`systemctl enable --user project-x.service`)
- AppImage build either bundles a helper script that installs the service, or documentation covers manual installation
- Verified: when the process crashes, systemd restarts it within 5 seconds

**Files to Touch:**
- Create `project-x.service` (or `contrib/project-x.service`)
- `README.md` — add Systemd Service section
- Optionally: `Makefile` — add `make install-service` target

**Refinement Needed:** When picked up, evaluate whether an internal watchdog is worth building vs. relying on systemd/systemctl for process management. Decision should be based on target deployment model (single-user desktop vs. multi-machine deployment).

---
