---
stepsCompleted: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]
inputDocuments: ['_bmad-output/planning-artifacts/prd.md', '_bmad-output/planning-artifacts/ux-design-specification.md', '_bmad-output/product_brief_capture_utility.md']
workflowType: 'architecture'
project_name: 'test2'
user_name: 'Ant'
date: '2026-04-11'
type: architecture
title: "Architecture Decision Document"
created: 2026-04-11
---

# Architecture Decision Document

_This document builds collaboratively through step-by-step discovery. Sections are appended as we work through each architectural decision together._

## Starter Template Evaluation

### Primary Technology Domain
**Systems/Low-Level (Linux Desktop Utility)** based on project requirements analysis.

### Starter Options Considered

1. **The "Lean Cargo" Approach**: Minimal, hand-crafted structure focused on zero-dependency overhead. High control, but more manual setup.
2. **The "Modular Monorepo" Approach (Selected)**: Uses Rust Workspaces to separate the high-speed video pipeline from CLI and device management. Best for isolating the "Hot Path".
3. **The "Tauri-Lite" Approach**: Uses Tauri for UI. **Rejected** due to unacceptable latency/overhead risks.

### Selected Starter: The "Modular Monorepo" (Rust Workspaces)

**Rationale for Selection:**
The Workspace approach allows us to isolate the critical "Hot Path" (video pipeline) from the management logic (CLI, device monitoring). This separation is vital to ensure that non-critical tasks do not introduce jitter or latency spikes into the sub-15ms video loop.

**Initialization Command:**
```bash
mkdir project-x && cd project-x
touch Cargo.toml
cargo new --lib core_pipeline
cargo new cli_interface
cargo new device_manager
```

**Architectural Decisions Provided by Starter:**

**Language & Runtime:**
- Rust (Stable) with `cargo` build management.

**Build Tooling:**
- `cargo` with optimized release profiles specifically tuned for low-latency/real-time targets.

**Testing Framework:**
- Standard `cargo test` suite, with specialized integration tests for the `core_pipeline` crate.

**Code Organization:**
- **Workspace-based separation**:
    - `core_pipeline`: The high-performance video processing engine.
    - `cli_interface`: User input and command handling.
    - `device_manager`: Hardware lifecycle and hot-plugging logic.

**Development Experience:**
- Optimized for VS Code with `rust-analyzer`.
- Structured for easy AppImage packaging via workspace-aware build scripts.

**Note:** Project initialization using this command should be the first implementation story.

## Implementation Patterns

### Error Handling Philosophy
**Decision: Hybrid Error Handling (Result for Management, Panic for Hot Path)**
- **Management/CLI Layer**: Uses idiomatic `Result<T, E>` for all logic and I/O, allowing graceful error reporting to the user.
- **Core Pipeline (Hot Path)**: Uses `panic!` or specialized recovery for critical hardware/logic failures to prevent non-deterministic latency and ensure a clean shutdown/restart.

### Concurrency & Synchronization
**Decision: Hybrid Threading & Lock-Free Data Flow**
- **Threading Model**: Dedicated high-priority thread for the `core_pipeline`; async runtime (e.g., `tokio`) for management and CLI.
- **Synchronization**: 
    - **Atomics**: Used for high-frequency status signals (e.g., `is_running`, `current_feed_id`).
    - **Channels**: Lock-free `crossbeam` channels for command/event messaging between async and sync domains.

### Memory Management & Ownership
**Decision: Buffer Pooling with Move-and-Return Semantics**
- **Data Path**: Pre-allocated buffer pool to avoid allocation jitter.
- **Ownership**: High-speed "Move" semantics via channels (ownership transfers from producer to consumer) to prevent contention and ensure zero-copy efficiency.

