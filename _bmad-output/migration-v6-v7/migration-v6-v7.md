---
type: migration
title: BMad Method v6 → v7 artifact migration
status: done
created: 2026-12-15
---

# BMad Method v6 → v7 artifact migration

Migration file: `.claude/skills/bmod-method/migration-1.toml` (method, 6 → 7).
Backup: `.v6-v7-migration-backup-20261215-1842/` (holds `_bmad/` and all 136 files of `_bmad-output/`; gitignored with `*`; never committed).

## Source folders

Read from the backup's `_bmad/config.toml`, because `bmad setup` had already removed the keys:

- `core.output_folder` = `_bmad-output`
- `modules.bmm.planning_artifacts` = `_bmad-output/planning-artifacts`
- `modules.bmm.implementation_artifacts` = `_bmad-output/implementation-artifacts`
- `modules.tea.test_artifacts` = `_bmad-output/test-artifacts`: the folder does not exist, so there is nothing to move and no key to rewrite.

Detect signals matched: `sprint-status.yaml` in the implementation folder; dated run folders `prds/prd-kvm-extension-2026-07-04/prd.md` and `briefs/brief-test2-2026-07-04/brief.md`. There is no `active_initiative` and no `initiative-*/` folder.

## Answers

| Question | Answer | Reason |
|---|---|---|
| Source folders correct, and is there content anywhere else? | Yes. `_bmad-output/stories/` and the root docs are also inventoried. | Default; the inventory also found `_bmad-output/stories/c-kvm-extension-phase-2/`. |
| `workspace`: should the store get its own repo or a workspace? | No. The store stays tracked in `project-x-capture`. | User choice. |
| Initiative grouping | Two initiatives: `initiative-capture-utility` (Phase 1, closed) and `initiative-kvm-extension` (Phase 2, active). | User choice. The inventory shows two separate PRDs, briefs and architectures. |
| KVM story status | Trust the build records: A.0, A.1, B.0, B.1 and C.0 are `done`; all other KVM stories stay entries with no status (backlog). | User choice. `sprint-status.yaml` (all backlog) is stale. |
| Older document versions | Archive the older Capture Utility PRDs (`prd.md` v1 and `prd-project-x-2026-05-22/`). The final-state PRD stays live. | User choice. |
| Finish in-progress stories in v6 first? | Not applicable. No story is in progress. | |
| Fold unstarted stories' files into their entries? | Yes (default). No unstarted story has a file, so nothing is folded. | |

## Approval

Approved by the user on 2026-12-15.

## Commits

The repo already existed and has unrelated uncommitted changes (to BMad skills). Each step's commit stages **only** `_bmad-output/` and `_bmad/custom/`, so the unrelated changes are left as they are. Nothing is pushed.

## Target tree

