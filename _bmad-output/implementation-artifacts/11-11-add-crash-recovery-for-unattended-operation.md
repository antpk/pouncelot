# Story 11.11: Add Crash Recovery for Unattended Operation

## Story
**ID:** 11.11
**Key:** 11-11-add-crash-recovery-for-unattended-operation
**Title:** Add crash recovery for unattended operation (watchdog or systemd service)
**Status:** ready-for-dev
**Priority:** P2 — Required for beta-ready unattended monitoring
**Estimated Effort:** Trivial (1–2h)
**Dependencies:** None

## Acceptance Criteria
- [ ] Application restarts automatically after crash when running under a supervisor (systemd or watchdog)
- [ ] Configurable max restart attempts and restart delay
- [ ] No infinite restart loops — backoff between restarts
- [ ] Graceful shutdown on SIGTERM is verified (from Story 11.1) works correctly with restart mechanism
- [ ] Logs capture crash context before restart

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
