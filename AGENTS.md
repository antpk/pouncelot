# BMad Agent Instructions

## Core Knowledge
- **Project Type**: BMad (BMad Method) agentic framework/workflow system.
- **Primary Modules**: 
  - `core`: Utility skills (Brainstorming, Distillator, Help, Index Docs, Party Mode).
  - `bmm`: Workflow-driven skills organized into phases (1-analysis, 2-planning, 3-solutioning, 4-implementation).
- **Output Location**: Default is `{project-root}/_bmad-output`. Always check this directory for artifacts (PRDs, Architecture, Stories, etc.).

## Project X Context
**Project**: Rust-based media capture pipeline (V4L2 cameras → FFmpeg decode → wgpu GPU render → egui overlay).
- **Workspace**: 5 crates (`project-x-types`, `device_manager`, `core_pipeline`, `windowing`, `cli_interface`) at project root.
- **Runtime**: All tool interaction must go through the Makefile — never run raw `cargo`/`rustc` on host (broken sysroot). Use `make check` for fast iteration, `make test` for containerized tests.
- **Key dependencies**: FFmpeg 8.1, wgpu 29, egui 0.34, serde, cpal (optional audio).
- **All agents should read `project-context.md` before implementing code.**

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

## Subagent Strategy (Context Window Management)
**Principle**: The main agent orchestrates; subagents do the heavy lifting. Never load entire files or large codebases into the main context window directly.

### When to Use Subagents
- **Code exploration**: Spawn a subagent to explore unfamiliar code, trace dependencies, or map out a module's structure before acting.
- **Multi-file analysis**: If a task touches 3+ files, use separate subagents per file/module rather than loading everything.
- **Comparative work**: For diff analysis, review findings, or competitive comparison, use subagents to gather data in parallel.
- **Research tasks**: Domain research, technical deep-dives, and pattern searches should be delegated to subagents.

### When NOT to Use Subagents
- Single-file edits where the full file fits in context.
- Quick questions answerable from open files or hover/definition tools.
- Tasks requiring immediate round-trip feedback (subagents are fire-and-forget by default).

### Best Practices
1. **Start fresh**: Launch subagents with a clean context — don't inherit the main agent's accumulated conversation.
2. **Be specific**: Give subagents narrow, well-scoped tasks. "Explain the frame pipeline in `core_pipeline`" is better than "understand the project."
3. **Use `run_in_background: true`** for non-blocking tasks; check back with `get_subagent_result`.
4. **Merge findings**: The main agent synthesizes subagent outputs into decisions — don't just pass through raw data.
5. **Avoid context stacking**: If a task naturally splits into sequential exploration → implementation, do the exploration first (as a subagent), absorb the answer, then act directly without another subagent layer.
