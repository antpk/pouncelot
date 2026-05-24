# Story 11.5: Add CI Testing Pipeline — cargo test + clippy + fmt

## Story
**ID:** 11.5
**Key:** 11-5-add-ci-testing-pipeline
**Title:** Add CI testing pipeline for cargo test, clippy, and fmt on every PR
**Status:** backlog
**Priority:** P1 — Required for production baseline (regression protection)
**Estimated Effort:** Low (2–3h)
**Dependencies:** None

## Acceptance Criteria
- [ ] New `.github/workflows/ci.yml` runs on every push to `main` and every PR targeting `main`
- [ ] CI job `test-and-lint` runs three checks in sequence:
  1. `cargo fmt --check` — verify code is formatted
  2. `cargo clippy --all-targets --all-features -- -D warnings` — lint with strict settings
  3. `cargo test --all` — run all unit and integration tests
- [ ] CI passes in containerized environment (using the existing Podman build image or a lightweight GitHub Actions Rust runner)
- [ ] Failed checks block PR merging (required status check on PRs to main)
- [ ] Output is human-readable: show full cargo output, not just pass/fail

## Description
The current CI pipeline (`.github/workflows/build.yml`) only builds the AppImage. There are no automated tests running in CI — every code change needs a developer with capture cards and a GPU to verify locally. This is a significant regression risk.

This story adds a dedicated CI testing workflow that runs `cargo test`, `cargo clippy`, and `cargo fmt --check` on every PR and push to main. Since the containerized build uses Xvfb for headless GUI testing, the CI job needs similar setup.

### Key Questions for Refinement
- **Should CI use Podman or just a standard Rust container image?** The Makefile uses Podman with named volumes for cargo cache. GitHub Actions doesn't natively support Podman, so we have two options:
  - Option A: Use `actions/setup-rust@v4` directly (no containers) — simpler, faster, but doesn't match the dev/test environment exactly. Missing system deps like FFmpeg libs.
  - Option B: Use a pre-built container image via `nick-fields/retry` or `mambaorg/podman-setup`. More complex but matches dev environment.
  - **Recommendation**: Start with Option A (direct Rust toolchain) — the test code in `core_pipeline/src/` doesn't need real V4L2 hardware. Unit tests for telemetry, benchmark, buffer pool all work without containers. Integration tests that need hardware can be tagged `#[ignore]` or run on a separate self-hosted runner.
- **Should clippy warnings be treated as errors (`-D warnings`)?** Yes — the PRD emphasizes code quality and "zero-trivial" philosophy. Strict clippy prevents technical debt accumulation.

### Implementation Guidance

#### Option A (Recommended): Direct Rust Toolchain in GitHub Actions

Create `.github/workflows/ci.yml`:

```yaml
name: CI — Test, Clippy, Fmt

on:
  push:
    branches: [main]
  pull_request:
    branches: [main]

jobs:
  test-and-lint:
    name: Test & Lint
    runs-on: ubuntu-latest
    steps:
      - name: Checkout repository
        uses: actions/checkout@v4

      - name: Install system dependencies
        run: |
          sudo apt-get update
          sudo apt-get install -y libssl-dev pkg-config xvfb \
            libavcodec-dev libavformat-dev libavutil-dev \
            libswscale-dev libv4l-dev libwayland-dev libx11-dev

      - name: Set up Rust toolchain
        uses: actions/setup-rust@v4
        with:
          cache: true
          rust-version: stable

      - name: Check formatting
        run: cargo fmt --check

      - name: Run clippy (deny warnings)
        run: cargo clippy --all-targets --all-features -- -D warnings

      - name: Run tests (headless via Xvfb)
        run: |
          Xvfb :99 -screen 0 1024x768x24 &
          sleep 1
          DISPLAY=:99 cargo test --all -- --test-threads=1

      - name: Run tests with telemetry feature
        if: runner.debug == null  # skip in debug mode to save time
        run: |
          Xvfb :99 -screen 0 1024x768x24 &
          sleep 1
          DISPLAY=:99 cargo test --all --features telemetry -- --test-threads=1
```

#### Option B (if container parity is required): Container-based CI

```yaml
name: CI — Test & Lint (Container)

on:
  push:
    branches: [main]
  pull_request:
    branches: [main]

jobs:
  test-and-lint:
    name: Test & Lint
    runs-on: ubuntu-latest
    steps:
      - name: Checkout repository
        uses: actions/checkout@v4

      - name: Set up Docker Buildx
        uses: docker/setup-buildx-action@v3

      - name: Build container image
        run: docker build -t project-x-test .

      - name: Run fmt check
        run: |
          docker run --rm -v $(pwd):/app:Z \
            project-x-test bash -c "cd /app && cargo fmt --check"

      - name: Run clippy
        run: |
          docker run --rm -v $(pwd):/app:Z \
            project-x-test bash -c "cd /app && cargo clippy --all-targets --all-features -- -D warnings"

      - name: Run tests
        run: |
          docker run --rm -v $(pwd):/app:Z \
            project-x-test bash -c "Xvfb :99 -screen 0 1024x768x24 & sleep 1 && DISPLAY=:99 cargo test --all -- --test-threads=1"
```

#### Making Tests Work Without Hardware

Some existing tests (or future integration tests) may try to access `/dev/video*`. Make these conditional:

```rust
#[cfg(not(feature = "ci-test"))]
#[test]
fn test_real_capture() { ... }  // skip in CI unless real hardware present

#[test]
fn test_mock_capture() { ... }   // always runs
```

Or check for device existence at test time:

```rust
#[test]
fn test_v4l2_discovery() {
    if !Path::new("/dev/video0").exists() {
        println!("Skipping — no V4L2 devices in CI environment");
        return;
    }
    // ... actual test logic
}
```

### Files to Touch
- `.github/workflows/ci.yml` — **NEW** — CI testing workflow (primary deliverable)
- Potentially: `Makefile` — Add `make ci-local` target for local pre-PR checks (convenience)
- Potentially: Tests that access `/dev/video*` — add `#[ignore]` or existence guards

### What NOT to do
- Don't modify `.github/workflows/build.yml` — it handles AppImage building, separate concern
- Don't add hardware-dependent tests to the main CI — they'll flake. Use `#[ignore]` tags for manual test runs.
- Don't add coverage reporting yet — that's a future story once CI is stable.

### Known Context
- The project already has `.github/workflows/build.yml` for AppImage builds.
- The Makefile has `test`, `check`, and `dev-test` targets — they use Podman containers with Xvfb.
- Unit tests in `core_pipeline/src/telemetry.rs`, `benchmark.rs`, `buffer_pool.rs`, etc. don't need hardware.
- Integration tests (if any exist) in windowing may need Xvfb even without capture cards.
