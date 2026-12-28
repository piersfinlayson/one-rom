#!/usr/bin/env bash
# Used by piers.rocks to program, test and commission One ROMs.
#
# Usage: scripts/commission.sh [-y] [--count COUNT] --board BOARD --size SIZE
#                              --batch BATCH --rev REV
#
# Shows the values to be programmed and asks for confirmation. -y skips it.
#
# Operation:
# - Programs a test ROM image and the host-control plugin.
# - Cycles the RGB LED.
# - Commissions the board.
# - Checks the commissioning is valid and the values are correct.
# - Lists the connected One ROMs.
#
# The CLI accepts batch and revision strings of up to 16 characters.
#
# This script enforces piers.rocks's convention of:
# - a 10 character batch string (order date YYYYMMDDXX where XX starts at 01 to
#   disambiguate multiple orders in a single day).
# - a 1 or 2 character revision (B, C2, etc).
#
# Set in the environment or in ~/.config/onerom/commission.env
# ($XDG_CONFIG_HOME/onerom/ where set). The environment overrides the file.
#   ONEROM_SIGNING_SERVER  The signing server's https address.
#   ONEROM_KEY_ID          The signing key's ID.
#   ONEROM_MANUFACTURER    The manufacturer written to OTP.
#   ONEROM_PIN             The signing key's PIN.
#   ONEROM                 The onerom binary. Defaults to onerom on PATH.
set -euo pipefail

# The first version that reads ONEROM_PIN and can commission several One ROMs
# simultaneously.
MIN_CLI_VERSION="0.7.4"

usage() {
    echo "usage: $0 [-y] [--count COUNT] --board BOARD --size SIZE" \
        "--batch BATCH --rev REV" >&2
    exit 2
}

CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}/onerom/commission.env"
if [ -f "$CONFIG" ]; then
    environment=$(declare -p ONEROM_SIGNING_SERVER ONEROM_KEY_ID \
        ONEROM_MANUFACTURER ONEROM_PIN ONEROM 2>/dev/null || true)
    # shellcheck source=/dev/null
    . "$CONFIG"
    # The environment's values replace the file's.
    eval "$environment"
fi
for var in ONEROM_SIGNING_SERVER ONEROM_KEY_ID ONEROM_MANUFACTURER \
    ONEROM_PIN; do
    if [ -z "${!var:-}" ]; then
        echo "$var is not set" >&2
        exit 1
    fi
done
ONEROM="${ONEROM:-onerom}"
for tool in jq "$ONEROM"; do
    if ! command -v "$tool" >/dev/null; then
        echo "$tool is not installed" >&2
        exit 1
    fi
done
version=$("$ONEROM" --version)
version=${version##* v}
printf '%s\n' "$MIN_CLI_VERSION" "$version" | sort -V -C || {
    echo "$(command -v "$ONEROM") is $version. Commissioning requires $MIN_CLI_VERSION or later." >&2
    exit 1
}
# Used by onerom hardware commission. --pin would display the PIN in process
# listings.
export ONEROM_PIN

board="" size="" batch="" rev="" count=1 yes=false
while [ $# -gt 0 ]; do
    case "$1" in
        -y | --yes) yes=true; shift; continue ;;
    esac
    [ $# -ge 2 ] || usage
    case "$1" in
        --count) count="$2" ;;
        --board) board="$2" ;;
        --size) size="$2" ;;
        --batch) batch="$2" ;;
        --rev) rev="$2" ;;
        *) usage ;;
    esac
    shift 2
done
[ -n "$board" ] && [ -n "$size" ] && [ -n "$batch" ] && [ -n "$rev" ] || usage

if ! [[ "$count" =~ ^[1-9][0-9]*$ ]]; then
    echo "count must be a number from 1" >&2
    exit 1
fi
if [ ${#batch} -ne 10 ]; then
    echo "batch must be 10 characters" >&2
    exit 1
fi
if [ ${#rev} -gt 2 ]; then
    echo "revision must be 1 or 2 characters" >&2
    exit 1
fi

# A board's name contains its pin count, e.g. fire-24-f.
pins=$(echo "$board" | cut -d- -f2)
case "$pins" in
    24) rom_file=rand_4KB.rom type=2732 ;;
    28) rom_file=rand_64KB.rom type=27C512 ;;
    32) rom_file=rand_512KB.rom type=27C040 ;;
    40) rom_file=rand_512KB.rom type=27C400 ;;
    *)
        echo "can't find a 24, 28, 32 or 40 pin count in board $board" >&2
        exit 1
        ;;
esac
rom="$(cd "$(dirname "$0")/.." && pwd)/images/test/$rom_file"

program=(program --plugin usb --plugin host-control
    --slot "file=$rom,type=$type" --board "$board" --verify -u)
