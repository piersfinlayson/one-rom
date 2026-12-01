#####################################################################
# One ROM Emulator (including PIO and plugin API) tests
#
# Usage: ci/test-emu.sh [24|24-1|24-2|28|28-1|28-2|32|40|all]
#
# Runs the tests for one socket size, or all of them by default.  24-1 and 24-2
# are the two halves of the 24 pin group.  28-1 and 28-2 are those of the 28 pin
# group.
#####################################################################
set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
. "$SCRIPT_DIR/../scripts/run-single-test-emu.sh"

# The hardware revisions of each socket size, in one place, so that adding a
# board is one edit.  The LATE lists are the revisions from C onwards, which
# some configurations need.  On 28 pin that is the X pins themselves, which
# fire-28-a and b do not have.  On 24 pin every revision has X pins and serves
# banked sets, but a multi-chip set additionally needs the chip's select line
# and the X pins to land on adjacent GPIOs - on fire-24-a and fire-24-b the PCB
# routing puts them apart, and the generator refuses the config.  Every full
# list is defined in terms of its LATE list, so a new board added to one is
# picked up by both.
FIRE_24_LATE_BOARDS="fire-24-c fire-24-d fire-24-e fire-24-f fire-24-g"
FIRE_24_BOARDS="fire-24-a fire-24-b $FIRE_24_LATE_BOARDS"
FIRE_28_LATE_BOARDS="fire-28-c fire-28-d"
FIRE_28_BOARDS="fire-28-a fire-28-b $FIRE_28_LATE_BOARDS"
FIRE_32_BOARDS="fire-32-a fire-32-b fire-32-c"
FIRE_40_BOARDS="fire-40-a fire-40-b fire-40-c"

cs_logic() {
    [ "$1" -eq 0 ] && echo "active_low" || echo "active_high"
}

parse_base_config() {
    local base_config=$1
    CHIP_TYPE=""
    SIZE_HANDLING="none"
    CONFIG_CS1=""
    CONFIG_CS2=""
    CONFIG_CS3=""

    local part
    local IFS=','
    for part in $base_config; do
        case "$part" in
            type=*)  CHIP_TYPE="${part#type=}" ;;
            trunc)   SIZE_HANDLING="truncate" ;;
            cs1=0)   CONFIG_CS1="active_low" ;;
            cs1=1)   CONFIG_CS1="active_high" ;;
            cs2=0)   CONFIG_CS2="active_low" ;;
            cs2=1)   CONFIG_CS2="active_high" ;;
            cs3=0)   CONFIG_CS3="active_low" ;;
            cs3=1)   CONFIG_CS3="active_high" ;;
        esac
    done
}

run_test() {
    local board=$1
    local image=$2
    local base_config=$3
    local num_cs=$4

    parse_base_config "$base_config"

    for cs1 in 0 1; do
        if [ $num_cs -lt 2 ]; then
            _run_single_test "$board" "$image" "$CHIP_TYPE" "$SIZE_HANDLING" \
                "$(cs_logic $cs1)" "" ""
            continue
        fi
        for cs2 in 0 1; do
            if [ $num_cs -lt 3 ]; then
                _run_single_test "$board" "$image" "$CHIP_TYPE" "$SIZE_HANDLING" \
                    "$(cs_logic $cs1)" "$(cs_logic $cs2)" ""
                continue
            fi
            for cs3 in 0 1; do
                _run_single_test "$board" "$image" "$CHIP_TYPE" "$SIZE_HANDLING" \
                    "$(cs_logic $cs1)" "$(cs_logic $cs2)" "$(cs_logic $cs3)"
            done
        done
    done
}

run_no_cs() {
    local board=$1
    local image=$2
    local base_config=$3
    local force_16_bit=${4:-false}

    parse_base_config "$base_config"
    _run_single_test "$board" "$image" "$CHIP_TYPE" "$SIZE_HANDLING" \
        "$CONFIG_CS1" "$CONFIG_CS2" "$CONFIG_CS3" "$force_16_bit"
}

run_transform() {
    local board=$1
    local image=$2
    local base_config=$3
    local transform=$4
    local force_16_bit=${5:-false}

    parse_base_config "$base_config"
    _run_single_test "$board" "$image" "$CHIP_TYPE" "$SIZE_HANDLING" \
        "$CONFIG_CS1" "$CONFIG_CS2" "$CONFIG_CS3" "$force_16_bit" "$transform"
}

run_config() {
    local board=$1
    local config=$2
 
    echo ""
    echo "Testing: board=$board config=$config"
    env BOARD="$board" CONFIG="$config" make test-emu || {
        echo "FAILED: board=$board config=$config"
        echo "Reproduce:  env BOARD=$board CONFIG=$config make test-emu"
        exit 1
    }
}

