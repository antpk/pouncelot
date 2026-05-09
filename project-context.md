# Project Context

## AI Agent Rules

### Python Environment Management
- **Mandatory Virtual Environment**: All Python-based agent tools and scripts must execute within a dedicated virtual environment located at `_bmad_venv/`.
- **No Global Installs**: Never install Python packages into the system Python. 
- **Execution Pattern**: Always use the explicit path to the venv interpreter for installations and executions (e.g., `./_bmad_venv/bin/python -m pip install ...` or `./_bmad_venv/bin/python script.py`).
- **Dependency Isolation**: The `_bmad_venv/` is strictly for BMad agent utilit1y tools and must not be used for the actual product development.

### Documentation & Artifacts
- **Output Location**: Project artifacts (PRDs, Architecture, Stories) are stored in `_bmad-output/`.
- **Version Control**: All `.md` files within `_bmad-output/` should be tracked by Git to preserve the history of engineering decisions.
- **Volatility**: Only volatile/generated files (like `.venv/`, `__pycache__`, or temporary logs) should be ignored.

### Autonomy vs. Consultation
- **Autonomous Analysis**: Do not pause or request permission for routine investigative actions, such as reading files, searching the codebase, or performing technical research to gather context. Proceed with these tasks automatically.
- **Significant Decisions**: Stop and seek user input when faced with significant architectural choices, major refactors, changes to project structure, or decisions that require human preference/judgment.

### Containerized Development & Testing
- **Environment Constraint**: The local development environment has linker issues (e.g., `cannot find crtbeginS.o`). **Always use containerized builds and tests — never run `cargo` directly on the host.**
- **Makefile Targets** (defined in the project-root `Makefile`):
    - `make build` — Builds the container image (`podman build -t project-x-build .`)
    - `make test` — Runs `cargo test` inside the container image
    - `make dev-test ARGS="..."` — Runs `cargo test` inside the container with host device mounts (`/dev/video0`) for hardware-access testing
- **Container Image**: Uses `rust:1.82-slim-bookworm` with FFmpeg/system dependencies pre-installed.
- **When to use which**:
    - `make build` → after any source or `Cargo.toml` changes, before testing
    - `make test` → for general test runs and CI
    - `make dev-test ARGS="test_name"` → when tests need access to real hardware (e.g., V4L2 video devices)

### Configuration File
- **Location**: `~/.config/project-x/config.yaml`
- **Sample**: `sample_config.yaml` (project root) — copy to config location and customize
- **Format**: YAML with `serde` validation. All fields have defaults — only override what you need.
- **Structure**: `devices`, `window`, `input`, `pipeline`, `monitor` sections
- **Loading**: `device_manager::load_config()` or `device_manager::load_default_config()`
