#!/usr/bin/env bash
set -e

cd rust
echo "Generating documentation for Rust crates..."

# airfrog-cli brings in the published onerom-config, so the name alone is
# ambiguous. This is the workspace's copy.
ONEROM_CONFIG=$(cargo pkgid --manifest-path config/Cargo.toml)

# A representative config/board for the crates that embed the firmware emulator
# (its build.rs requires CONFIG/BOARD), mirroring ci/rust-lint.sh.  The choice is
# arbitrary - rustdoc checks the documentation, not this configuration.
EMU_CONFIG=onerom-config/test-0.json
EMU_BOARD=fire-24-a

echo "Generating documentation for onerom-app..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-app --no-deps

echo "Generating documentation for onerom..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom --no-deps

echo "Generating documentation for onerom-cli..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-cli --no-deps

echo "Generating documentation for onerom-config..."
RUSTDOCFLAGS="-D warnings" cargo doc -p "$ONEROM_CONFIG" --no-deps

echo "Generating documentation for onerom-database..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-database --no-deps

echo "Generating documentation for doc-gen..."
RUSTDOCFLAGS="-D warnings" cargo doc -p doc-gen --no-deps

echo "Generating documentation for onerom-fw..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-fw --no-deps

echo "Generating documentation for fw-config-gen..."
RUSTDOCFLAGS="-D warnings" cargo doc -p fw-config-gen --no-deps

echo "Generating documentation for onerom-fw-driver..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-fw-driver --no-deps

echo "Generating documentation for onerom-fw-geometry..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-fw-geometry --no-deps

echo "Generating documentation for onerom-fw-parser..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-fw-parser --no-deps

echo "Generating documentation for onerom-gen..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-gen --no-deps

echo "Generating documentation for onerom-metadata..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-metadata --no-deps

echo "Generating documentation for onerom-metadata-gen..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-metadata-gen --no-deps

echo "Generating documentation for onerom-lab-bus..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-lab-bus --no-deps

echo "Generating documentation for onerom-lab-metadata..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-lab-metadata --no-deps

echo "Generating documentation for onerom-lab-parser..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-lab-parser --no-deps

echo "Generating documentation for onerom-protocol..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-protocol --no-deps

echo "Generating documentation for onerom-rbcp-host..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-rbcp-host --no-deps

echo "Generating documentation for schema-gen..."
RUSTDOCFLAGS="-D warnings" cargo doc -p schema-gen --no-deps

echo "Generating documentation for onerom-signing-server..."
RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-signing-server --no-deps

# These embed the firmware emulator, so they need CONFIG/BOARD and build the
# firmware C.  They are documented last: they are the slow ones, and until now
# they were not documented at all, which is how broken doc links accumulated in
# them unnoticed.
echo "Generating documentation for onerom-fw-emulator..."
CONFIG="$EMU_CONFIG" BOARD="$EMU_BOARD" \
    RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-fw-emulator --no-deps

echo "Generating documentation for onerom-fw-tester..."
CONFIG="$EMU_CONFIG" BOARD="$EMU_BOARD" \
    RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-fw-tester --no-deps

echo "Generating documentation for the plugin testers..."
CONFIG="$EMU_CONFIG" BOARD="$EMU_BOARD" \
    RUSTDOCFLAGS="-D warnings" cargo doc -p onerom-plugin-tester -p onerom-rbcp-tester -p onerom-usb-tester --no-deps

# The Studio v2 prototypes are their own workspace, so a cargo command here does
# not reach them.  Gated so they keep building as the crates they use move.
echo "Generating documentation for the Studio v2 prototypes..."
( cd ../prototypes/studiov2 \
    && RUSTDOCFLAGS="-D warnings" cargo doc --no-deps )
