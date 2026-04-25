.PHONY: build test clean

build:
	podman build -t project-x-build .

test:
	podman run --rm project-x-build cargo test

clean:
	podman rmi project-x-build || true
	rm -rf target/