run_config_api() {
    local board=$1
    local config=$2

    echo ""
    echo "Testing: board=$board config=$config"
    env BOARD="$board" CONFIG="$config" make test-api || {
        echo "FAILED: board=$board config=$config"
        echo "Reproduce:  env BOARD=$board CONFIG=$config make test-api"
        exit 1
    }
}

# The plugin API suite against a firmware built with its switchable logging
# options off.
#
# The tester's expectations for the compile options and the log categories
# follow whatever TEST_LOGGING the library was built with, so this is the run
# that catches one of them answered from the wrong gate - or from no gate at
# all, which a full-logging run cannot tell from a correct answer.
run_config_api_logging_off() {
    local board=$1
    local config=$2

    echo ""
    echo "Testing: board=$board config=$config TEST_LOGGING=0"
    env BOARD="$board" CONFIG="$config" TEST_LOGGING=0 make test-api || {
        echo "FAILED: board=$board config=$config TEST_LOGGING=0"
        echo "Reproduce:  env BOARD=$board CONFIG=$config TEST_LOGGING=0 make test-api"
        exit 1
    }
}

run_config_monitor() {
    local board=$1
    local config=$2

    echo ""
    echo "Testing: board=$board config=$config"
    env BOARD="$board" CONFIG="$config" make test-monitor || {
        echo "FAILED: board=$board config=$config"
        echo "Reproduce:  env BOARD=$board CONFIG=$config make test-monitor"
        exit 1
    }
}

run_config_rbcp() {
    local board=$1
    local config=$2

    echo ""
    echo "Testing: board=$board config=$config"
    env BOARD="$board" CONFIG="$config" make test-rbcp || {
        echo "FAILED: board=$board config=$config"
        echo "Reproduce:  env BOARD=$board CONFIG=$config make test-rbcp"
        exit 1
    }
}

# The USB plugin tester.  USB_TESTER_ARGS selects a suite: only the logical ROM
# scenarios depend on the chip type and its organisation, so only those are worth
# a config of their own.  The rest run once, from run_usb_once.
run_config_usb() {
    local board=$1
    local config=$2

    echo ""
    echo "Testing: board=$board config=$config"
    env BOARD="$board" CONFIG="$config" USB_TESTER_ARGS="--scenario logical_rom" \
        make test-usb || {
        echo "FAILED: board=$board config=$config"
        echo "Reproduce:  env BOARD=$board CONFIG=$config USB_TESTER_ARGS=--scenario\ logical_rom make test-usb"
        exit 1
    }
}

# The USB serial the device presents, which its metadata can override.  Needs a
# config that sets the override, and the scenario skips itself where none is set
# — as its opposite, the chip ID serial, skips itself here.
run_config_usb_serial() {
    local board=$1
    local config=$2

    echo ""
    echo "Testing: board=$board config=$config"
    env BOARD="$board" CONFIG="$config" USB_TESTER_ARGS="--scenario serial_override" \
        make test-usb || {
        echo "FAILED: board=$board config=$config"
        echo "Reproduce:  env BOARD=$board CONFIG=$config USB_TESTER_ARGS=--scenario\ serial_override make test-usb"
        exit 1
    }
}

# The USB plugin's I2C slave.  Requires a config reserving two image select pins,
# and the scenarios skip themselves where the pins aren't an I2C pair.
run_config_usb_i2c() {
    local board=$1
    local config=$2

    echo ""
    echo "Testing: board=$board config=$config"
    env BOARD="$board" CONFIG="$config" USB_TESTER_ARGS="--suite i2c" \
        make test-usb || {
        echo "FAILED: board=$board config=$config"
        echo "Reproduce:  env BOARD=$board CONFIG=$config USB_TESTER_ARGS=--suite\ i2c make test-usb"
        exit 1
    }
}

# Everything in the USB tester that does not depend on the config.  Run on every
# board of a family: the GPIO count differs between the RP2350A and B parts and
# the plugin reports it, and whether the board has an RGB LED decides which of
# the LED scenarios can assert engine state rather than the refusal path.
run_usb_once() {
    local board=$1
    local config=$2

    echo ""
    echo "Testing: board=$board config=$config (whole USB suite)"
    env BOARD="$board" CONFIG="$config" make test-usb || {
        echo "FAILED: board=$board config=$config"
        echo "Reproduce:  env BOARD=$board CONFIG=$config make test-usb"
        exit 1
    }
}

test_24_all_rom_types() {
    local board=${1:-fire-24-e}

    # Deliberately truncate one, to test that function
    run_test   $board images/test/rand_4KB.rom   trunc,type=2316  3
    run_test   $board images/test/rand_4KB.rom   type=2332  2
    run_test   $board images/test/rand_8KB.rom   type=2364  1
    run_no_cs  $board images/test/rand_0.5KB.rom type=2704
    run_no_cs  $board images/test/rand_1KB.rom   type=2708
    run_no_cs  $board images/test/rand_2KB.rom   type=2716
    run_no_cs  $board images/test/rand_4KB.rom   type=2732
    run_no_cs  $board images/test/rand_2KB.rom   type=28C16
    run_no_cs  $board images/test/rand_0.5KB.rom type=HM7641
}

