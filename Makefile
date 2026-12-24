# Named volumes for persistent caching across container runs.
# Cargo registry/git caches survive container restarts.
# target/ stays on the host filesystem (bind-mounted via $(PWD):/app:Z).
CARGO_REGISTRY_VOL := pouncelot-cargo-registry
CARGO_GIT_VOL      := pouncelot-cargo-git

# Ensure the named volumes exist (idempotent — no error if already present).
define ensure_volume
	@if ! podman volume inspect $(1) >/dev/null 2>&1; then \
		echo "Creating volume $(1)..."; \
		podman volume create $(1); \
	fi
endef

.PHONY: windows-zip build test dev-test check ci-local clean clean-appimage appimage dist release ensure-volumes submodules \
	native-check native-test native-build native-release check-windows check-macos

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

# Other systems, checked from Linux without installing system packages; needs
# `rustup target add` for the targets named here. check-windows compiles and
# links every program, tests included; the first run downloads about 250 MB of
# libraries (scripts/fetch-windows-libs.sh). check-macos covers only the
# crates without C libraries: the others need Apple's SDK.
check-windows: submodules
	CARGO_TARGET_DIR=target/windows CARGO_PROFILE_DEV_DEBUG=0 \
		scripts/cargo-windows.sh test --locked --workspace --no-run

check-macos:
	for target in x86_64-apple-darwin aarch64-apple-darwin; do \
		CARGO_TARGET_DIR=target/macos cargo check --locked --target $$target \
			-p pouncelot-config -p remote_input -p input_forwarder -p device_manager || exit 1; \
	done

build:
	podman build -t pouncelot-build .

ensure-volumes:
	$(call ensure_volume,$(CARGO_REGISTRY_VOL))
	$(call ensure_volume,$(CARGO_GIT_VOL))

check: ensure-volumes
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		pouncelot-build cargo check --all

test: ensure-volumes
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		pouncelot-build bash -c "Xvfb :99 -screen 0 1024x768x24 & sleep 1 && DISPLAY=:99 cargo test --all -- --test-threads=1"

dev-test: ensure-volumes
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		--device /dev/video0 \
		pouncelot-build bash -c "Xvfb :99 -screen 0 1024x768x24 & sleep 1 && DISPLAY=:99 cargo test --all -- --test-threads=1 $(ARGS)"

test-windowing: ensure-volumes
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		pouncelot-build bash -c "Xvfb :99 -screen 0 1024x768x24 & sleep 1 && DISPLAY=:99 cargo test -p windowing -- --test-threads=1"

# Pre-PR check; .github/workflows/ci.yml runs this same target. Fails on a
# clippy error or a failing test. Clippy warnings and `cargo fmt --check` are
# not gated: the code has a backlog of both. GitHub's machines (CI is set) have
# too little disk for debug info and incremental files; panics still name their
# file and line without them.
ci-local: ensure-volumes
	scripts/check-source-kinds.sh
	podman run --rm --init $(if $(CI),-e CARGO_INCREMENTAL=0 -e CARGO_PROFILE_DEV_DEBUG=0) \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		pouncelot-build bash -ec "\
			echo '=== Clippy ==='; \
			cargo clippy --locked --all-targets --all-features; \
			echo '=== Tests ==='; \
			xvfb-run -a -s '-screen 0 1024x768x24' cargo test --locked --all -- --test-threads=1"

clean: ensure-volumes
	podman rmi pouncelot-build || true
	rm -rf target/ *.AppImage

clean-appimage:
	rm -rf target/ _appimage/ AppDir/ pouncelot-*-x86_64.AppImage project-x-*-x86_64.AppImage

appimage:
	bash scripts/build-appimage.sh

# The Windows download, built on Linux.
windows-zip: submodules
	scripts/build-windows-zip.sh

dist: appimage  # appimage already ensures container image exists

release: ensure-volumes
	@if ! podman inspect pouncelot-build >/dev/null 2>&1; then \
		echo "Container image not found, building..."; \
		$(MAKE) build; \
	fi
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		pouncelot-build cargo clean --release
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		pouncelot-build cargo build --release

release-noclean: ensure-volumes
	@if ! podman inspect pouncelot-build >/dev/null 2>&1; then \
		echo "Container image not found, building..."; \
		$(MAKE) build; \
	fi
	podman run --rm \
		-v $(CARGO_REGISTRY_VOL):/usr/local/cargo/registry:Z \
		-v $(CARGO_GIT_VOL):/usr/local/cargo/git:Z \
		-v $(PWD):/app:Z \
		pouncelot-build cargo build --release