### Project Structure & Module Organization
**Decision: Strictly Decoupled Micro-Crates**
- **Structure**: A Rust Workspace with independent crates (`core_pipeline`, `cli_interface`, `device_manager`, `project-x-types`).
- **Isolation**: Compile-time enforcement prevents management dependencies from leaking into the performance-critical pipeline.
- **Common Types**: A dedicated `project-x-types` crate for shared, lightweight data structures.

### Dependency Management & Optimization
**Decision: Workspace-Level Dependency Management & Hybrid Profiles**
- **Versioning**: Centralized versions in `[workspace.dependencies]` for consistency.
- **Build Optimization**: Standard profiles for local development; aggressive LTO and `codegen-units = 1` for production/testing builds.

## Data Architecture & Hardware Interface

### Hardware Interface
**Decision: High-Level Bindings (`ffmpeg-next`)**
- Uses established Rust bindings for FFmpeg to handle complex codecs and sync, with a contingency plan to move to low-level V4L2 FFI if latency targets are missed.

### Configuration Strategy
**Decision: Standard Text-Based (YAML)**
- Human-readable configuration stored in `~/.config/` for easy manual editing.

### State Management
**Decision: Lock-Free Channels**
- Uses channels to pass commands and state changes, ensuring the "Hot Path" remains non-blocking.

## Authentication & Security

### Identity & Access
**Decision: Standard User Permissions**
- Relies on standard Linux user/group (e.g., `video`) permissions for hardware access.

### Configuration Integrity
**Decision: Strict Schema Validation**
- Uses `serde` to validate configuration structure and value bounds during startup.

## API & Communication

### IPC Pattern
**Decision: Unix Domain Sockets (UDS)**
- High-performance, bi-directional communication between CLI and daemon.

### Protocol & Command Pattern
**Decision: Structured Messaging (JSON/Bincode)**
- Typed, extensible messages for commands and responses.

### Error Reporting
**Decision: Standardized Error Codes**
- Lightweight numeric/enum codes for fast programmatic response in the CLI.

## Frontend/UI Architecture

### Windowing & Rendering
**Decision: winit + wgpu**
- Uses winit for native window creation with built-in wgpu surface support.
- wgpu for GPU-accelerated video rendering (validated by spike 6.0).
- egui + egui-wgpu for lightweight overlay rendering (feed flash, error overlay).
- Rationale: GTK4 proved incompatible with wgpu surface creation in this environment. winit provides first-class wgpu integration, simpler API, and was validated by the spike (6.0).

### Interaction Model
**Decision: Immediate Mode Overlay (egui)**
- High-speed, frame-accurate visual feedback overlaid on the video stream via egui + egui-wgpu.

### Visual Presence
**Decision: Contextual UI**
- Minimalist interface that only manifests when requested or during critical events (e.g., errors).

## Infrastructure & Deployment

### Packaging Strategy
**Decision: Container-Native Build (Podman)**
- Uses Podman to create reproducible, hermetic build environments.

### CI/CD & Testing
**Decision: Local Task Automation with Containerized Testing**
- Automated, reproducible testing inside Podman containers.
- Performance validation using high-resolution percentile reporting (P95, P99, P99.9).

### Deployment Workflow
**Decision: Manual Release Process**
- Human-verified releases to ensure quality and hardware compatibility.

### Monitoring & Observability
**Decision: Dedicated Telemetry File/Socket**
- High-frequency performance metrics (latency, throughput) written to a dedicated file/socket for real-time inspection.

## Lifecycle & Maintenance

### Versioning Strategy
**Decision: Calendar Versioning (CalVer)**
- Provides intuitive context regarding the software's freshness.

### Release Workflow
**Decision: Manual Release Process**
- Human oversight for every release to ensure stability and accuracy.

### Maintenance Model
**Decision: "Best Effort" / Community Driven**
- Focuses on core stability, with updates provided as time permits based on community/hardware needs.

### Security Patching
**Decision: Hybrid Security (Proactive Auditing + Reactive Patching)**
- Uses `cargo audit` for proactive detection, supplemented by reactive patching for reported vulnerabilities.