test_28_all_rom_types() {
    local board=${1:-fire-28-a}

    run_no_cs  $board images/test/rand_8KB.rom   type=28C64
    run_no_cs  $board images/test/rand_32KB.rom  type=28C256
    run_test   $board images/test/rand_64KB.rom  type=23QL512 1
    run_test   $board images/test/rand_48KB.rom  type=23QL384 1
    run_test   $board images/test/rand_16KB.rom  type=23128   3
    run_test   $board images/test/rand_32KB.rom  type=23256   2
    run_test   $board images/test/rand_64KB.rom  type=23512   2
    run_test   $board images/test/rand_128KB.rom type=231024  1
    run_no_cs  $board images/test/rand_8KB.rom   type=2764
    run_no_cs  $board images/test/rand_16KB.rom  type=27128
    run_no_cs  $board images/test/rand_32KB.rom  type=27256
    run_no_cs  $board images/test/rand_64KB.rom  type=27512
}

test_32pin() {
    local board=${1:-fire-32-a}

    run_no_cs  $board images/test/rand_128KB.rom type=27C010
    run_no_cs  $board images/test/rand_256KB.rom type=27C020
    run_no_cs  $board images/test/rand_512KB.rom type=27C040
    run_no_cs  $board images/test/rand_128KB.rom type=27C301
    run_no_cs  $board images/test/rand_512KB.rom type=27C080,cs1=0
    run_no_cs  $board images/test/rand_512KB.rom type=27C080,cs1=1
    run_no_cs  $board images/test/rand_64KB.rom  type=28C512

    # Supported as of 0.6.13
    run_no_cs  $board images/test/rand_512KB.rom type=23C1010,trunc

    # Not supported on fire-32-a:
    if [ "$board" = "fire-32-a" ]; then
        echo "Skipping SST39SF040 test on $board (not supported)"
        return
    fi
    run_no_cs  $board images/test/rand_512KB.rom type=SST39SF040
}

test_40pin() {
    local board=${1:-fire-40-a}
    local force_16_bit=${2:-false}

    run_no_cs  $board images/test/rand_512KB.rom type=27C400 "$force_16_bit"
    run_no_cs  $board images/test/rand_256KB.rom type=27C200 "$force_16_bit"

    # The A500 rev 5 variants have no /BYTE, so force_16_bit changes nothing
    # and one run each is enough.  fire-40-a cannot hold the 27C400Pin31A17:
    # A17 on GPIO 18 widens its address window to 19 bits and a 1MB table.
    if [ "$force_16_bit" != "true" ]; then
        run_no_cs  $board images/test/rand_256KB.rom type=27C200Pin31NC
        if [ "$board" = "fire-40-a" ]; then
            echo "Skipping 27C400Pin31A17 test on $board (not supported)"
        else
            run_no_cs  $board images/test/rand_512KB.rom type=27C400Pin31A17
        fi
    fi

    # One test per image transform, so that deleting or breaking a transform
    # shows up here and not only in the unit tests.  The arithmetic itself is
    # covered by onerom-gen's tests; what these prove is that the transformed
    # image is what the firmware actually serves.  They sit with the 16-bit
    # parts because that is where both transforms are actually reached for:
    # byte order on a 27C400, and one 8-bit lane out of a wider ROM set.
    run_transform $board images/test/rand_512KB.rom type=27C400 swap_bytes       "$force_16_bit"
    run_transform $board images/test/rand_512KB.rom type=27C200 deinterleave:0/2 "$force_16_bit"
}

test_config() {
    local board=${1:-fire-24-a}
    local config=$2

    run_config $board "$config"
}

test_config_api() {
    local board=${1:-fire-24-a}
    local config=$2

    run_config_api $board "$config"
}

test_config_monitor() {
    local board=${1:-fire-24-a}
    local config=$2

    run_config_monitor "$board" "$config"
}

test_config_usb() {
    local board=${1:-fire-24-a}
    local config=$2

    run_config_usb "$board" "$config"
}

test_config_rbcp() {
    local board=${1:-fire-24-a}
    local config=$2

    run_config_rbcp "$board" "$config"
}

# Run one config through `runner` on each of the boards named after it.
#
# `runner` is one of the run_config* functions above — which test harness the
# config is put through — and the board list is one of the FIRE_*_BOARDS
# variables, so the two vary independently and neither is spelled out per pin
# count per harness.
run_boards() {
    local runner=$1
    local config=$2
    shift 2

    local board
    for board in "$@"; do
        "$runner" "$board" "$config"
    done
}

