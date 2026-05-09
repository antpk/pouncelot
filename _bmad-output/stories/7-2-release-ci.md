# Story 7.2: Release CI

## Story
**ID:** 7.2
**Key:** 7-2-release-ci
**Title:** Release CI — Automated AppImage Build on Push
**Status:** pending

**Description:**
Set up a CI pipeline (GitHub Actions or container-based) that builds the AppImage automatically on push to main. The built AppImage is uploaded as a release artifact, making it available for download without any manual build steps.

## Acceptance Criteria
- [ ] **AC-1:** CI pipeline triggers on push to `main` branch
- [ ] **AC-2:** CI builds the AppImage inside the container (reuses existing Dockerfile)
- [ ] **AC-3:** AppImage uploaded as CI workflow artifact (downloadable from Actions tab)
- [ ] **AC-4:** AppImage filename includes version tag: `project-x-<version>-x86_64.AppImage`
- [ ] **AC-5:** CI passes (green) on every main push (no build failures)
- [ ] **AC-6:** Build time < 10 minutes (container build + AppImage bundling)

## Tasks/Subtasks

### 1. GitHub Actions Workflow
- [ ] Create `.github/workflows/build.yml`
- [ ] Trigger: `push: branches: [main]`
- [ ] Job: `build-appimage`
  - Runs on `ubuntu-latest`
  - Uses existing Dockerfile for build environment
  - Runs `make appimage`
  - Uploads artifact: `project-x-x86_64.AppImage`

### 2. Workflow Steps
```yaml
name: Build AppImage
on:
  push:
    branches: [main]

jobs:
  build:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - name: Build AppImage
        run: |
          podman build -t project-x-build .
          podman run --rm -v $(PWD):/app:Z project-x-build bash -c "make appimage"
      - name: Upload artifact
        uses: actions/upload-artifact@v4
        with:
          name: project-x-appimage
          path: project-x-x86_64.AppImage
```

### 3. Optional: GitHub Releases
- [ ] On tag push (e.g., `v0.1.0`), create a GitHub Release
- [ ] Attach AppImage as release asset
- [ ] Generate release notes from CHANGELOG (if exists)

### 4. Testing
- [ ] Push to main → verify CI triggers
- [ ] Verify AppImage artifact is downloadable
- [ ] Verify artifact filename includes version
- [ ] Verify build completes in < 10 minutes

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
