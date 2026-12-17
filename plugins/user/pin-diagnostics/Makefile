# Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
#
# MIT License
#
# Pin diagnostics plugin Makefile
#
# Usage:
#   make

PLUGIN_NAME := user/pin-diagnostics
PLUGIN_SRC := src/pin_diagnostics_main.c
PLUGIN_TYPE := USER

BUILD_DIR := build
ORA_DIR := ../../../firmware/ora

PLUGIN_MK := $(ORA_DIR)/plugin.mk

PIN_MAP_GEN := gen-pin-map
PIN_MAP := $(BUILD_DIR)/pin_map.h

.PHONY: help all plugin clean distclean

all: plugin

# min-pagesize=0 allows the read of the bootrom version, at address 0x10.
#
# plugin.mk compiles the first file in SRC.  The pin map is there so a change to
# it rebuilds the plugin.
plugin: $(PIN_MAP)
	@echo "Building $(PLUGIN_NAME) plugin in $@..."
	@$(MAKE) -f $(PLUGIN_MK) \
		SRC="$(CURDIR)/$(PLUGIN_SRC) $(CURDIR)/$(PIN_MAP)" \
		BUILD_DIR=$(CURDIR)/$(BUILD_DIR) \
		ORA_INCLUDE=$(CURDIR)/$(ORA_DIR) \
		EXTRA_C_FLAGS="-I $(CURDIR)/$(BUILD_DIR) --param=min-pagesize=0" \
		PLUGIN_TYPE=$(PLUGIN_TYPE)

$(PIN_MAP): $(PIN_MAP_GEN)/src/main.rs $(PIN_MAP_GEN)/Cargo.toml
	@echo "Generating $@..."
	@mkdir -p $(BUILD_DIR)
	@cargo run --quiet --manifest-path $(PIN_MAP_GEN)/Cargo.toml \
		--target-dir $(BUILD_DIR)/$(PIN_MAP_GEN) > $@.tmp
	@mv $@.tmp $@

# Cargo.lock is removed so a clean build uses the latest published onerom-config.
clean:
	@echo "Cleaning all build artifacts..."
	@rm -fr $(BUILD_DIR) $(PIN_MAP_GEN)/Cargo.lock

distclean: clean

help:
	@echo "Usage:"
	@echo "  make            - build plugin"
	@echo "  make distclean  - remove all build artifacts"