test_24_config()           { run_boards run_config         "$1" $FIRE_24_BOARDS; }
test_24_config_api()       { run_boards run_config_api     "$1" $FIRE_24_BOARDS; }
test_24_config_monitor()   { run_boards run_config_monitor "$1" $FIRE_24_BOARDS; }
test_24_config_rbcp()      { run_boards run_config_rbcp    "$1" $FIRE_24_BOARDS; }
test_24_config_usb()       { run_boards run_config_usb     "$1" $FIRE_24_BOARDS; }
test_24_usb_all()          { run_boards run_usb_once       "$1" $FIRE_24_BOARDS; }
test_24_config_usb_i2c()   { run_boards run_config_usb_i2c "$1" $FIRE_24_BOARDS; }
test_24_config_c_onwards() { run_boards run_config         "$1" $FIRE_24_LATE_BOARDS; }

test_28_config()           { run_boards run_config         "$1" $FIRE_28_BOARDS; }
test_28_config_api()       { run_boards run_config_api     "$1" $FIRE_28_BOARDS; }
test_28_config_monitor()   { run_boards run_config_monitor "$1" $FIRE_28_BOARDS; }
test_28_config_rbcp()      { run_boards run_config_rbcp    "$1" $FIRE_28_BOARDS; }
test_28_config_usb()       { run_boards run_config_usb     "$1" $FIRE_28_BOARDS; }
test_28_usb_all()          { run_boards run_usb_once       "$1" $FIRE_28_BOARDS; }
test_28_config_usb_i2c()   { run_boards run_config_usb_i2c "$1" $FIRE_28_BOARDS; }
test_28_config_c_onwards() { run_boards run_config         "$1" $FIRE_28_LATE_BOARDS; }

test_32_config()           { run_boards run_config         "$1" $FIRE_32_BOARDS; }
test_32_config_api()       { run_boards run_config_api     "$1" $FIRE_32_BOARDS; }
test_32_config_monitor()   { run_boards run_config_monitor "$1" $FIRE_32_BOARDS; }
test_32_config_rbcp()      { run_boards run_config_rbcp    "$1" $FIRE_32_BOARDS; }
test_32_config_usb()       { run_boards run_config_usb     "$1" $FIRE_32_BOARDS; }
test_32_usb_all()          { run_boards run_usb_once       "$1" $FIRE_32_BOARDS; }
test_32_config_usb_i2c()   { run_boards run_config_usb_i2c "$1" $FIRE_32_BOARDS; }

test_40_config()           { run_boards run_config         "$1" $FIRE_40_BOARDS; }
test_40_config_api()       { run_boards run_config_api     "$1" $FIRE_40_BOARDS; }
test_40_config_monitor()   { run_boards run_config_monitor "$1" $FIRE_40_BOARDS; }
test_40_config_rbcp()      { run_boards run_config_rbcp    "$1" $FIRE_40_BOARDS; }
test_40_config_usb()       { run_boards run_config_usb     "$1" $FIRE_40_BOARDS; }
test_40_usb_all()          { run_boards run_usb_once       "$1" $FIRE_40_BOARDS; }
test_40_config_usb_i2c()   { run_boards run_config_usb_i2c "$1" $FIRE_40_BOARDS; }

# The tests, grouped by socket size, so that CI can run the four groups as
# parallel jobs and each gets its own timeout budget.  A group is self-contained:
# every test in it targets boards of that one size.
#
# There is deliberately no cross-family "one of each size first" pass any more.
# That existed to fail early on a broken ROM type back when the whole suite ran
# as a single sequence; now each group opens with its own all-ROM-types sweep on
# its earliest board revision, and the groups run at the same time, so a broken
# ROM type surfaces just as quickly.

# The 24 pin group in two halves, each a separate CI job.  The split is by time,
# and a test added to the group goes in the shorter half.
test_family_24_part_1() {
    # Every standard ROM type on every 24 pin hardware revision.
    test_24_all_rom_types fire-24-a
    test_24_all_rom_types fire-24-b
    test_24_all_rom_types fire-24-c
    test_24_all_rom_types fire-24-d
    test_24_all_rom_types fire-24-e
    test_24_all_rom_types fire-24-f
    test_24_all_rom_types fire-24-g

    # Extended set of 24 pin ROM tests
    test_24_config onerom-config/test/24-random-23xx.json
    test_24_config onerom-config/test/24-random-27xx.json
    test_24_config onerom-config/test/24-random-28xx.json

    # Test bank switched ROM configurations on all Fire 24 hardware revisions.
    # All 24 pin hardware revisions support bank switched ROMs with PIO support.
    test_24_config onerom-config/test/24-bank-23xx.json
    test_24_config onerom-config/test/24-bank-27xx.json
    test_24_config onerom-config/test/24-bank-28xx.json

    # Multi-chip 2332 sets.  C onwards only - see the note on the LATE board
    # lists above.
    test_24_config_c_onwards onerom-config/test/24-multi-2332.json
    run_boards run_config_api onerom-config/test/24-multi-2332.json $FIRE_24_LATE_BOARDS
}

