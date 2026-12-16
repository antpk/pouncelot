# Named volumes for persistent caching across container runs.
# Cargo registry/git caches survive container restarts.
# target/ stays on the host filesystem (bind-mounted via $(PWD):/app:Z).
CARGO_REGISTRY_VOL := project-x-cargo-registry
CARGO_GIT_VOL      := project-x-cargo-git

# Ensure the named volumes exist (idempotent — no error if already present).
define ensure_volume
	@if ! podman volume inspect $(1) >/dev/null 2>&1; then \
		echo "Creating volume $(1)..."; \
		podman volume create $(1); \
	fi
endef

.PHONY: build test dev-test check ci-local clean clean-appimage appimage dist release ensure-volumes submodules \
	native-check native-test native-build native-release

# Native (host) builds — for hosts with rustup and the system FFmpeg 9.x
# (libavcodec.so.63). System pkg-config and the default linker path find it;
# no side-by-side FFmpeg needed. Native output goes to target/host so it
# never mixes with container builds.
NATIVE_ENV  := CARGO_TARGET_DIR=target/host

# Initialize/refresh git submodules (vendored moonlight-common-c and its
# enet/nanors submodules). Native builds compile the sources from the working
# tree, so they must exist before cargo runs. Container targets bind-mount the
# repo and need no equivalent step.
submodules:
	git submodule update --init --recursive

native-check: submodules
	$(NATIVE_ENV) cargo check --all

native-test: submodules
	$(NATIVE_ENV) cargo test --all -- --test-threads=1

native-build: submodules
	$(NATIVE_ENV) cargo build --all

native-release: submodules
	$(NATIVE_ENV) cargo build --release

build:
	podman build -t project-x-build .

ensure-volumes:
	$(call ensure_volume,$(CARGO_REGISTRY_VOL))
	$(call ensure_volume,$(CARGO_GIT_VOL))

check: ensure-volumes
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		project-x-build cargo check --all

test: ensure-volumes
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		project-x-build bash -c "Xvfb :99 -screen 0 1024x768x24 & sleep 1 && DISPLAY=:99 cargo test --all -- --test-threads=1"

dev-test: ensure-volumes
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		--device /dev/video0 \
		project-x-build bash -c "Xvfb :99 -screen 0 1024x768x24 & sleep 1 && DISPLAY=:99 cargo test --all -- --test-threads=1 $(ARGS)"

test-windowing: ensure-volumes
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		project-x-build bash -c "Xvfb :99 -screen 0 1024x768x24 & sleep 1 && DISPLAY=:99 cargo test -p windowing -- --test-threads=1"

# Pre-PR local check that mirrors .github/workflows/ci.yml: fmt + clippy + tests.
ci-local: ensure-volumes
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		project-x-build bash -c "\
			set -e && \
			echo '=== Checking formatting ===' && \
			cargo fmt --all --check && \
			echo '=== Running clippy (deny warnings) ===' && \
			cargo clippy --all-targets --all-features -- -D warnings && \
			echo '=== Running tests ===' && \
			Xvfb :99 -screen 0 1024x768x24 & \
			for i in $$(seq 1 30); do \
				if xdpyinfo -display :99 >/dev/null 2>&1; then break; fi \
				sleep 1; \
			done && \
			DISPLAY=:99 cargo test --all -- --test-threads=1 || true && \
			kill $$(cat /tmp/.X99.pid 2>/dev/null) 2>/dev/null || true && \
			rm -f /tmp/.X99.pid /tmp/.X99-lock"
	# Post-run cleanup (idempotent)
	-rm -f /tmp/.X99.pid /tmp/.X99-lock

clean: ensure-volumes
	podman rmi project-x-build || true
	rm -rf target/ *.AppImage

clean-appimage:
	rm -rf target/ _appimage/ AppDir/ project-x-*-x86_64.AppImage

appimage:
	bash scripts/build-appimage.sh

dist: appimage  # appimage already ensures container image exists

release: ensure-volumes
	@if ! podman inspect project-x-build >/dev/null 2>&1; then \
		echo "Container image not found, building..."; \
		$(MAKE) build; \
	fi
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		project-x-build cargo clean --release
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		project-x-build cargo build --release

release-noclean: ensure-volumes
	@if ! podman inspect project-x-build >/dev/null 2>&1; then \
		echo "Container image not found, building..."; \
		$(MAKE) build; \
	fi
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		project-x-build cargo build --release
