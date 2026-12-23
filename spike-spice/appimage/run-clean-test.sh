#!/usr/bin/env bash
# Throwaway (ticket 1). usage: run-clean-test.sh <appimage> <png-name> [extra podman args]
# Needs QEMU on 127.0.0.1:5930 and the spice-clean image (Dockerfile.clean). To model SteamOS, which has Mesa and so libdrm, pass:
#   -v DIR_WITH_libdrm.so.2:/hostlibs:ro,Z -e LD_LIBRARY_PATH=/hostlibs
S=${SCRATCH:-/tmp/spice-clean-test}; mkdir -p $S/out
A=$1; P=$2; shift 2
rm -f $S/out/$P
podman run --rm --network host -e APPIMAGE_EXTRACT_AND_RUN=1 "$@" -v "$A":/t/probe.AppImage:ro,Z -v $S/out:/out:Z spice-clean \
  sh -c '/t/probe.AppImage spice://127.0.0.1:5930 /out/'$P' 20; echo EXIT=$?'
ls -l $S/out/$P 2>&1
