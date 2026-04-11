# Epics & Stories - Project X

## Epic 1: Foundation & Workspace Setup
*Goal: Establish the modular Rust workspace and core development environment.*

### Story 1.1: Workspace Initialization
**Description:** Set up the Rust workspace structure as defined in the Architecture Decision Document. This includes the `core_pipeline`, `cli_interface`, `device_manager`, and `project-x-types` crates.
**Acceptance Criteria:**
- `cargo workspace` command works from the root.
- All crates are correctly linked via `[dependencies]` in the workspace root.
- Build profiles are configured for low-latency (LTO, codegen-units = 1).

### Story 1.2: Basic CI/CD & Build Pipeline
**Description:** Implement the Podman-based containerized build environment to ensure reproducible builds.
**Acceptance Criteria:**
- A `Dockerfile` or Containerfile exists.
- Running the container produces a successful build of all workspace crates.

---

## Epic 2: The High-Speed Pipeline
*Goal: Implement the core video processing engine capable of sub-15ms latency.*

### Story 2.1: V4L2/FFmpeg Integration
**Description:** Implement the low-level video capture logic using `ffmpeg-next` or direct V4L2 FFI to pull frames from a device path.
**Acceptance Criteria:**
- Frames can be successfully captured from a simulated or real `/dev/videoX` device.
- No significant frame drops during initial capture.

### Story 2.2: Zero-Copy Buffer Management
**Description:** Implement the pre-allocated buffer pool and move-semantics to prevent allocation jitter in the hot path.
**Acceptance Criteria:**
- The `core_pipeline` crate uses a fixed-size buffer pool.
- No heap allocations occur during the main video loop.

### Story 2.3: Latency Benchmarking & Telemetry (FR14)
**Description:** Implement the mechanism to measure input-to-photon latency and output it via the telemetry requirement.
**Acceptance Criteria:**
- System can report current latency (ms) via stdout or a telemetry file.
- Benchmarking tool can validate the $\le$ 15ms target.

---

## Epic 3: Hardware Management & Lifecycle
*Goal: Ensure stable operation across device changes.*

### Story 3.1: Persistent Device Mapping
**Description:** Implement logic to map human-readable names to hardware device paths using `/dev/v4l/by-id/`.
**Acceptance Criteria:**
- System can resolve a name (e.g., "Main Capture Card") to a path that survives reboots.

### Story 3.2: Hot-Plugging Resilience
**Description:** Implement the `device_manager` logic to detect when a device is connected or disconnected.
**Acceptance Criteria:**
- The system detects a disconnect event without crashing.
- The system can recover/re-bind when the device is reconnected.

---

## Epic 4: The "Zero-Logic" Interface
*Goal: Implement the minimal, high-speed user interface.*

### Story 4.1: Windowing & Decorationless Mode
**Description:** Implement the GTK4/Wayland window management to ensure a decorationless window snaps to X/Y coordinates on startup.
**Acceptance Criteria:**
- Window launches without title bars or borders.
- Window correctly positions itself at configured coordinates.

### Story 4.2: Direct-Access Navigation (FR1/FR2)
**Description:** Implement numeric key `[0-9]` switching and sequential cycling via the `cli_interface` and `core_pipeline`.
**Acceptance Criteria:**
- Pressing `[n]` switches the feed within the latency budget.
- Cycling works via keyboard/mouse.

### Story 4.3: Transient Visual Feedback (UX Spec)
**Description:** Implement the `eggui` transient overlay that flashes the Feed ID for ~200ms upon a successful switch.
**Acceptance Criteria:**
- The flash is visible but does not cause frame stutter.

### Story 4.4: Critical Error Overlay (UX Spec)
**Description:** Implement the high-visibility error state if the active device is lost.
**Acceptance Criteria:**
- A red border or "SIGNAL LOST" text appears immediately upon active device failure.
- The overlay disappears once the device is restored.

---

## Epic 5: Configuration & Portability
*Goal: Enable easy, non-hardcoded setup.*

### Story 5.1: Externalized YAML Configuration
**Description:** Implement a parser to read all operational parameters (device paths, coordinates, shortcuts) from `~/.config/project-x/config.yaml`.
**Acceptance Criteria:**
- Changing a device path in the YAML file updates the system without recompilation.
- Startup fails gracefully if the config is malformed (using `serde` validation).

### Story 5.2: State Persistence
**Description:** Ensure the current active feed ID is saved to the configuration or a state file so it persists across restarts.
**Acceptance Criteria:**
- Closing and reopening the app restores the last active feed.
