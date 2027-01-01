// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! `firmware inspect`.

use onerom_app::BoardSize;
use onerom_config::fw::FirmwareVersion;
use onerom_config::hw::Board;
use onerom_metadata::FlashRegions;

use super::{command_of, failed};
use crate::args::Commands;
use crate::args::firmware::FirmwareCommands;
use crate::firmware::cmd_inspect;
use crate::test_board::{
    base_firmware, image_2364, image_2364_version, image_addr_mon, image_data_slew_drive,
    image_file, image_overrides, original_image,
};

/// Prints the transcript of `line`, which starts `onerom firmware inspect` and
/// refers to `image.bin`, with `image` in `image.bin`. There isn't a One ROM
/// connected.
async fn inspect(line: &str, image: &[u8]) {
    println!("$ {line}");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("image.bin");
    std::fs::write(&path, image).unwrap();
    let words: Vec<String> = line
        .split_whitespace()
        .map(|word| match word {
            "image.bin" => path.display().to_string(),
            word => word.to_string(),
        })
        .collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let (command, options) = command_of(&words);
    let Commands::Firmware(firmware) = command else {
        panic!("not firmware");
    };
    let FirmwareCommands::Inspect(args) = firmware.command else {
        panic!("not firmware inspect");
    };
    if let Err(e) = cmd_inspect(&options, &args).await {
        failed(e);
    }
}

/// Prints the transcript of inspecting `image`, then of inspecting it with
/// `--verbose`.
async fn inspect_both(image: &[u8]) {
    inspect("onerom firmware inspect --firmware image.bin", image).await;
    println!();
    inspect(
        "onerom firmware inspect --firmware image.bin --verbose",
        image,
    )
    .await;
}

#[test]
fn help() {
    super::help(&["onerom", "firmware", "inspect", "--help"]);
}

/// An image built for an M fire-40-a with v0.8.0 firmware, holding two single
/// 27C400 chip sets.
#[tokio::test]
async fn a_built_image() {
    inspect_both(&image_file(BoardSize::M, 2).await).await;
}

/// A fire-24-f image with SEL_C and X1 reserved.
#[tokio::test]
async fn an_image_with_reserved_pins() {
    inspect_both(&image_2364(1, &["sel_c", "x1"]).await).await;
}

/// An image built for an M fire-40-a with v0.8.0 firmware, holding two single
/// 27C400 chip sets. Set 0 has the Status LED off, a CPU frequency, standby
/// at boot and force-16-bit.
#[tokio::test]
async fn an_image_with_firmware_overrides() {
    let overrides = serde_json::json!({
        "led": { "enabled": false },
        "fire": { "cpu_freq": "200MHz", "standby": true, "force_16_bit": true },
    });
    inspect(
        "onerom firmware inspect --firmware image.bin",
        &image_overrides(overrides).await,
    )
    .await;
}

/// A fire-24-f image with v0.8.1 firmware whose address monitor minimum
/// CS-active time is set globally and for slot 0.
#[tokio::test]
async fn an_image_with_addr_mon_min_cs_act_ns() {
    inspect_both(&image_addr_mon(Some(140), &[Some(300), None]).await).await;
}

/// A fire-24-f image with v0.8.1 firmware whose address monitor minimum
/// CS-active time is set globally to 141ns. It's stored rounded up to 150ns.
#[tokio::test]
async fn an_image_with_addr_mon_min_cs_act_ns_rounded_up() {
    inspect(
        "onerom firmware inspect --firmware image.bin",
        &image_addr_mon(Some(141), &[None]).await,
    )
    .await;
}

/// A fire-24-f image with v0.8.3 firmware whose data pin slew rate and drive
/// strength are set globally. Slot 0 sets both, slot 1 sets the drive strength
/// and slot 2 sets neither.
#[tokio::test]
async fn an_image_with_data_slew_and_drive() {
    let slots = [
        serde_json::json!({ "data_slew": "fast", "data_drive": "12mA" }),
        serde_json::json!({ "data_drive": "8mA" }),
        serde_json::json!({}),
    ];
    let global = serde_json::json!({ "data_slew": "slow", "data_drive": "2mA" });
    inspect_both(&image_data_slew_drive(global, &slots).await).await;
}

/// Base firmware doesn't contain metadata.
#[tokio::test]
async fn base_firmware_alone() {
    for minor in [8, 9] {
        inspect_both(&base_firmware(minor)).await;
    }
}

#[tokio::test]
async fn a_v0_9_0_image() {
    let version = FirmwareVersion::new(0, 9, 0, 0);
    let sets = ["single", "banked"];
    inspect_both(&image_2364_version(version, Board::Fire24F, &sets, &[]).await).await;
}

/// A built image cut off part way through its metadata.
#[tokio::test]
async fn an_image_cut_off_in_its_metadata() {
    let mut image = image_file(BoardSize::M, 1).await;
    let regions = FlashRegions::new(FirmwareVersion::new(0, 8, 0, 0));
    image.truncate(regions.metadata.start as usize + 0x100);
    inspect("onerom firmware inspect --firmware image.bin", &image).await;
}

/// A fire-24-e's v0.6.0 firmware, from before v0.7.0, without ROM sets.
#[tokio::test]
async fn firmware_from_before_0_7_0() {
    inspect(
        "onerom firmware inspect --firmware image.bin",
        &original_image(),
    )
    .await;
}