test_family_24_part_2() {
    # Test multi-chip ROM configurations.  C onwards only - see the note on the
    # LATE board lists above for why fire-24-a and b cannot serve these.
    test_24_config_c_onwards onerom-config/test/24-multi-2364.json
    test_24_config_c_onwards onerom-config/test/24-multi-2316.json
    test_24_config_c_onwards onerom-config/test/24-multi-27xx.json

    # Test specific ROM configurations on all Fire 24 hardware revisions.
    # fire-24-c only has 2 image select jumpers so can only test the first
    # 4 sets within the PET config, but does check that the firmware
    # correctly wraps at that point.
    test_24_config onerom-config/pet-4-40-50.json

    # Plugin API tests
    test_24_config_api onerom-config/test/24-random-23xx.json
    test_24_config_api onerom-config/test/24-random-27xx.json
    test_24_config_api onerom-config/test/24-random-28xx.json
    test_24_config_api onerom-config/test/24-bank-23xx.json
    test_24_config_api onerom-config/test/24-bank-27xx.json
    test_24_config_api onerom-config/test/24-bank-28xx.json
    run_boards run_config_api onerom-config/test/24-multi-2364.json $FIRE_24_LATE_BOARDS
    run_boards run_config_api onerom-config/test/24-multi-2316.json $FIRE_24_LATE_BOARDS
    run_boards run_config_api onerom-config/test/24-multi-27xx.json $FIRE_24_LATE_BOARDS
    test_24_config_api onerom-config/pet-4-40-50.json
    test_24_config_api onerom-config/test/24-min-cs-act.json
    run_boards run_config_api onerom-config/test/24-min-cs-act-multi.json $FIRE_24_LATE_BOARDS

    # Reserved pins.  The firmware does not read a reserved image select pin,
    # which the tester drives as closed, and the plugin API reports both
    # reservations.
    test_24_config onerom-config/test/24-reserved-23xx.json
    test_config_api fire-24-f onerom-config/test/24-reserved-23xx.json

    # Sets that boot into standby.  The data pins stay undriven until standby
    # is turned off.  The set is then served as any other.
    test_24_config onerom-config/test/24-standby-23xx.json
    test_24_config_api onerom-config/test/24-standby-23xx.json

    # Device metadata test: this config sets an instance name and serial
    # override, so the plugin API metadata getter is exercised on the present
    # (non-NULL) path.  Other configs leave these unset and cover the absent
    # (NULL) path.
    test_config_api fire-24-a onerom-config/test/metadata.json
    run_config_usb_serial fire-24-a onerom-config/test/metadata.json

    # Address-monitor tests — see the note in test_family_40 for what these
    # cover.
    test_24_config_monitor onerom-config/test/24-random-23xx.json
    test_24_config_monitor onerom-config/test/24-random-27xx.json
    test_24_config_monitor onerom-config/test/24-random-28xx.json
    test_24_config_monitor onerom-config/test/24-min-cs-act.json
    run_boards run_config_monitor onerom-config/test/24-min-cs-act-multi.json $FIRE_24_LATE_BOARDS

    # RBCP behaviour coverage — a slot with a minimum CS-active time, whose CS
    # monitor doesn't capture One ROM Lab's c64 profile glitches.
    test_24_config_rbcp onerom-config/test/24-min-cs-act.json

    # USB plugin.  The whole suite runs on every board of the family, and the
    # logical ROM scenarios run again for each config.  Board coverage is not a
    # formality here: what the plugin reports and what the firmware beneath it
    # can do both vary by board - the GPIO count differs between the RP2350A and
    # B parts, and only some boards have an RGB LED, whose scenarios skip
    # themselves where the firmware says there is none.
    test_24_usb_all onerom-config/test/24-random-23xx.json
    test_24_config_usb onerom-config/test/24-random-23xx.json

    # SEL_A and SEL_B are an I2C pair on every board of the family but
    # fire-24-a, where the plugin leaves I2C off.
    test_24_config_usb_i2c onerom-config/test/24-i2c-23xx.json
    test_24_config_api onerom-config/test/24-i2c-23xx.json

    # RBCP board coverage — see the note in test_family_40.
    test_24_config_rbcp onerom-config/test/24-random-23xx.json

    # The only config with plugin slots, so the only one where the firmware's
    # slot index differs from the flash slot number RBCP and the plugin API use.
    # One board is enough because slot numbering doesn't vary with the pin map.
    test_config_rbcp fire-24-a onerom-config/test/24-plugins-23xx.json
    test_config_api fire-24-a onerom-config/test/24-plugins-23xx.json
}

