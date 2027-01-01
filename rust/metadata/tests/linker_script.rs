// tests/linker_script.rs
//
// Tests the constants generated for the firmware's and plugins' linker scripts.
//
// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
// MIT License

use onerom_config::mcu::RP235X_END_SRAM;
use onerom_metadata::{
    FIRMWARE_SIZE_0_9_0, METADATA_OFFSET_0_9_0, ONEROM_INFO_OFFSET, SYSTEM_PLUGIN_OFFSET_ORA_V2,
    SYSTEM_PLUGIN_RAM_BASE_ADDR_ORA_V2, SYSTEM_PLUGIN_RAM_SIZE_ORA_V2, SYSTEM_PLUGIN_SIZE,
    SYSTEM_PLUGIN_STACK_SIZE_ORA_V2, USER_PLUGIN_OFFSET_ORA_V2, USER_PLUGIN_RAM_BASE_ADDR_ORA_V2,
    USER_PLUGIN_RAM_SIZE_ORA_V2, USER_PLUGIN_SIZE, USER_PLUGIN_STACK_SIZE_ORA_V2,
};
use onerom_metadata_gen::schema::Schema;
use onerom_metadata_gen::{linker_constants_gen, linker_gen};

/// The linker script places onerom_info_t with this line, and a host reads
/// onerom_info_t at the Rust constant, so both must hold the same number.
#[test]
fn the_fragment_defines_onerom_info_offset() {
    let schema = Schema::parse(include_str!("../metadata_schema.toml"))
        .expect("the shipped schema should have been accepted");
    let fragment = linker_gen::generate(&schema);
    let line = format!("ONEROM_INFO_OFFSET = {ONEROM_INFO_OFFSET:#X};");
    assert!(
        fragment.contains(&line),
        "the fragment carries no '{line}':\n{fragment}"
    );
}

#[test]
fn the_fragment_defines_the_v0_9_0_regions() {
    let schema = Schema::parse(include_str!("../metadata_schema.toml"))
        .expect("the shipped schema should have been accepted");
    let fragment = linker_gen::generate(&schema);
    for line in [
        format!("FIRMWARE_SIZE_0_9_0 = {FIRMWARE_SIZE_0_9_0:#X};"),
        format!("METADATA_OFFSET_0_9_0 = {METADATA_OFFSET_0_9_0:#X};"),
        format!("SYSTEM_PLUGIN_RAM_BASE_ADDR_ORA_V2 = {SYSTEM_PLUGIN_RAM_BASE_ADDR_ORA_V2:#X};"),
        format!("USER_PLUGIN_RAM_BASE_ADDR_ORA_V2 = {USER_PLUGIN_RAM_BASE_ADDR_ORA_V2:#X};"),
    ] {
        assert!(
            fragment.contains(&line),
            "the fragment doesn't contain '{line}':\n{fragment}"
        );
    }
}

#[test]
fn the_plugins_ram_is_the_top_of_ram() {
    assert_eq!(
        SYSTEM_PLUGIN_RAM_BASE_ADDR_ORA_V2 as usize + SYSTEM_PLUGIN_RAM_SIZE_ORA_V2,
        USER_PLUGIN_RAM_BASE_ADDR_ORA_V2 as usize
    );
    assert_eq!(
        USER_PLUGIN_RAM_BASE_ADDR_ORA_V2 as usize + USER_PLUGIN_RAM_SIZE_ORA_V2,
        RP235X_END_SRAM as usize
    );
}

#[test]
fn the_plugins_ram_has_space_for_data_below_the_stack() {
    assert_eq!(
        SYSTEM_PLUGIN_RAM_SIZE_ORA_V2 - SYSTEM_PLUGIN_STACK_SIZE_ORA_V2,
        2048
    );
    assert_eq!(
        USER_PLUGIN_RAM_SIZE_ORA_V2 - USER_PLUGIN_STACK_SIZE_ORA_V2,
        512
    );
}

/// The plugin regions reach a plugin's linker script through the plugin-facing
/// fragment, so its numbers must match the Rust constants.  A constant outside
/// the plugin API must not reach the file at all.
#[test]
fn the_plugin_fragment_defines_the_plugin_regions() {
    let schema = Schema::parse(include_str!("../metadata_schema.toml"))
        .expect("the shipped schema should have been accepted");
    let fragment = linker_constants_gen::generate(&schema);

    for line in [
        format!("ORA_SYSTEM_PLUGIN_OFFSET = {SYSTEM_PLUGIN_OFFSET_ORA_V2:#X};"),
        format!("ORA_SYSTEM_PLUGIN_SIZE = {SYSTEM_PLUGIN_SIZE:#X};"),
        format!("ORA_SYSTEM_PLUGIN_RAM_BASE_ADDR = {SYSTEM_PLUGIN_RAM_BASE_ADDR_ORA_V2:#X};"),
        format!("ORA_SYSTEM_PLUGIN_RAM_SIZE = {SYSTEM_PLUGIN_RAM_SIZE_ORA_V2:#X};"),
        format!("ORA_SYSTEM_PLUGIN_STACK_SIZE = {SYSTEM_PLUGIN_STACK_SIZE_ORA_V2:#X};"),
        format!("ORA_USER_PLUGIN_OFFSET = {USER_PLUGIN_OFFSET_ORA_V2:#X};"),
        format!("ORA_USER_PLUGIN_SIZE = {USER_PLUGIN_SIZE:#X};"),
        format!("ORA_USER_PLUGIN_RAM_BASE_ADDR = {USER_PLUGIN_RAM_BASE_ADDR_ORA_V2:#X};"),
        format!("ORA_USER_PLUGIN_RAM_SIZE = {USER_PLUGIN_RAM_SIZE_ORA_V2:#X};"),
        format!("ORA_USER_PLUGIN_STACK_SIZE = {USER_PLUGIN_STACK_SIZE_ORA_V2:#X};"),
    ] {
        assert!(
            fragment.contains(&line),
            "the plugin fragment doesn't contain '{line}':\n{fragment}"
        );
    }

    for (name, _) in fragment.lines().filter_map(|l| l.split_once(" = ")) {
        assert!(
            schema.ora_linker_constants().any(|c| c.ora_name() == name),
            "the plugin fragment defines {name}, which isn't an ora_api linker_script constant"
        );
    }
}
