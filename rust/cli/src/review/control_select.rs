// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! `control select`.

use onerom_cli::Error;

use super::{command_of, help, written_failure};
use crate::control::{overwrite_warning, serving_line};

/// A running fire-24-f's line. It's written from `Device`'s `Display`.
fn running(version: &str) -> String {
    format!("One ROM Fire 24 F - Firmware: {version} State: Running Serial: DE3F9C232F655B6B")
}

#[test]
fn helps() {
    help(&["onerom", "control", "select", "--help"]);
}

/// Success prints nothing unless `--verbose` is provided.
#[test]
fn switched() {
    for line in [
        "onerom control select --slot 2",
        "onerom control select --slot 2 --verbose",
        "onerom control select --slot 2 --allow-mismatch --verbose",
    ] {
        println!("$ {line}");
        let (_, options) = command_of(&line.split_whitespace().collect::<Vec<_>>());
        if options.verbose {
            println!("{}", serving_line(2));
        }
        println!();
    }
}

/// One ROM has one RAM slot and `--allow-overwrite` is provided.
#[test]
fn copied_over_the_image_served() {
    for line in [
        "onerom control select --slot 2 --allow-overwrite",
        "onerom control select --slot 2 --allow-overwrite --verbose",
    ] {
        println!("$ {line}");
        let (_, options) = command_of(&line.split_whitespace().collect::<Vec<_>>());
        println!("{}", overwrite_warning());
        if options.verbose {
            println!("{}", serving_line(2));
        }
        println!();
    }
}

/// SERVE_SLOT fails with INVALID_ARG.
#[test]
fn a_slot_that_does_not_exist() {
    println!("$ onerom control select --slot 9");
    written_failure(&Error::SlotNotServable(9));
}

/// SERVE_SLOT fails with PRECONDITION_NOT_MET.
#[test]
fn a_slot_served_differently() {
    println!("$ onerom control select --slot 2");
    written_failure(&Error::SlotServedDifferently(2));
}

/// SERVE_SLOT fails with INVALID_DATA.
#[test]
fn a_slot_of_another_size() {
    println!("$ onerom control select --slot 2");
    written_failure(&Error::SlotSizeDiffers(2));
}

/// SERVE_SLOT fails with BUFFER_TOO_SMALL and `--allow-overwrite` isn't
/// provided.
#[test]
fn one_ram_slot() {
    println!("$ onerom control select --slot 2");
    written_failure(&Error::OneRamSlot(2));
}

/// The USB system plugin's GET_CAPS fails as too old or reports extension
/// version 1.2 or earlier.
#[test]
fn a_plugin_that_predates_the_switch() {
    println!("$ onerom control select --slot 2");
    written_failure(&Error::PluginTooOldForSlotSwitch(running("v0.8.1")));
}

/// The USB system plugin reports extension version 1.3 without the feature
/// bit.
#[test]
fn firmware_that_predates_the_switch() {
    println!("$ onerom control select --slot 2");
    written_failure(&Error::FirmwareTooOldForSlotSwitch(running("v0.8.1")));
}