```
_bmad-output/
  initiative-capture-utility/                 # renamed from planning-artifacts/
    initiative-capture-utility.md             # envelope; status done
    prd-capture-utility-mvp-final-state/prd-capture-utility-mvp-final-state.md
    product-brief-capture-utility/product-brief-capture-utility.md     # from root product_brief_capture_utility.md
    architecture-capture-utility/architecture-capture-utility.md        # design/capture-utility-architecture.md
    component-strategy-capture-utility/…       # design/capture-utility-component-strategy.md
    interaction-roadmap-capture-utility/…      # design/capture-utility-interaction-roadmap.md
    ux-capture-utility/                        # router ux-capture-utility.md + ux-design.md, ux-specification.md, ux-design-directions.html
    research-osd-overlay-rendering-20260704/…  # research/technical-osd-overlay-rendering-wgpu-research-20260704.md
    sprint-change-proposal/sprint-change-proposal.md
    project-closure/project-closure.md         # from root
    retrospectives/                            # epics-1-10-consolidated, project-wide, phase1-closeout retros (unchanged)
    reviews/                                   # review-architecture.md, review-prd-validation.md
    deferred-work.md
    tickets/
      tickets.toml                             # epics 1–12, in order
      epic-<slug>/epic-<slug>.md               # one per epic, status done
      epic-<slug>/epic-<slug>-retrospective.md # epics 11, 12
      epic-<slug>/tickets/tickets.toml         # one [[entry]] per story
      epic-<slug>/tickets/story-<slug>-plan.md # one per v6 story file (56)
      epic-<slug>/evidence/…                   # review findings, review prompts, diffs, baseline-performance.md
    archive-v6/                                # capture-utility-epics-list.md, capture-utility-epic-{6,7,8,9,11,12}.md, design/index.md, prds/index.md, implementation prds/index.md, retrospectives/index.md, sprint-plan.md
  initiative-kvm-extension/                    # active initiative
    initiative-kvm-extension.md
    prd-kvm-extension-2026-07-04/prd-kvm-extension-2026-07-04.md
    brief-test2-2026-07-04/brief-test2-2026-07-04.md (+ .memlog.md)
    architecture-kvm-extension/architecture-kvm-extension.md
    kvm-implementation-readiness-check/…
    implementation-readiness-report-2026-07-05/…
    research-ch9329-kvm-integration/…
    tickets/
      tickets.toml                             # epics A–G → ids 1–7
      epic-kvm-crate-foundation/ …            # A: A.0, A.1 plans done; A.2 entry
      epic-keyboard-forwarding/ …             # B: B.0, B.1 plans done
      epic-mouse-forwarding-relative-mode/ …  # C: C.0 plan done; C.1 entry
      epic-toggle-control-system/ …           # D: entries
      epic-ui-feedback-indicators/ …          # E: entries
      epic-configuration-integration-per-target-kvm-state/ …  # F: entries
      epic-error-handling-resilience/ …       # G: entries
    archive-v6/                                # sprint-status.yaml, kvm-extension-2026-07-04.md (epics), prior B.0/B.1 records
  backlog/
    story-capture-dedup-debug-fix.md + bug-…-plan.md   (done)
    story-frame-conversion-perf-fix.md + …-plan.md     (done)
    story-warning-cleanup.md + chore-…-plan.md         (draft)
    (the capture-dedup review prompts sit beside its plan)
  archive/
    prd.md                                     # Capture Utility PRD v1, unchanged
    prd-project-x-2026-05-22/                  # v2 reconciliation + .decision-log.md + technical-reality.md, unchanged
  migration-v6-v7/migration-v6-v7.md
  index.md, project-history.md, project-context.md   # left in place
```

### Epic and entry mapping

**Capture Utility.** Epic ids keep their v6 numbers (1–12). Epic definitions come from `capture-utility-epics-list.md` (epics 1–5, 8, 10, 11, 12) and `design/capture-utility-epic-{6,7,9}.md`. Story ids keep their numbers (`11.0` → `id = 0` in epic 11). The two "extra" story files map to epic 10's stories:
- `epic-11/…story-extra-ui-overlay-mouse-interaction` → 10.1
- `epic-12/…story-extra-audio-capture-and-playback` → 10.2
- `epic-10/…story-00-mjpeg-quality-improvement` → 10.0

Story 1.1 has no build record, so it is an entry only. Its status comes from the closure report, so it gets a minimal `done` plan marked "record missing".

**KVM.** Epic letters A–G become ids 1–7. Story `A.0` → `id = 0`, with `v6_key = "a-0-create-workspace-crate-with-dependencies"`. B.0 and B.1 each have two records:
- B.0: `specs/story-b0-keycode-mapping.md` and `stories/story-b0-keycode-mapping-done.md`
- B.1: `specs/story-b1-…` and `stories/story-b1-…`

For each, the newer record (the implementation-complete file) becomes the plan, and the spec goes under `## Prior builds`, with its file moved to `archive-v6/`.

### Status mapping

| Source | v7 |
|---|---|
| Capture stories whose record says `done` (5.2, 6.2, 6.3, 7.1, 9.x, 10.0, 10.1, 10.2, 11.10, 11.12, 12.0, 12.1, 12.3, 12.6, 12.7) | `done` |
| Capture stories whose record has no status line (the rest of epics 1–12) | `done`. Evidence: `project-closure.md` says "All epics completed". The plan notes the source. |
| **2.1 and 7.2**: their records say `review` | `done`. Decision (2026-12-15): user chose to mark them done, citing `project-closure.md` ("All epics completed"). |
| KVM A.0, A.1, B.0, B.1, C.0 | `done` |
| KVM A.2, C.1, D.0, D.1, E.0, E.1, F.0, F.1, G.0, G.1, G.2 | entry only (backlog). Decision (2026-12-15): user kept these as backlog despite related git work. |
| Standalone specs | capture-dedup `done`, frame-conversion `done`, warning-cleanup `draft` |

