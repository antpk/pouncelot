# BMad Agent Instructions

## Core Knowledge
- **Project Type**: BMad (BMad Method) agentic framework/workflow system.
- **Primary Modules**: 
  - `core`: Utility skills (Brainstorming, Distillator, Help, Index Docs, Party Mode).
  - `bmm`: Workflow-driven skills organized into phases (1-analysis, 2-planning, 3-solutioning, 4-implementation).
- **Output Location**: Default is `{project-root}/_bmad-output`. Always check this directory for artifacts (PRDs, Architecture, Stories, etc.).

## Workflow Phases & Gates
Follow the BMad sequence to avoid context misalignment:
1. **Analysis**: Domain/Market/Technical Research $\rightarrow$ Product Brief $\rightarrow$ Document Project.
2. **Planning**: Create PRD $\rightarrow$ Create UX Design $\rightarrow$ Validate PRD.
3. **Solutioning**: Create Architecture $\rightarrow$ Create Epics & Stories $\rightarrow$ Check Implementation Readiness.
4. **Implementation**: Sprint Planning $\rightarrow$ Story Cycle (Create $\rightarrow$ Validate $\rightarrow$ Dev $\rightarrow$ Review).

## Key Operational Commands & Tips
- **Help**: Use `bmad-help` to determine current phase and recommended next steps.
- **Context Management**: 
  - Use `bmad-generate-project-context` for brownfield projects to generate an optimized `project-context.md`.
  - Use `bmad-index-docs` to help navigate large documentation sets.
  - For token efficiency, use `bmad-distillator` to create LLM-optimized distillates.
- **Verification**: Check `_bmad-output/` for artifacts. If a phase requires a "gate" (e.g., PRD validation), ensure the artifact exists before moving to Solutioning.

## Agent Workflow Conventions
- **Fresh Context**: When invoking a new skill, it is highly recommended to start in a fresh context window.
- **Artifact-Driven**: Decisions should be grounded in the artifacts found in `_bmad-output/`. If docs conflict with generated artifacts, trust the artifacts.
- **Multi-Agent**: Use `bmad-party-mode` when multiple perspectives are needed for a complex decision.
