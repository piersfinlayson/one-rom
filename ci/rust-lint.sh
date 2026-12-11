#!/usr/bin/env bash
set -e

cd rust
echo "Linting Rust crates (rustfmt + clippy)..."

# airfrog-cli brings in the published onerom-config, so the name alone is
# ambiguous. This is the workspace's copy.
ONEROM_CONFIG=$(cargo pkgid --manifest-path config/Cargo.toml)

# A representative config/board so the crates that embed the firmware emulator
# (its build.rs requires CONFIG/BOARD) can be built for linting.  The choice is
# arbitrary - clippy checks the code, not this specific configuration.
EMU_CONFIG=onerom-config/test-0.json
EMU_BOARD=fire-24-a

# Build onerom-config first so its generated modules (src/chip/generated.rs,
# src/hw/generated.rs, and the matching mod.rs files - all git-ignored) exist
# and are rustfmt-formatted at generation time, keeping the fmt check below
# honest.
echo "Building onerom-config (generates formatted source)..."
cargo build -p "$ONEROM_CONFIG"

echo "Checking formatting (cargo fmt)..."
cargo fmt --all -- --check

# Host crates: everything that builds for the host toolchain without the
# firmware emulator.  These are linted together in one pass.
echo "Running clippy (host crates)..."
cargo clippy \
    -p onerom-app \
    -p onerom \
    -p onerom-cli \
    -p "$ONEROM_CONFIG" \
    -p onerom-database \
    -p doc-gen \
    -p onerom-fw \
    -p fw-config-gen \
    -p onerom-fw-driver \
    -p onerom-fw-geometry \
    -p onerom-fw-parser \
    -p onerom-gen \
    -p onerom-metadata \
    -p onerom-lab-bus \
    -p onerom-lab-metadata \
    -p onerom-lab-parser \
    -p onerom-metadata-gen \
    -p onerom-protocol \
    -p onerom-rbcp-host \
    -p onerom-signing-server \
    -p onerom-studio \
    -p schema-gen \
    --all-targets -- -D warnings

# The host pass builds onerom and onerom-cli with their default features,
# Airfrog included.
echo "Running clippy (onerom and onerom-cli without Airfrog)..."
cargo clippy -p onerom -p onerom-cli --no-default-features --all-targets -- -D warnings

# onerom-fw-tester embeds the firmware emulator, so it needs CONFIG/BOARD, and
# onerom-rbcp-tester links against onerom-fw-tester's library.  onerom-plugin-tester
# is the library the testers are built from, and comes in as their dependency.
echo "Running clippy (onerom-fw-tester, onerom-rbcp-tester, onerom-usb-tester)..."
CONFIG="$EMU_CONFIG" BOARD="$EMU_BOARD" \
    cargo clippy -p onerom-fw-tester -p onerom-rbcp-tester -p onerom-usb-tester --all-targets -- -D warnings

# These crates are no_std.  The host has std, so a host build can't catch a
# dependency that pulls it in.  Lab's bare-metal target doesn't have std, so
# they are checked for it.
echo "Running clippy (no_std: onerom-app, onerom-fw-parser, onerom-lab-bus, onerom-lab-parser, onerom-rbcp-host)..."
rustup target add thumbv8m.main-none-eabihf
cargo clippy -p onerom-app -p onerom-fw-parser -p onerom-lab-bus -p onerom-lab-parser -p onerom-rbcp-host \
    --no-default-features --target thumbv8m.main-none-eabihf -- -D warnings

# onerom-lab pins its own nightly toolchain (rust-toolchain.toml) and is a
# binary-only crate that builds for the RP2350 (thumbv8m via its
# .cargo/config.toml).  Lint it from its own directory so that toolchain and
# target apply; add the target first (for the nightly toolchain), mirroring
# lab's build-all.sh.
#
# --no-deps confines this pass to lab's own code.  Without it, clippy also lints
# the workspace crates lab depends on under nightly's lint set rather than
# stable's, so a lint promoted to warn-by-default in nightly fails the build
# over a file the host pass above already covers on stable.  That is not
# hypothetical: it happened to `matches![...]` in onerom-config's build script,
# which is nursery (allow) on stable and warn-by-default on nightly.  All of
# them are linted in the host pass, so nothing loses coverage here.
echo "Running clippy (onerom-lab)..."
( cd lab \
    && rustup target add thumbv8m.main-none-eabihf \
    && cargo clippy --no-deps --bins -- -D warnings )

# onerom-fw-emulator and onerom-lens build for wasm (they compile the firmware
# C to wasm via Emscripten), so they are linted against the wasm target.
echo "Running clippy (wasm: onerom-fw-emulator, onerom-lens)..."
CONFIG="$EMU_CONFIG" BOARD="$EMU_BOARD" \
    cargo clippy -p onerom-fw-emulator -p onerom-lens \
    --target wasm32-unknown-emscripten -- -D warnings

# The Studio v2 prototypes are their own workspace, so a cargo command here does
# not reach them.  Gated so they keep building as the crates they use move.
echo "Linting the Studio v2 prototypes..."
( cd ../prototypes/studiov2 \
    && cargo fmt --all -- --check \
    && cargo clippy --all-targets -- -D warnings )

echo "Rust lint passed."
