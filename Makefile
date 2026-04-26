.PHONY: build test dev-test clean

build:
	podman build -t project-x-build .

test:
	podman run --rm project-x-build cargo test

dev-test:
	podman run --rm -v $(PWD):/app:Z --device /dev/video0 project-x-build cargo test $(ARGS)

clean:
	podman rmi project-x-build || true
	rm -rf target/