Build types: `feature` by default; `bugfix` for "Fix …" stories; `refactor` for consolidate/replace/eliminate stories; `chore` for docs, CI and audit stories. Baselines: none of the records hold a trustworthy `baseline_commit` (all are empty or `pending-review`), so no plan gets `baseline_revision`. Every plan is listed as missing a baseline in the report.

### Action items

`sprint-status.yaml` has no `action_items`, so there are none to carry over.

## Left in place

- `_bmad-output/project-context.md`: `bmad-project-context` offers to absorb it.
- `_bmad-output/index.md`, `project-history.md`: not recognized. The migration leaves these alone; moving them is your call. (`index.md` links will be stale after the move. It is listed in the report.)

## References outside the store (you update these; I won't edit them)

Found by searching the project (outside `_bmad-output/` and `_bmad/`) for `planning-artifacts` and `implementation-artifacts`. The full list, with line numbers, goes in the report after step 13.

## Config changes

- `_bmad/custom/config.user.toml`: `[core] active_initiative = "initiative-kvm-extension"`.
- No `output_folder` change and no module key changes (TEA's folder doesn't exist).

## Deviations from the plan

- Story 12.4 (frame dedup prevention) → `dropped`, not done: the epic 12 retrospective records it as abandoned. `project-closure.md` counts it as closed, so this is the closest status.
- Evidence files sit in an `evidence/` folder inside each epic, and the capture-dedup review prompts are in `backlog/evidence-capture-dedup/`.
- `implementation-artifacts/specs/warning-cleanup.md` had unclosed frontmatter; it was parsed up to its first heading and kept verbatim under "v6 record frontmatter" in its plan.
- Leaf names in `backlog/`: `bug-capture-dedup-debug-fix`, `bug-frame-conversion-perf-fix`, `story-warning-cleanup`.

## Checklist results

1. **Every v6 file accounted for: pass.** All 136 backup files are under an initiative, `backlog/` or `archive/`, or are among the three left in place (`index.md`, `project-history.md`, `project-context.md`).
2. **Moved document folders keep their v6 names and have a main file named after the folder or a router: pass.** `initiative-*/`, `backlog/` and `archive/` all exist and none is empty.
3. **Older document versions: pass.** The older Capture PRDs are in `archive/` under their own names, by the user's choice.
4. **`tickets.py status` exits 0 for both initiatives: pass.** Capture Utility has 57 stories (56 done, 1 dropped), matching 56 v6 story files plus 1.1 with no record. KVM has 16 stories (5 done, 11 planned), matching the 16 story keys in `sprint-status.yaml`.
5. **Each story is one entry and each set of build records is one plan: pass.** There are 62 plans in the initiatives and 3 in backlog. The B.0 and B.1 earlier records are merged under Prior builds and archived. No epic story files were written.
6. **Plans have a build type and a mapped status, and no baseline was invented: pass.** All plans are missing baselines (disclosed). There are no epic retrospective verdicts beyond the source text.
7. **Coverage: pass, with a note.** Every epic `covers` id is an initiative R line and every entry `covers` id is an epic R line. Every initiative R is assigned to at least one epic. v6 had no FR coverage map, so the assignments are the migration's (noted in each epic).
8. **No `spec-<slug>/` pre-release folders: pass.** There were none.
9. **Live paths: pass.** 15 files were rewritten. Dead links that were already dead in v6 are listed apart in the report. The 5.2 plan's links were repaired to their intended live targets. References to the dissolved `planning-artifacts/design/` folder in the KVM PRD and brief were repointed.
10. **Active initiative: pass.** `_bmad/custom/config.user.toml` sets `[core] active_initiative = "initiative-kvm-extension"`, and `output_folder` still resolves to `_bmad-output`.
11. **Module config keys: pass.** No module key pointed inside the planning folder (TEA's `test-artifacts/` never existed).
12. **Git: pass.** The store stays in the project repo, and no file is tracked by two repositories.
13. **Backup: pass.** `.v6-v7-migration-backup-20261215-1842/` holds all 136 files and no commit includes it.
14. **Plan record: pass.** The plan records every answer, decision, the backup path and these results.
