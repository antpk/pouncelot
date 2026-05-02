.PHONY: build test dev-test check clean

build:
	podman build -t project-x-build .

check:
	podman run --rm -v $(PWD):/app:Z project-x-build cargo check --all

test:
	podman run --rm -v $(PWD):/app:Z project-x-build xvfb-run cargo test --all

dev-test:
	podman run --rm -v $(PWD):/app:Z --device /dev/video0 project-x-build xvfb-run cargo test --all $(ARGS)

test-windowing:
	podman run --rm -v $(PWD):/app:Z project-x-build xvfb-run cargo test -p windowing

clean:
	podman rmi project-x-build || true
	rm -rf target/
