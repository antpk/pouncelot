---
stepsCompleted: ['Step 1: Workflow Initialization', 'Step 2: Project Discovery', 'Step 2b: Product Vision Discovery', 'Step 2c: Executive Summary Generation', 'Step 4: User Journey Mapping', 'Step 5: Domain-Specific Requirements', 'Step 6: Innovation Discovery', 'Step 7: Project-Type Deep Dive', 'Step 8: Scoping', 'Step 9: Functional Requirements Synthesis']
inputDocuments: ['/home/user/test2/_bmad-output/product_brief_capture_utility.md']
workflowType: 'prd'
---


# Product Requirements Document - Project X

**Author:** Ant
**Date:** Fri Apr 10 2026

## Executive Summary

This project delivers a high-performance Linux utility designed to eliminate the friction and latency inherent in traditional broadcast software (like OBS) for power users monitoring external systems via capture cards. The tool solves the "friction tax" of manual system switching and heavy UI overhead, enabling rapid-fire navigation across super-ultrawide monitor real estate.

### What Makes This Special

The differentiator is a combination of **sub-15ms latency** and **near-zero interaction cost**. Unlike general-purpose software, this utility provides a decorationless, minimal interface with direct-access shortcuts (`[0-9]`, cycling commands, and mouse triggers) that turn minute-long context switches into second-long transitions. It prioritizes immediate availability and hardware efficiency over feature bloat.

## Project Classification

- **Project Type:** Specialized Linux Desktop Utility
- **Domain:** Hardware Monitoring / Technical Professional Tools
- **Complexity:** High (Low-latency video pipeline & V4L2 integration)
- **Project Context:** Greenfield

## User Journeys

### The Morning Startup (The "Frictionless Start" Journey)
**Persona:** The Hardware Specialist
**Scenario:** A fresh start to the workday.
**Journey:** The user launches the utility. Instead of the heavy, multi-step process required by OBS, the application initializes and immediately snaps a decorationless window to the pre-configured coordinates on the super-ultrawide display. The user is visually oriented and ready to monitor within 10 seconds, avoiding the "menu fatigue" of traditional software.
**Emotional Arc:** From potential frustration (manual setup) to immediate readiness.

### The Rapid Pivot (The "High-Pressure Switch" Journey)
**Persona:** The Hardware Specialist
**Scenario:** Monitoring multiple live systems under time pressure.
**Journey:** While watching System A, a critical event occurs on System B. The user hits a single numeric key `[2]`. The video pipeline switches the feed near-instantaneously (<15ms latency). There is no UI clutter to navigate; the transition is purely functional and immediate.
**Emotional Arc:** From focused monitoring to rapid, confident intervention.

### The Troubleshooting/Edge Case (The "Recovery" Journey)
**Persona:** The Hardware Specialist
**Scenario:** A hardware disconnect or device path change.
**Journey:** A capture card momentarily loses connection. The user needs to verify the hardware state. They quickly check the logs or use the configuration mode to ensure the device path is still valid, rather than digging through deep software settings menus.
**Emotional Arc:** From uncertainty/interruption to rapid diagnostic clarity.

### Journey Requirements Summary
* **Automated Window Management:** Capability to snap to specific X/Y coordinates and resolutions on startup.
* **Low-Latency Input Mapping:** Implementation of direct-access numeric keys and mouse-click cycling.
* **High-Performance Pipeline:** Sub-15ms switching capability between V4L2 device paths.
* **Minimalist UI Framework:** A decorationless, non-intrusive windowing system.

## Domain-Specific Requirements

### Technical Constraints
* **Latency Thresholds:** 
    * **Hard Failure:** Any latency exceeding 100ms is a critical failure.
    * **Evaluation Zone:** Latency between 50ms and 100ms must be flagged for performance optimization.
* **Display Protocol Support:** Primary focus on **Wayland** compatibility to ensure stable decorationless window behavior, with lightweight support for X11 if complexity remains low.
* **Resource Management:** Leverage hardware offloading capabilities to minimize CPU/GPU impact on host productivity tasks.

### Reliability & Risk Mitigations
* **Hot-Plugging Resilience:** The system must detect device disconnection/reconnection. Implementing device identification via persistent names (e.g., symlinks in `/dev/v4l/by-id/`) is a priority to prevent path-shift failures.
* **Audio Synchronization Strategy:** Implement a proactive audio-sync management strategy (e.g., periodic drift detection and buffer adjustment) to avoid the sync issues common in general-purpose software.
* **Configuration Portability (The "Recovery" Requirement):** All device mappings, window coordinates, and shortcut configurations must be stored in a human-readable, easily portable format to allow for near-instant recovery after a system reset.

### Integration Requirements
* **V4L2 & FFmpeg:** Deep integration with Linux Video4Linux2 for direct device access and high-performance stream processing.

## Innovation & Novel Patterns

### Detected Innovation Areas

### First Principles: The "Hardware-Linked Interface Layer"
Rather than a traditional software suite, the product is reimagined as a high-speed bridge between physical input and display output. This moves the paradigm from "software management" to "direct hardware presentation."

### Key Paradigms
* **Zero-Logic UI:** Eliminating interactive menu navigation in favor of interrupt-driven state changes (key/mouse $\rightarrow$ immediate visual shift).
* **Configuration as State:** Moving away from interactive setup towards a portable, static definition of system state to ensure instant recovery and zero configuration fatigue.
* **Direct Pipeline Presentation:** Shifting the technical focus from "video processing" to "zero-overhead presentation" to meet sub-15ms targets.

