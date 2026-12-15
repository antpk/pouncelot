---
type: design
title: "Component Strategy: Project X (Obsidian Velocity)"
created: 2026-04-11
---

# Component Strategy: Project X (Obsidian Velocity)

## Design Philosophy
All components must adhere to the **Adaptive Kinetic** model: high performance, low latency, and "Ghost UI" visibility (appearing only when needed).

## Atomic Components (Atoms)
- **The Pulse Indicator**: A color-coded (Cyan/Amber/Red) telemetry dot with a subtle glow. High-frequency update capability.
- **Kinetic Typography**: High-contrast, monospace-leaning fonts for rapid readability.
- **Status Glyphs**: Minimalist SVG icons optimized for single-pixel weight.

## Molecular Components (Molecules)
- **Ghost Sidebar**: A slide-in navigation element that uses a "blur-and-fade" entrance to minimize visual shock.
- **Telemetry Strip**: A compact, horizontal bar providing real-time V4L2 feed status and latency data.
- **Actionable Overlay**: A command-mode interface that emerges upon specific user triggers (e.g., mouse edge detection).

## Performance Constraints
- **Zero-Overhead Animations**: Use CSS transforms/opacity only; avoid layout shifts.
- **Sub-15ms Rendering**: Components must be optimized for rapid re-renders during high-speed data ingestion.
