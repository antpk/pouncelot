#!/bin/bash
# usage: run.sh <port> <serial-log> <tablet|mouse> <qmp-port> [vga]
# Commands for the guest (see init.c) go to TCP port <qmp-port> + 1000.
# The guest must be built first: build-guest.sh <this folder>/out
D=$(cd "$(dirname "$0")" && pwd); ptr=usb-$3
exec qemu-system-x86_64 -machine vmport=off -enable-kvm -cpu host -m 256 -display none -nodefaults -vga ${5:-qxl} \
 -kernel $D/out/vmlinuz -initrd $D/out/initrd -append "console=ttyS0 quiet loglevel=3" -serial file:$2 -serial tcp:127.0.0.1:$(($4 + 1000)),server=on,wait=off \
 -device qemu-xhci -device $ptr -spice port=$1,addr=127.0.0.1,disable-ticketing=on -qmp tcp:127.0.0.1:$4,server=on,wait=off