test_family_24() {
    test_family_24_part_1
    test_family_24_part_2
}

# The 28 pin group, as two halves split the same way.
test_family_28_part_1() {
    # Every standard ROM type on every 28 pin hardware revision.
    test_28_all_rom_types fire-28-a
    test_28_all_rom_types fire-28-c # Before B, as B is the same as A
    test_28_all_rom_types fire-28-b
    test_28_all_rom_types fire-28-d
}

test_family_28_part_2() {
    # Extended set of 28 pin ROM tests
    test_28_config onerom-config/test/28-random-23xxx.json
    test_28_config onerom-config/test/28-random-23qlxxx.json
    test_28_config onerom-config/test/28-random-27xxx.json
    test_28_config onerom-config/test/28-random-28xxx.json

    # Test bank switched ROM configurations on fire-28-c (no X pins on earlier
    # revisions)
    test_config fire-28-c onerom-config/test/28-bank-23xxx.json
    test_config fire-28-c onerom-config/test/28-bank-23qlxxx.json
    test_config fire-28-c onerom-config/test/28-bank-27xxx.json
    test_config fire-28-c onerom-config/test/28-bank-28xxx.json
    test_config fire-28-c onerom-config/test/28-bank-231024.json
    test_config fire-28-d onerom-config/test/28-bank-23xxx.json
    test_config fire-28-d onerom-config/test/28-bank-23qlxxx.json
    test_config fire-28-d onerom-config/test/28-bank-27xxx.json
    test_config fire-28-d onerom-config/test/28-bank-28xxx.json
    test_config fire-28-d onerom-config/test/28-bank-231024.json

    # Test multi-chip ROM configurations.
    test_28_config_c_onwards onerom-config/test/28-multi-231024.json
    test_28_config_c_onwards onerom-config/test/28-multi-27xxx.json

    # Test specific ROM configurations on all Fire 28 hardware revisions.
    test_28_config onerom-config/28-c64c.json
    test_28_config onerom-config/28-1541ii.json

    # Plugin API tests
    test_28_config_api onerom-config/test/28-random-23xxx.json
    test_28_config_api onerom-config/test/28-random-23qlxxx.json
    test_28_config_api onerom-config/test/28-random-27xxx.json
    test_28_config_api onerom-config/test/28-random-28xxx.json
    run_boards run_config_api onerom-config/test/28-multi-231024.json $FIRE_28_LATE_BOARDS
    run_boards run_config_api onerom-config/test/28-multi-27xxx.json $FIRE_28_LATE_BOARDS
    test_28_config_api onerom-config/28-c64c.json
    test_28_config_api onerom-config/28-1541ii.json
    test_28_config_api onerom-config/test/28-min-cs-act.json
    run_boards run_config_api onerom-config/test/28-min-cs-act-hm7641.json $FIRE_28_LATE_BOARDS

    # X1 and X2 are each wired to two GPIOs on these boards, and a banked set
    # reads them through one.  The plugin API reports the other as in use too.
    test_config_api fire-28-c onerom-config/test/28-bank-23xxx.json
    test_config_api fire-28-c onerom-config/test/28-bank-23qlxxx.json
    test_config_api fire-28-c onerom-config/test/28-bank-27xxx.json
    test_config_api fire-28-c onerom-config/test/28-bank-28xxx.json
    test_config_api fire-28-c onerom-config/test/28-bank-231024.json
    test_config_api fire-28-d onerom-config/test/28-bank-23xxx.json
    test_config_api fire-28-d onerom-config/test/28-bank-23qlxxx.json
    test_config_api fire-28-d onerom-config/test/28-bank-27xxx.json
    test_config_api fire-28-d onerom-config/test/28-bank-28xxx.json
    test_config_api fire-28-d onerom-config/test/28-bank-231024.json

    # Address-monitor tests — see the note in test_family_40 for what these
    # cover.
    test_28_config_monitor onerom-config/test/28-random-23xxx.json
    test_28_config_monitor onerom-config/test/28-random-23qlxxx.json
    test_28_config_monitor onerom-config/test/28-random-27xxx.json
    test_28_config_monitor onerom-config/test/28-random-28xxx.json
    test_28_config_monitor onerom-config/test/28-min-cs-act.json
    # fire-28-a and b can't serve an HM7641 with every chip select monitored.
    run_boards run_config_monitor onerom-config/test/28-min-cs-act-hm7641.json $FIRE_28_LATE_BOARDS

    # RBCP board coverage — see the note in test_family_40.
    test_28_usb_all onerom-config/test/28-random-27xxx.json
    test_28_config_usb onerom-config/test/28-random-27xxx.json

    # SEL_A and SEL_B are an I2C pair on every board of the family.
    test_28_config_usb_i2c onerom-config/test/28-i2c-27xxx.json
    test_28_config_api onerom-config/test/28-i2c-27xxx.json
    test_28_config_rbcp onerom-config/test/28-random-27xxx.json

    # RBCP behaviour coverage — a 23QL384's qualifier-based chip select, with
    # its deselected top quarter, which the board sweep never reaches.
    test_config_rbcp fire-28-a onerom-config/test/28-random-23qlxxx.json

    # RBCP behaviour coverage — a banked set, which is the only shape where an X
    # pad's two GPIOs differ in what One ROM is doing with them.  On a random
    # config both are free, so the Auxiliary I/O rule that a pad is drivable
    # only when every GPIO it reaches is free has nothing to discriminate on.
    # It is also the only shape where a flash slot and the RAM slot it is loaded
    # into can differ in size, which the bootloader flow turns on.
    test_config_rbcp fire-28-c onerom-config/test/28-bank-27xxx.json

    # RBCP behaviour coverage — a slot with a minimum CS-active time, whose CS
    # monitor doesn't capture One ROM Lab's c64 profile glitches.
    test_28_config_rbcp onerom-config/test/28-min-cs-act.json
}

