#!/usr/bin/env bash
# Build the test guest: <out>/vmlinuz and <out>/initrd, from this machine's own
# LTS or newest kernel. usage: build-guest.sh <out-dir>
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); out=${1:?usage: build-guest.sh <out-dir>}
mkdir -p "$out"; root=$(mktemp -d); trap 'rm -rf "$root"' EXIT
for mods in /usr/lib/modules/*/; do [[ -f $mods/vmlinuz ]] && break; done
mkdir -p "$root/mod" "$root/dev"
for m in drm_exec ttm drm_ttm_helper virtio_dma_buf qxl virtio-gpu psmouse; do
    f=$(find "$mods/kernel" -name "$m.ko.zst" -print -quit)
    if [[ -n $f ]]; then cp "$f" "$root/mod/$m"; fi
done
cc -static -O2 -w -o "$root/init" "$here/init.c"
(cd "$root" && find . | cpio -o -H newc --quiet) > "$out/initrd"
cp "$mods/vmlinuz" "$out/vmlinuz"
