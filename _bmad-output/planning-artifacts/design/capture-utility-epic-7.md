# Epic 7: Distributable Build Pipeline

## Summary
Create a build pipeline that produces an AppImage executable distributable to other machines without requiring Rust, GTK dev headers, or FFmpeg dev libraries to be installed.

## Success Criteria
- `make appimage` produces `project-x-x86_64.AppImage`
- AppImage runs on target Linux machine without any build tools or dev libraries
- AppImage version matches Cargo.toml version
- CI builds AppImage on push to main and uploads as release artifact

## Stories
- **7.1** — AppImage Build Target
- **7.2** — Release CI

## Dependencies
- Requires: Epic 6 (application must be runnable before it can be packaged)
- Dockerfile already installs GTK4 and FFmpeg dev libs (needed for build, not for runtime)

## Risk Log
| Risk | Level | Mitigation |
|------|-------|------------|
| GTK4/FFmpeg runtime .so dependencies may differ across distros | High | AppImage bundles all .so files, self-contained |
| AppImage requires FUSE on some distros | Low | Use `linuxdeploy` with AppImageHub fallback |
| wgpu may need Vulkan runtime on target | Medium | Bundle `vulkan-loader` and driver .so files |
