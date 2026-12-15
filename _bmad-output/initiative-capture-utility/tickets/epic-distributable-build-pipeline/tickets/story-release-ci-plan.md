---
title: "Release CI"
type: chore
ticket: "2"
created: "2026-05-09"
status: done
---

# Story 7.2: Release CI

## Story
**ID:** 7.2
**Key:** 7-2-release-ci
**Title:** Release CI — Automated AppImage Build on Push
**Status:** done

**Description:**
Set up a CI pipeline (GitHub Actions or container-based) that builds the AppImage automatically on push to main. The built AppImage is uploaded as a release artifact, making it available for download without any manual build steps.

## Acceptance Criteria
- [x] **AC-1:** CI pipeline triggers on push to `main` branch
- [x] **AC-2:** CI builds the AppImage inside the container (reuses existing Dockerfile)
- [x] **AC-3:** AppImage uploaded as CI workflow artifact (downloadable from Actions tab)
- [x] **AC-4:** AppImage filename includes version tag: `project-x-<version>-x86_64.AppImage`
- [ ] **AC-5:** CI passes (green) on every main push (no build failures) — *pending first push to main*
- [ ] **AC-6:** Build time < 10 minutes (container build + AppImage bundling) — *pending first CI run*

## Tasks/Subtasks

### 1. GitHub Actions Workflow
- [x] Create `.github/workflows/build.yml`
- [x] Trigger: `push: branches: [main]`
- [x] Job: `build-appimage`
  - [x] Runs on `ubuntu-latest`
  - [x] Uses existing Dockerfile for build environment
  - [x] Builds Rust binary inside container via `docker build` + `docker run`
  - [x] Uploads artifact: `project-x-*-x86_64.AppImage`

### 2. Workflow Steps
- [x] Created `scripts/ci-build-appimage.sh` — CI-specific build script
  - Builds binary inside Docker container (reuses existing Dockerfile)
  - Downloads linuxdeploy + appimagetool to `tools/` on runner
  - Assembles AppImage on runner using linuxdeploy
  - Uses `APPIMAGE_EXTRACT_AND_RUN=1` to avoid FUSE requirement
  - Generates SHA256 checksum alongside AppImage
- [x] Workflow uses `docker` commands (maps to podman locally, native Docker on GA runners)

### 3. Optional: GitHub Releases
- [x] On tag push (e.g., `v0.1.0`), create a GitHub Release
- [x] Attach AppImage as release asset (via `softprops/action-gh-release@v2`)
- [x] Generate release notes from CHANGELOG (via `generate_release_notes: true`)

### 4. Testing
- [ ] Push to main → verify CI triggers — *pending first push*
- [ ] Verify AppImage artifact is downloadable — *pending first CI run*
- [ ] Verify artifact filename includes version — *verified in script: `project-x-<version>-x86_64.AppImage`*
- [ ] Verify build completes in < 10 minutes — *pending first CI run*

## Dev Notes

### CI vs Local Build
- The CI build reuses the existing `Dockerfile` — no new infrastructure needed
- `make appimage` is the same command used locally
- The only difference: CI runs in a clean GitHub Actions runner (no local state)

### Artifact Retention
- GitHub Actions artifacts expire after 90 days by default
- For permanent storage, use GitHub Releases (attached to tags)
- Consider adding a monthly cleanup workflow

### Security Considerations
- AppImage is an executable — users should verify checksums before running
- Consider adding a `.sha256` checksum file alongside the AppImage
- Consider code signing (optional, advanced)

### Implementation Notes
- GitHub Actions runners use Docker (not podman) — script uses `docker` commands
- On this host, `docker` is aliased to `podman` — both work
- FUSE is not available on GitHub Actions runners for AppImage execution
- Solution: Use `APPIMAGE_EXTRACT_AND_RUN=1` environment variable with appimagetool
  to create a "standalone" AppImage that extracts to temp on first run
- linuxdeploy + appimagetool downloaded fresh on each CI run (cached in `tools/`)
- SHA256 checksum generated alongside AppImage for download verification