### Validation Approach
* **Latency Benchmarking:** Direct measurement of input-to-photon latency to validate the "Zero-Logic" UI.
* **Recovery Testing:** Automated validation of configuration portability by simulating system resets and measuring time-to-operational-state.

## Desktop App Specific Requirements

### Project-Type Overview
The project is a specialized Linux desktop utility designed for low-latency hardware monitoring. It prioritage minimal system footprint and high-speed execution over complex GUI interactions.

### Technical Architecture Considerations
* **Platform Support:** Primary focus on Wayland for stable, decorationless windowing; lightweight X11 support as a secondary consideration.
* **Deployment & Updates:** Managed via standard Linux workflows (pip/git) for the MVP phase; no internal auto-update mechanism required initially.
* **Configuration Management:** Configuration is stored as a portable, human-readable file within the standard Linux user directory (e.g., `~/.config/project-x/`).

### Implementation Considerations
* **Minimalist Integration:** Avoidance of heavy desktop environment dependencies; focus on direct V4L2 and FFmpeg integration to maintain the sub-15ms latency target.
* **Lifecycle Management:** The application is primarily a foreground process, with system tray/daemon functionality deferred to post-MVP phases.

## Project Scoping & Phased Development

### MVP Strategy & Philosophy

**MVP Approach:** Problem-Solving MVP focused on replacing the high-friction OBS workflow with a low-latency, "Zero-Logic" interface.
**Resource Requirements:** Solo developer/small team focusing on high-performance C/Python integration and V4L2 stability.

### MVP Feature Set (Phase 1)

**Core User Journeys Supported:**
* The Morning Startup (Frictionless Start)
* The Rapid Pivot (High-Pressure Switch)
* The Troubleshooting/Edge Case (Recovery/Reconnection)

**Must-Have Capabilities:**
* Sub-15ms video switching via direct hardware access.
* Automatic window snapping to predefined coordinates on startup.
* Direct-access numeric and mouse-click navigation.
* Externalized, portable configuration via YAML/JSON for rapid, reliable deployment.
* Robust handling of V4L2 device paths and hot-plugging.

### Post-MVP Features

**Phase 2 (Growth):**
* Interactive Configuration Mode (GUI for mapping/previewing).
* Expanded device management and human-readable config editing.
* System tray/daemon integration for background monitoring.

**Phase 3 (Expansion):**
* Advanced automation and intelligent device discovery.
* Multi-monitor orchestration and complex layout profiles.

### Risk Mitigation Strategy

**Technical Risks:** 
* **Latency/Sync:** Mitigated by prioritizing a direct V4L2/FFmpeg pipeline over general-purpose frameworks and implementing proactive audio-sync management.
* **Wayland/X11 Compatibility:** Addressed through targeted desktop protocol research and support for both environments.

**Market Risks:** 
* **Utility Adoption:** Mitigated by focusing on a highly specific, high-pain niche (super-ultrawide hardware monitoring) rather than a general broadcast tool.

**Resource Risks:** 
* **Scope Creep:** Controlled by strictly defining the MVP as a "hardcoded config" tool and deferring all complex UI/management features to Phase 2.

## Functional Requirements

### Input & Navigation
* **FR1:** The User can switch between multiple configured video feeds using direct numeric key presses `[0-9]`.
* **FR2:** The User can cycle through available video feeds sequentially (forward and backward) using keyboard or mouse input.
* **FR3:** The User can trigger a system exit via a timed double-tap of the `q` key.

### Display & Window Management
* **FR4:** The System can automatically position the capture window to user-defined X/Y coordinates upon startup.
* **FR5:** The System can automatically set the capture window to a user-defined resolution upon startup.
* **FR6:** The System can present a "decorationless" window (no title bars, borders, or window decorations).

### Device & Feed Management
* **FR7:** The System can identify and maintain connections to video capture devices using persistent hardware identifiers.
* **FR8:** The System can detect when a capture device is connected or disconnected (hot-plugging) and react accordingly.
* **FR9:** The System can map human-readable names to specific hardware device paths.

### Configuration & State
* **FR10:** The System can read all operational parameters (device paths, coordinates, shortcuts) from a portable configuration file.
* **FR11:** The System can maintain the state of the current active feed across restarts.

### Audio Management
* **FR12:** The System can provide synchronized audio playback for the active video feed.
* **FR14:** The System can provide real-time telemetry (via stdout or a dedicated telemetry file) reporting current input-to-photon latency and device health for diagnostic purposes.


## Non-Functional Requirements

### Performance
* **Latency (Input-to-Photon):** The total delay from a user input (key/mouse) to the updated video frame appearing on screen must be $\le$ 15ms.
* **Latency Thresholds:** Any measured latency exceeding 100ms must trigger a system warning or diagnostic log.
* **Resource Efficiency:** The utility must utilize hardware-accelerated video decoding/encoding to ensure CPU utilization remains low enough to prevent interference with host system tasks.

### Reliability & Maintainability
* **Device Persistence:** The system must support device identification via stable, non-volatile paths (e.g., `/dev/v4l/by-id/`) to ensure stability across reboots and hot-plugs.
* **Audio-Video Synchronization:** The system must implement a drift-detection mechanism to maintain audio-video sync within $\pm$ 10ms of error margin.
* **Configuration Portability:** All operational settings must be stored in a standardized, human-readable format (YAML/JSON) within the user's home directory to allow for instant recovery and manual editing.