commission=(hardware commission --size "$size" --board "$board"
    --batch "$batch" --revision "$rev" --key-id "$ONEROM_KEY_ID"
    --manufacturer "$ONEROM_MANUFACTURER" --signer "$ONEROM_SIGNING_SERVER"
    --inspect-otp --validate --yes)

scan=$("$ONEROM" scan -u)
serials=()
while IFS= read -r serial; do
    serials+=("$serial")
done < <(sed -n 's/.* State: .* Serial: //p' <<<"$scan")
# A blank One ROM looks the same as any other RP2350 device. Checking the count
# avoids commissioning one by mistake.
if [ ${#serials[@]} -ne "$count" ]; then
    printf '%s\nexpected %s One ROMs, found %s\n' "$scan" "$count" ${#serials[@]} >&2
    exit 1
fi
for serial in "${serials[@]}"; do
    # Programming removes any serial override, which changes the serial number.
    if ! [[ "$serial" =~ ^[0-9A-F]{16}$ ]]; then
        echo "$serial has a serial override, reprogram it without one" >&2
        exit 1
    fi
done

printf '%-14s%s\n' \
    Board "$board" \
    Size "$size" \
    Batch "$batch" \
    Revision "$rev" \
    Manufacturer "$ONEROM_MANUFACTURER" \
    "Key ID" "$ONEROM_KEY_ID" \
    Signer "$ONEROM_SIGNING_SERVER" \
    "Test ROM" "$rom_file, type $type"
printf 'Serial        %s\n' "${serials[@]}"
if [ "$yes" = false ]; then
    echo
    read -r -p "Proceed? [y/N] " answer
    [ "$answer" = y ] || exit 1
fi

# Checks the commissioning of the One ROM with serial number $1 is valid and the
# values are correct. hardware commission --validate doesn't check the values,
# and is skipped if the One ROM was already commissioned.
validate() {
    local json result
    if ! json=$("$ONEROM" --serial "$1" hardware validate --json); then
        printf '%s\n' "$json"
        return 1
    fi
    result=$(jq -r --arg chip_id "$1" --arg board "$board" --arg size "$size" \
        --arg revision "$rev" --arg batch "$batch" \
        --arg manufacturer "$ONEROM_MANUFACTURER" --arg key "$ONEROM_KEY_ID" '
        ([.instances[] | select(.current)] | first) as $current
        | [
            ["Valid", .valid, true],
            ["Chip ID", .chip_id, $chip_id],
            ["Board", $current.board, ($board | ascii_downcase)],
            ["Size", $current.size, ($size | ascii_upcase)],
            ["Configured size", .board_size, ($size | ascii_upcase)],
            ["Revision", $current.revision, $revision],
            ["Batch", $current.batch, $batch],
            ["Manufacturer", $current.manufacturer, $manufacturer],
            ["Key ID", $current.signer, ($key | tonumber)]
        ]
        | map(select(.[1] != .[2]) | "\(.[0]) is \(.[1]), expected \(.[2])")
        | if length == 0 then "matches" else .[] end' <<<"$json") || return
    if [ "$result" != matches ]; then
        printf '%s\n' "${result:-no output from hardware validate}"
        return 1
    fi
    echo "Commissioning is valid and the values are correct"
}

# Programs, tests and commissions the One ROM with serial number $1.
commission_one() {
    local onerom=("$ONEROM" --serial "$1")
    echo "Programming"
    "${onerom[@]}" "${program[@]}" || return
    echo "Cycling RGB LED"
    "${onerom[@]}" control rgb on --colour yellow || return
    # Returns to yellow after 5 seconds, unless commissioning reboots the One
    # ROM first.
    "${onerom[@]}" control rgb cycle --hold 5000 || return
    echo "Commissioning"
    "${onerom[@]}" "${commission[@]}" || return
    echo "Validating"
    validate "$1" || return
    "${onerom[@]}" control rgb on --colour green
}

run() {
    commission_one "$1" && return
    echo "FAILED"
    "$ONEROM" --serial "$1" control rgb on --colour red >/dev/null 2>&1 || true
    return 1
}

prefix() {
    while IFS= read -r line || [ -n "$line" ]; do
        printf '%s  %s\n' "$1" "$line"
    done
}

pids=()
# Background processes ignore Ctrl-C. Job control (set -m) puts each one in its
# own process group so the trap can kill it.
trap 'kill -- "${pids[@]/#/-}" 2>/dev/null; exit 130' INT TERM
echo
set -m
for serial in "${serials[@]}"; do
    (run "$serial" 2>&1 | prefix "$serial") </dev/null &
    pids+=($!)
done
set +m

status=0
results=()
for pid in "${pids[@]}"; do
    if wait "$pid"; then
        results+=(passed)
    else
        results+=(FAILED)
        status=1
    fi
done
echo
for i in "${!serials[@]}"; do
    printf '%s  %s\n' "${serials[$i]}" "${results[$i]}"
done
echo
"$ONEROM" scan
exit $status
