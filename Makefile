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

.PHONY: build test dev-test check clean clean-appimage appimage dist release ensure-volumes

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