test_family_28() {
    test_family_28_part_1
    test_family_28_part_2
}

test_family_32() {
    # Every standard ROM type on every 32 pin hardware revision.
    test_32pin fire-32-a
    test_32pin fire-32-b
    test_32pin fire-32-c

    # Test specific ROM configurations on all Fire 32 hardware revisions.
    test_32_config onerom-config/test/32-random-27c080.json
    test_32_config onerom-config/test/32-random-27c301.json
    test_32_config onerom-config/test/32-random-27c0x0.json
    test_config fire-32-b onerom-config/test/32-random-23c1001.json
    test_config fire-32-b onerom-config/test/32-random-extra.json
    test_config fire-32-c onerom-config/test/32-random-23c1001.json
    test_config fire-32-c onerom-config/test/32-random-extra.json

    # Plugin API tests
    test_32_config_api onerom-config/test/32-random-27c080.json
    test_32_config_api onerom-config/test/32-random-27c301.json
    test_32_config_api onerom-config/test/32-random-27c0x0.json
    test_config_api fire-32-b onerom-config/test/32-random-23c1001.json
    test_config_api fire-32-b onerom-config/test/32-random-extra.json
    test_config_api fire-32-c onerom-config/test/32-random-23c1001.json
    test_config_api fire-32-c onerom-config/test/32-random-extra.json
    test_config_api fire-32-a onerom-config/test/32-min-cs-act-hm7641.json
    test_config_api fire-32-b onerom-config/test/32-min-cs-act.json
    test_config_api fire-32-c onerom-config/test/32-min-cs-act.json

    # Address-monitor tests — see the note in test_family_40 for what these
    # cover.
    test_32_config_monitor onerom-config/test/32-random-27c080.json
    test_32_config_monitor onerom-config/test/32-random-27c301.json
    test_32_config_monitor onerom-config/test/32-random-27c0x0.json
    # fire-32-a can't serve a 23C1001, and fire-32-b and c can't serve an
    # HM7641.
    test_config_monitor fire-32-a onerom-config/test/32-min-cs-act-hm7641.json
    test_config_monitor fire-32-b onerom-config/test/32-min-cs-act.json
    test_config_monitor fire-32-c onerom-config/test/32-min-cs-act.json

    # RBCP board coverage — see the note in test_family_40.
    test_32_usb_all onerom-config/test/32-random-27c080.json
    test_32_config_usb onerom-config/test/32-random-27c080.json

    # SEL_A and SEL_B are an I2C pair on every board of the family.
    test_32_config_usb_i2c onerom-config/test/32-i2c-27c080.json
    test_32_config_api onerom-config/test/32-i2c-27c080.json
    test_32_config_rbcp onerom-config/test/32-random-27c080.json

    # RBCP behaviour coverage — One ROM Lab's c64 profile glitches, captured by
    # the CS monitor of a slot without a minimum CS-active time and not by one
    # with.  Only fire-32-a reads a 27C301 with AlgCs0, which captures them at
    # every phase.  fire-32-a can't serve a 23C1001.
    test_config_rbcp fire-32-a onerom-config/test/32-random-27c301.json
    test_config_rbcp fire-32-b onerom-config/test/32-min-cs-act.json
    test_config_rbcp fire-32-c onerom-config/test/32-min-cs-act.json

    # One run of the plugin API suite against a firmware compiled with its
    # switchable logging options off.  What that setting reaches is the
    # firmware's compile options and log categories, neither of which depends
    # on socket size, so it runs here only - in this family because it is the
    # shortest of the four and they run as parallel jobs, and last within it
    # because changing the setting rebuilds the whole C library, so ending on
    # it pays for that once rather than switching out and back.
    run_config_api_logging_off fire-32-a onerom-config/test/32-random-27c080.json
}

