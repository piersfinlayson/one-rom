#!/bin/bash
# Build Lab and flash it with `onerom lab program`.
#
# Usage: flash.sh [--serial SERIAL] [board]
#
# board:  a full board name (e.g. fire-28-c, fire-32-a)
# SERIAL: the board's USB serial number, which `onerom scan` displays.  It's
#         required where more than one One ROM is connected.
#
# TOOLCHAIN is the Arm toolchain's bin directory, /opt/arm-toolchain/bin by
# default.

set -e

usage() {
    echo "Usage: $0 [--serial SERIAL] [board]"
    echo ""
    echo "  board   <full board name>"
    echo "  SERIAL  the board's USB serial number"
    echo ""
    echo "Examples:"
    echo "  $0"
    echo "  $0 fire-28-a"
    echo "  $0 --serial 62CD9AE3C0771A7E fire-28-a"
    exit 1
}

SER=()
BOARD=
while [ $# -gt 0 ]; do
    case $1 in
        --serial)
            [ -n "${2:-}" ] || usage
            SER=(--serial "$2")
            shift 2
            ;;
        *)
            [ -z "$BOARD" ] || usage
            BOARD=$1
            shift
            ;;
    esac
done
echo "Board:   $BOARD"

ELF=../target/thumbv8m.main-none-eabihf/release/onerom-lab-fire
BIN=$ELF.bin

TOOLCHAIN="${TOOLCHAIN:-/opt/arm-toolchain/bin}"
OBJCOPY="${TOOLCHAIN}/arm-none-eabi-objcopy"
if [ ! -x "$OBJCOPY" ]; then
    echo "arm-none-eabi-objcopy not found in $TOOLCHAIN.  Set TOOLCHAIN."
    exit 1
fi

env "BOARD=$BOARD" cargo build --release
"$OBJCOPY" -O binary --gap-fill=0xff "$ELF" "$BIN"

onerom "${SER[@]}" lab program --firmware "$BIN"