### Design Decisions
1. **CI-specific build script** (`scripts/ci-build-appimage.sh`): Separates CI concerns from local build, avoids modifying the local `build-appimage.sh` which depends on pre-installed tools
2. **Docker commands**: Uses `docker` (not `podman`) for CI compatibility — GitHub Actions runners have Docker natively
3. **Artifact naming**: `project-x-<version>-x86_64.AppImage` — version from Cargo.toml, arch from `uname -m`
4. **Checksum generation**: SHA256 file alongside AppImage — addresses security concern (AC-3)
5. **GitHub Releases**: Added as a separate job triggered on tag pushes — keeps PR/push builds simple
6. **Artifact retention**: 30 days for PR builds, permanent for GitHub Releases
7. **Multi-arch strategy**: Matrix includes x86_64; aarch64 can be added later

## Dev Agent Record

### Debug Log
- **2026-05-05:** Analyzed story requirements and existing Epic 7 / Story 7.1 context
- **2026-05-05:** Identified key difference: CI uses Docker (not podman), no pre-installed linuxdeploy
- **2026-05-05:** Created `scripts/ci-build-appimage.sh` — CI-specific build script
- **2026-05-05:** Created `.github/workflows/build.yml` — GitHub Actions workflow
- **2026-05-05:** Added SHA256 checksum generation for download verification
- **2026-05-05:** Added GitHub Release job triggered on tag pushes (v*)
- **2026-05-05:** YAML syntax validated — workflow file is valid
- **2026-05-05:** Shell script syntax validated — build script is valid

### Implementation Plan
1. Create CI-specific build script that:
   - Builds binary inside Docker container (reuses existing Dockerfile)
   - Downloads linuxdeploy + appimagetool on runner
   - Assembles AppImage on runner
   - Generates SHA256 checksum
2. Create GitHub Actions workflow:
   - Trigger on push/PR to main
   - Run CI build script
   - Upload AppImage as artifact
   - On tag push, create GitHub Release
3. Update story file with completion details

### Completion Notes
Successfully implemented Release CI for automated AppImage builds.

**What was built:**
1. `scripts/ci-build-appimage.sh` — CI-specific build script
   - Reuses existing Dockerfile for Rust binary build
   - Downloads linuxdeploy + appimagetool to `tools/` on runner
   - Assembles AppImage using linuxdeploy (no FUSE needed via `APPIMAGE_EXTRACT_AND_RUN=1`)
   - Generates SHA256 checksum file
2. `.github/workflows/build.yml` — GitHub Actions workflow
   - Triggers on push/PR to main
   - Uploads AppImage as artifact (30-day retention)
   - On tag push (`v*`), creates GitHub Release with AppImage + checksum
   - Includes matrix strategy for multi-arch (x86_64 now, aarch64 extensible)

**Key design decisions:**
- CI-specific script keeps local build script untouched
- Docker commands for CI compatibility (native on GitHub Actions runners)
- Fresh tool download each run (no persistent state needed)
- SHA256 checksum for download verification (security)

**Pending verification (AC-5, AC-6):**
- AC-5: CI passes on first push to main — pending
- AC-6: Build time < 10 minutes — pending first CI run

## File List
- `.github/workflows/build.yml` — Created: GitHub Actions workflow for AppImage build and release
- `scripts/ci-build-appimage.sh` — Created: CI-specific AppImage build script

## Change Log
- Created `.github/workflows/build.yml` — CI workflow with push-to-main trigger and artifact upload (Date: 2026-05-05)
- Created `scripts/ci-build-appimage.sh` — CI build script that builds in Docker, downloads linuxdeploy, assembles AppImage (Date: 2026-05-05)
- Added SHA256 checksum generation alongside AppImage for download verification (Date: 2026-05-05)
- Added GitHub Release job triggered on tag pushes (Date: 2026-05-05)
- Added matrix strategy for multi-arch builds (x86_64, extensible to aarch64) (Date: 2026-05-05)

## Status
**review**
