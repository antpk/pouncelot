# BMad Output Index — Capture Utility (Pouncelot)

Pouncelot was called Project X until December 2026.

Planning artifacts for the BMad Method v7 workflow. Each initiative is a
self-contained folder with its own PRD, architecture, tickets, and plans.

## Initiatives

| Initiative | Main file | Purpose |
|---|---|---|
| **Capture Utility** (Phase 1) — closed July 2026 | `initiative-capture-utility/initiative-capture-utility.md` | Ultra-wide low-latency capture: V4L2 capture cards in a decorationless, GPU-rendered window with direct-access switching. |
| **KVM Extension** (Phase 2) — active | `initiative-kvm-extension/initiative-kvm-extension.md` | Forward keyboard and mouse from the Pouncelot window to the captured target through a CH9329 serial HID bridge. |
| **Remote Stream** (Phase 3) | `initiative-remote-stream/initiative-remote-stream.md` | Make Sunshine/GameStream hosts first-class feeds: pairing, streamed video and audio, and network keyboard/mouse alongside V4L2 feeds. |
| **Windows and macOS** (Phase 4) — planned | `initiative-windows-macos/initiative-windows-macos.md` | Build and run Pouncelot on Windows and macOS: network sources first, capture cards and the CH9329 later. |
| **Tidy up, sound, Windows/macOS** (Phase 5) — approved, not started | `initiative-tidy-sound-platforms/initiative-tidy-sound-platforms.md` | Tidy the repository, update libraries, add SPICE/Incus/RDP sound, and close the Windows and macOS gaps. |

Each initiative folder also holds its own `tickets/`, plans, research, and
retrospectives. `initiative-capture-utility/` additionally contains
`architecture-capture-utility/`, `ux-capture-utility/`, and `project-closure/`.

## Top-level plans

- `plan-rename-pouncelot.md` — plan for the Project X → Pouncelot rename
- `plan-device-manager-by-id-links.md` — fix by-id symlink resolution, discovery naming, and monitor deadlocks (built)
- `plan-v4l2-format-negotiation-fix.md` — fix frame-interval units, format filtering, and negotiation ordering (built)

## Other content

- `project-history.md` — session transcripts and key decisions
- `backlog/` — unfixed bugs and stories, each with a plan
- `archive/` — superseded artifacts (older PRDs)
- `branding-pouncelot/` — branding drafts (`cats-draft.html`)
- `migration-v6-v7/` — BMad Method v6 → v7 artifact migration notes (done)
- `party-mode/` — party-mode agent memories