test_family_40() {
    # Every standard ROM type on every 40 pin hardware revision.
    test_40pin fire-40-a
    test_40pin fire-40-a true
    test_40pin fire-40-b
    test_40pin fire-40-b true
    test_40pin fire-40-c
    test_40pin fire-40-c true

    # Test specific ROM configurations on all Fire 40 hardware revisions.
    test_40_config onerom-config/test/40-random.json
    test_40_config onerom-config/test/40-random-force-16bit.json

    # Plugin API tests
    test_40_config_api onerom-config/test/40-random.json
    test_40_config_api onerom-config/test/40-random-force-16bit.json
    test_40_config_api onerom-config/test/40-random-27c200.json
    test_40_config_api onerom-config/test/40-min-cs-act.json

    # Address-monitor tests: drive the address-monitor plugin API (capture
    # pipeline and knock detection, the foundation an RBCP plugin builds on)
    # across ROM types and board sizes.  16-bit (40-pin) sets are covered too:
    # command signalling uses the observed (bus) address space, which on 40-pin
    # omits the ROM's least-significant address line, and each 16-bit set is
    # driven in both /BYTE modes — including a check that A-1 does not leak into
    # the captured address.  Chip types the monitor cannot yet handle self-skip
    # (see monitor_skip_reason).
    test_40_config_monitor onerom-config/test/40-random.json
    test_40_config_monitor onerom-config/test/40-random-force-16bit.json
    test_40_config_monitor onerom-config/test/40-min-cs-act.json

    # RBCP tests: drive the host-control plugin's own C source over emulated ROM
    # bus cycles as a host would, asserting what the RBCP specification
    # requires.  Two layers, because the two things that can break are
    # independent.
    #
    # Board coverage — one config per socket size, on every board of that
    # family.  What varies between revisions of a board is the pin map, and the
    # protocol runs over the bus, so the whole of it has to work on each.
    test_40_usb_all onerom-config/test/40-random.json
    test_40_config_usb onerom-config/test/40-random.json

    # SEL_A and SEL_B are an I2C pair on every board of the family.
    test_40_config_usb_i2c onerom-config/test/40-i2c-27c400.json
    test_40_config_api onerom-config/test/40-i2c-27c400.json
    test_40_config_rbcp onerom-config/test/40-random.json

    # Behaviour coverage — the force_16_bit data algorithm, which ignores /BYTE
    # so the host cannot select a half of the word, and which the board sweep
    # above never reaches.
    test_config_rbcp fire-40-a onerom-config/test/40-random-force-16bit.json

    # The tester drives chip set 0 only, and 27C200 is not the first set of any
    # other 40 pin config, so it needs one of its own.  Run on every 40 pin
    # board: fire-40-b and fire-40-c give the 27C200 a 256KB ROM table region
    # and so two RAM slots, which makes those the only configurations where the
    # NV storage write transaction — and the flash erase and program it commits
    # through — runs against a word-organised ROM.  On fire-40-a the same part
    # gets a 512KB region, one slot, and a read-only NV storage.
    test_40_config_rbcp onerom-config/test/40-random-27c200.json

    # RBCP behaviour coverage — a slot with a minimum CS-active time, whose CS
    # monitor doesn't capture One ROM Lab's c64 profile glitches.
    test_40_config_rbcp onerom-config/test/40-min-cs-act.json
}

usage() {
    echo "Usage: $0 [24|24-1|24-2|28|28-1|28-2|32|40|all]" >&2
    echo "  Runs the emulator tests for one socket size, or all of them" >&2
    echo "  (the default).  24-1, 24-2, 28-1 and 28-2 run one half of the" >&2
    echo "  24 or 28 pin group." >&2
}

# Run one of these at a time per working tree.  Every test regenerates the same
# firmware/generated/gen-config.c and rebuilds the same firmware/build-test/, and
# gen-config.c is written before cargo takes its build lock, so two runs with
# different BOARDs can interleave there and build one board's firmware against
# another's generated config.  CI is unaffected: each job gets its own runner,
# and so its own tree.

case "${1:-all}" in
    24)   test_family_24 ;;
    24-1) test_family_24_part_1 ;;
    24-2) test_family_24_part_2 ;;
    28)   test_family_28 ;;
    28-1) test_family_28_part_1 ;;
    28-2) test_family_28_part_2 ;;
    32)   test_family_32 ;;
    40)   test_family_40 ;;
    all)  test_family_40; test_family_28; test_family_24; test_family_32 ;;
    -h|--help) usage; exit 0 ;;
    *)    echo "Unknown socket size '$1'" >&2; usage; exit 1 ;;
esac
