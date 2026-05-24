# Story 11.9: Update Documentation — Config Schema, Keyboard, Known Issues

## Story
**ID:** 11.9
**Key:** 11-9-update-documentation
**Title:** Update Documentation — Config schema, keyboard shortcuts, known issues
**Status:** ready-for-dev
**Priority:** P1 — Docs must match reality before beta
**Estimated Effort:** Low (2–4h)
**Dependencies:** None

## Acceptance Criteria
- [ ] `README.md` or docs contain accurate config.yaml schema with all fields and examples
- [ ] Keyboard shortcuts documented (numeric keys for feed switching, Escape to quit, double-tap Q to quit)
- [ ] Known issues section updated (device disconnect detection bug, Wayland raw pointer risk, audio .unwrap() count)
- [ ] Hardware compatibility matrix references point or is embedded in docs
- [ ] All doc links and cross-references resolve correctly

## Description
The project documentation is stale — it was written for the GTK4 era and doesn't reflect the current winit/wgpu/egui architecture, the new keyboard shortcuts, or the updated config schema. Users installing from an AppImage or building from source need accurate docs to configure and use the software.

### What Needs Updating
1. **Config Schema** — The current config example in the epic file (`~/.config/project-x/config.yaml`) with `device`, `window`, and `pipeline` sections is the authoritative schema but isn't reflected in project documentation. Need a dedicated docs section or README update.
2. **Keyboard Shortcuts** — After Story 11.0 (OSD) and 11.1 (Graceful Exit), the system supports: numeric keys for feed switching, Escape to quit, double-tap Q to quit. These need documentation.
3. **Known Issues** — Document current known issues with calibration status and any mitigations.

### Implementation Guidance
- Locate the existing documentation files (likely `README.md`, `docs/` folder)
- Update the config schema section with the authoritative YAML from the epic file
- Add a keyboard shortcuts table
- Add or update a "Known Issues" section with current blockers and their status
- Keep it concise — this is for end users, not developers

### Files to Touch
- `README.md` — main documentation (likely needs major update)
- `docs/` directory — if documentation exists there, update accordingly
- Potentially: `_bmad-output/epics-and-stories/` if a hardware compatibility matrix doc exists
