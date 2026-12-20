# BMad Output Index — Capture Utility (Pouncelot)
Pouncelot was called Project X until December 2026.

## Quick Navigation

| Artifact | Path | Description |
|----------|------|-------------|
| **Project Context** | `project-context.md` | AI agent rules and patterns (always reference this) |
| **Sprint Plan** | `sprint-plan.md` | Current sprint tracking |
| **Product Brief** | `product_brief_capture_utility.md` | Original product intent |
| **Project History** | `project-history.md` | Session transcripts and key decisions |

## Planning

See [`planning-artifacts/prds/index.md`](planning-artifacts/prds/index.md) for PRDs, or [`planning-artifacts/design/`](planning-artifacts/design/) for architecture, UX, and epic definitions.

## Implementation

See [`implementation-artifacts/prds/index.md`](implementation-artifacts/prds/index.md) for retrospectives and close-out docs. Story files are organized by epic under [`implementation-artifacts/stories/`](implementation-artifacts/stories/).

## Directory Structure

```
_bmad-output/
├── index.md                        ← this file
├── project-context.md              ← agent rules (always reference)
├── sprint-plan.md                  ← sprint tracking
├── product_brief_capture_utility.md
├── project-history.md
│
├── planning-artifacts/
│   ├── prd.md                      ← original v1 (archived)
│   ├── design/                     ← architecture, UX, epics list
│   └── prds/                       ← PRD docs + history
│
├── implementation-artifacts/
│   ├── stories/                    ← story files by epic (epic-1 through epic-12)
│   ├── reviews/                    ← code review findings and prompts
│   ├── retrospectives/             ← all retrospectives
│   ├── specs/                      ← feature spec documents
│   └── prds/                       ← close-out retro + index
│
├── test-artifacts/                 ← (empty — test framework planned for Phase 2)
└── ux-design/                      ← consolidated into planning-artifacts/design/
```
