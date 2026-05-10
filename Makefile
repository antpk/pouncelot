.PHONY: build test dev-test check clean clean-appimage appimage dist

build:
	podman build -t project-x-build .

check:
	podman run --rm -v $(PWD):/app:Z project-x-build cargo check --all

test:
	podman run --rm -v $(PWD):/app:Z project-x-build bash -c "Xvfb :99 -screen 0 1024x768x24 & sleep 1 && DISPLAY=:99 cargo test --all -- --test-threads=1"

dev-test:
	podman run --rm -v $(PWD):/app:Z --device /dev/video0 project-x-build bash -c "Xvfb :99 -screen 0 1024x768x24 & sleep 1 && DISPLAY=:99 cargo test --all -- --test-threads=1 $(ARGS)"

test-windowing:
	podman run --rm -v $(PWD):/app:Z project-x-build bash -c "Xvfb :99 -screen 0 1024x768x24 & sleep 1 && DISPLAY=:99 cargo test -p windowing -- --test-threads=1"

clean:
	podman rmi project-x-build || true
	rm -rf target/ *.AppImage

clean-appimage:
	rm -rf _appimage/ AppDir/ project-x-*-x86_64.AppImage

appimage:
	bash scripts/build-appimage.sh

dist: appimage  # appimage already ensures container image exists
