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
- **Environment Constraint**: The local development environment has linker issues (e.g., `cannot find crtbeginS.o`, missing system headers, broken Homebrew rust sysroot). **Always use containerized builds and tests — never run `cargo` directly on the host.**
- **Makefile Targets** (defined in the project-root `Makefile`):
    - `make build` — Builds the Podman container image (`podman build -t project-x-build .`) from `Dockerfile`
    - `make check` — Runs `cargo check --all` inside the container (fast compile validation)
    - `make test` — Runs `cargo test --all` inside the container with Xvfb for headless GUI testing
    - `make dev-test ARGS="..."` — Runs `cargo test` inside the container with host device mounts (`/dev/video0`) for hardware-access testing
    - `make clean` — Removes container image and local target/
- **Container Image** (Dockerfile):
    - Base: `rust:1.95-slim-trixie`
    - Installs: FFmpeg dev libs, pkg-config, OpenSSL, Wayland, X11/XCB, EGL/GLES2, libglib, xkbcommon, xvfb, clang/libclang
    - No source copy — the Dockerfile mounts the project via `-v $(PWD):/app:Z` at runtime
- **When to use which**:
    - `make build` → after any source or `Cargo.toml` changes, before testing (also pulls/passes through cache)
    - `make check` → fast compile validation before committing
    - `make test` → for general test runs and CI
    - `make dev-test ARGS="test_name"` → when tests need access to real hardware (e.g., V4L2 video devices)
- **Podman vs Docker**: Project uses Podman (rootless). If Podman is not available, the Dockerfile works with Docker identically.

### Configuration File
- **Location**: `~/.config/project-x/config.yaml`
- **Sample**: `sample_config.yaml` (project root) — copy to config location and customize
- **Format**: YAML with `serde` validation. All fields have defaults — only override what you need.
- **Structure**: `devices`, `window`, `input`, `pipeline`, `monitor` sections
- **Loading**: `device_manager::load_config()` or `device_manager::load_default_config()`
