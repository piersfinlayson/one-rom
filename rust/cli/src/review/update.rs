// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! `update firmware`, `update slot`, `update add-slot`, `update plugin`,
//! `update boot-slot` and `clone`.
//!
//! Each reads a One ROM and programs it. The cases print the help, the
//! command lines that fail to parse before a One ROM is looked for, and the
//! lines and errors these commands add to `program`'s, written from the code.

use std::path::Path;

use onerom_app::{BoardSize, ReadBack, RecoveryProblem, published_plugins, read_back_file};
use onerom_cli::Error;
use onerom_cli::error::clone_destination_warning;
use onerom_cli::image::parse_firmware;
use onerom_cli::plugin::PluginType;
use onerom_cli::read_back::{device_read_back_error, inline_files};
use onerom_cli::slot::{check_slot_chip_types, parse_slots};
use onerom_cli::usb::{FLASH_BASE, RAM_BASE};
use onerom_config::fw::FirmwareVersion;
use onerom_config::hw::Board;
use onerom_config::mcu::Variant;
use onerom_fw::net::Releases;
use onerom_fw_parser::readers::MemoryReader;
use onerom_fw_parser::{Parser, SDRR_INFO_FW_OFFSET};
use onerom_gen::SizeHandling;
use onerom_metadata::{
    ONEROM_INFO_MAJOR_VERSION_OFFSET, ONEROM_INFO_MINOR_VERSION_OFFSET,
    ONEROM_INFO_PATCH_VERSION_OFFSET,
};

use super::{command_of, failed, refused_lines, written_failure};
use crate::args::Commands;
use crate::firmware::{build_rom_image, resolve_release};
use crate::test_board::{
    Files, HOST_CONTROL_URL, IMAGE_2364, NoFetch, USB_URL, base_firmware, firmware_releases,
    image_2364_sets, image_2364_version, image_file, image_with_plugins,
    image_with_plugins_version, image_with_usb, inline_plugin, plugin_catalogue, published_plugin,
    published_plugin_for, stub_plugin,
};
use crate::update::{
    Command, add_slots, boot_slot_line, boot_slot_value, build_failure, build_with,
    check_recovered, clone_config, firmware_config, firmware_failure, plugin_config, read_source,
    source_error,
};
use onerom_cli::update::{SlotImage, firmware_change, plugin_changes, replace_rom};

async fn read_back() -> ReadBack {
    let image = image_2364_sets(Board::Fire24F, &["single", "single", "banked"], &[]).await;
    read_back_file(&image).await.unwrap()
}

#[test]
fn help() {
    for command in ["firmware", "slot", "add-slot", "plugin", "boot-slot"] {
        super::help(&["onerom", "update", command, "--help"]);
        println!();
    }
    super::help(&["onerom", "clone", "--help"]);
}

#[test]
fn refused() {
    refused_lines(&[
        "onerom update firmware --version 0.8.1 --base-firmware base.bin",
        "onerom update slot --slot 0",
        "onerom update slot --image kernal.bin",
        "onerom update add-slot",
        "onerom update plugin",
        "onerom update boot-slot",
        "onerom update boot-slot --slot 2 --clear",
        "onerom clone --from E126C9F97C10ADAC",
    ]);
}

/// A rebuild that moves the firmware or a published plugin to another release
/// prints a line for it before programming.
#[tokio::test]
async fn the_firmware_and_a_plugin_move_to_another_release() {
    println!("$ onerom update firmware --version 0.8.1");
    let release = |patch| FirmwareVersion::new(0, 8, patch, 0);
    if let Some(line) = firmware_change(Some(release(0)), release(1)) {
        println!("~ {line}");
    }
    let before = published_plugins(&parse_firmware(&image_with_usb("0.3.1").await).await);
    let after = published_plugins(&parse_firmware(&image_with_usb("0.3.2").await).await);
    for line in plugin_changes(&before, &after) {
        println!("~ {line}");
    }
    println!("~ Programming device - DO NOT DISCONNECT");
    println!("~ Programming complete");
}

/// A rebuild would lose each of these settings, so it fails without `--force`.
#[tokio::test]
async fn a_setting_that_isnt_recognised() {
    let image = image_2364_sets(Board::Fire24F, &["single"; 4], &[]).await;
    let read_back = read_back_file(&image).await.unwrap();
    for problems in [
        vec![RecoveryProblem::ChipSelect { set: 3 }],
        vec![RecoveryProblem::Override {
            set: 1,
            name: "vreg",
        }],
        vec![
            RecoveryProblem::NewerMetadata,
            RecoveryProblem::Newer {
                set: Some(1),
                name: None,
            },
        ],
        vec![
            RecoveryProblem::Newer {
                set: None,
                name: Some("data_slew"),
            },
            RecoveryProblem::Newer {
                set: None,
                name: None,
            },
        ],
    ] {
        let mut read_back = read_back.clone();
        read_back.problems = problems;
        println!("$ onerom update slot --slot 0 --image kernal.bin");
        written_failure(&check_recovered(&read_back, Command::Update, false).unwrap_err());
        println!();
        println!("$ onerom update slot --slot 0 --image kernal.bin --force");
        check_recovered(&read_back, Command::Update, true).unwrap();
        println!();
    }
}

/// The One ROM's firmware is from a newer tool. It isn't known whether it has
/// a setting that isn't recognised.
#[tokio::test]
async fn a_newer_tool() {
    let image = image_2364_sets(Board::Fire24F, &["single"], &[]).await;
    let mut read_back = read_back_file(&image).await.unwrap();
    read_back.problems.push(RecoveryProblem::NewerMetadata);
    println!("$ onerom update slot --slot 0 --image kernal.bin");
    check_recovered(&read_back, Command::Update, false).unwrap();
    println!();
    println!("$ onerom clone --from E126C9F97C10ADAC --to FC9D67248E8E8023");
    check_recovered(&read_back, Command::Clone, false).unwrap();
}

/// The One ROM's firmware and new.bin's are v0.10.0, which is too new to parse.
#[tokio::test]
async fn newer_firmware() {
    let image = image_2364_sets(Board::Fire24F, &["single"], &[]).await;
    let flash = with_version(image, FirmwareVersion::new(0, 10, 0, 0));
    // The error reading back a One ROM whose flash holds `flash`.
    let device_error = async || {
        let mut reader = MemoryReader::new(flash.clone(), FLASH_BASE);
        let parsed = Parser::with_base_flash_address(&mut reader, FLASH_BASE, RAM_BASE)
            .parse_device()
            .await;
        let e = onerom_app::read_back(&parsed, &mut reader, None)
            .await
            .unwrap_err();
        device_read_back_error(e)
    };

    println!("$ onerom update slot --slot 0 --image kernal.bin");
    written_failure(&device_error().await);
    println!();

    let dir = tempfile::tempdir().unwrap();
    let new = dir.path().join("new.bin");
    std::fs::write(&new, base_firmware(10)).unwrap();
    clone_from(&new, "new.bin").await;
    println!();

    println!("$ onerom clone --from E126C9F97C10ADAC --to FC9D67248E8E8023");
    written_failure(&source_error(device_error().await));
}

/// `image` with `version` in its `onerom_info_t`.
fn with_version(mut image: Vec<u8>, version: FirmwareVersion) -> Vec<u8> {
    let info = SDRR_INFO_FW_OFFSET as usize;
    for (offset, value) in [
        (ONEROM_INFO_MAJOR_VERSION_OFFSET, version.major()),
        (ONEROM_INFO_MINOR_VERSION_OFFSET, version.minor()),
        (ONEROM_INFO_PATCH_VERSION_OFFSET, version.patch()),
    ] {
        image[info + offset..info + offset + 2].copy_from_slice(&value.to_le_bytes());
    }
    image
}

/// Prints the transcript of `onerom clone --from <from>`, which is `shown`
/// on the command line, as far as reading `from` back. `from` isn't a
/// connected One ROM's serial number.
async fn clone_from(from: &Path, shown: &str) {
    println!("$ onerom clone --from {shown} --to FC9D67248E8E8023");
    let from = from.to_string_lossy();
    let (command, options) = command_of(&[
        "onerom",
        "clone",
        "--from",
        &from,
        "--to",
        "FC9D67248E8E8023",
    ]);
    let Commands::Clone(args) = command else {
        panic!("not clone");
    };
    match read_source(&options, &args.from, async || Vec::new()).await {
        Ok(_) => println!("~ reads"),
        Err(e) => failed(e.to_string().replace(&*from, shown)),
    }
}

/// A slot, an unsupported chip type, a plugin and a second slot with turbo boot.
#[tokio::test]
async fn adding_a_slot() {
    let spec = "file=basic.bin,type=2364,cs1=active-low";
    println!("$ onerom update add-slot --slot {spec}");
    println!("~ Programming device - DO NOT DISCONNECT");
    println!("~ Programming complete");
    println!();

    let read_back = read_back().await;
    for spec in [
        "file=basic.bin,type=27C400",
        "file=usb.bin,type=SystemPlugin",
    ] {
        println!("$ onerom update add-slot --slot {spec}");
        let (board, version) = (&read_back.board, &read_back.version);
        let error = parse_slots(&[spec.to_string()], board).and_then(|slots| {
            check_slot_chip_types(&slots, board, version)?;
            add_slots(&read_back, &slots)
        });
        failed(error.unwrap_err());
        println!();
    }

    println!("$ onerom update add-slot --slot {spec}");
    let image = image_2364_sets(Board::Fire24F, &["single"], &[]).await;
    let mut read_back = read_back_file(&image).await.unwrap();
    read_back.config.turbo_boot = true;
    let slots = parse_slots(&[spec.to_string()], &read_back.board).unwrap();
    let config = add_slots(&read_back, &slots).unwrap();
    let version = FirmwareVersion::new(0, 8, 0, 0);
    failed(build_failure(Command::Update, &config, version, Board::Fire24F).await);
}

#[test]
fn a_slot_or_chip_it_doesnt_have() {
    println!("$ onerom update slot --slot 7 --image kernal.bin");
    written_failure(&Error::NoSlot { slot: 7, slots: 3 });
    println!();
    println!("$ onerom update slot --slot 2 --image char.bin");
    written_failure(&Error::ChipNeeded { slot: 2, chips: 2 });
}

/// Setting and clearing the boot slot, a slot the One ROM doesn't have and a
/// One ROM whose firmware doesn't support a boot slot.
#[tokio::test]
async fn the_boot_slot() {
    for (line, slot) in [("--slot 2", Some(2)), ("--clear", None)] {
        println!("$ onerom update boot-slot {line}");
        println!("~ Programming device - DO NOT DISCONNECT");
        println!("~ {}", boot_slot_line(slot));
        println!();
    }
    for patch in [2, 1] {
        let version = FirmwareVersion::new(0, 8, patch, 0);
        let image = image_2364_version(version, Board::Fire24F, &["single"; 3], &[]).await;
        println!("$ onerom update boot-slot --slot 7");
        written_failure(&boot_slot_value(&parse_firmware(&image).await, Some(7)).unwrap_err());
        println!();
    }
}

#[test]
fn cloning_a_one_rom_onto_itself() {
    println!("$ onerom clone --from E126C9F97C10ADAC --to E126C9F97C10ADAC");
    written_failure(&Error::CloneOntoItself);
}

/// fire-32-b's releases start at v0.6.13.
#[test]
fn a_version_that_isnt_released_for_the_board() {
    let board = |name: &str| format!(r#"{{ "name": "{name}", "mcus": [{{ "name": "rp2350" }}] }}"#);
    let release = |version: &str, boards: &[&str]| {
        let boards: Vec<String> = boards.iter().map(|name| board(name)).collect();
        format!(
            r#"{{ "version": "{version}", "boards": [{}] }}"#,
            boards.join(", ")
        )
    };
    let json = format!(
        r#"{{ "version": 1, "latest": "0.8.0", "releases": [{}, {}, {}] }}"#,
        release("0.8.0", &["fire-24-a", "fire-32-b"]),
        release("0.6.13", &["fire-24-a", "fire-32-b"]),
        release("0.5.10", &["fire-24-a"]),
    );
    let releases = Releases::from_json(&json).unwrap();
    for version in ["9.9.9", "0.5.10"] {
        println!("$ onerom update firmware --version {version}");
        let version = Some(version.to_string());
        let e =
            resolve_release(&releases, &version, &Board::Fire32B, &Variant::RP2350).unwrap_err();
        failed(e);
        println!();
    }
}

#[test]
fn clone_onto_newer_firmware() {
    let version = FirmwareVersion::new(0, 10, 0, 0);
    println!("$ onerom clone --from old.bin --to FC9D67248E8E8023");
    written_failure(&Error::CloneDestinationTooNew { version });
    println!();
    println!("$ onerom clone --from old.bin --to FC9D67248E8E8023 --force");
    for line in clone_destination_warning(version).lines() {
        println!("~ {line}");
    }
    println!("~ (the clone goes ahead)");
}

/// The source contains the published usb plugin, the unpublished
/// activity.bin and kernal.bin. The clone reuses every slot.
#[tokio::test]
async fn verbose_reused_slots() {
    let line = "onerom --verbose clone --from source.bin --to FC9D67248E8E8023";
    println!("$ {line}");
    let image = image_with_plugins(&[USB_URL, "activity.bin"]).await;
    let read_back = read_back_file(&image).await.unwrap();
    let (_, options) = command_of(&line.split(' ').collect::<Vec<_>>());
    let json = serde_json::to_string(&clone_config(&read_back, None)).unwrap();

    println!("~ (the lines before are unchanged)");
    let (_, _, _, desc) = build_rom_image(
        &options,
        &json,
        read_back.version,
        read_back.board,
        Variant::RP2350,
        BoardSize::M,
        false,
        &NoFetch,
        |_| Ok(()),
        onerom_cli::byte_order::reporter(options.verbose),
    )
    .await
    .unwrap();
    // As `update` and `clone` print it.
    for line in format!("ROM configuration:\n---\n{desc}\n---").lines() {
        println!("~ {line}");
    }
    println!("~ (the lines after are unchanged)");
}

/// usb has a release for v0.9.0 and host-control doesn't. my-plugin.bin isn't
/// published.
#[tokio::test]
async fn a_plugin_that_doesnt_support_the_new_firmware() {
    let old = FirmwareVersion::new(0, 8, 2, 0);
    let new = FirmwareVersion::new(0, 9, 0, 0);
    let (_, Files(mut served)) = published_plugin_for(PluginType::System, "usb", new);
    served.extend(published_plugin(PluginType::User, "host-control").1.0);
    served.push(plugin_catalogue());
    served.push(firmware_releases(&["0.9.0", "0.8.2"]));
    let served = Files(served);
    for (plugins, sources) in [
        ("usb and host-control", &[USB_URL, HOST_CONTROL_URL][..]),
        ("my-plugin.bin", &["my-plugin.bin"][..]),
    ] {
        println!("### a One ROM with {plugins}");
        println!("$ onerom update firmware --version 0.9.0");
        let image = image_with_plugins_version(old, sources).await;
        let read_back = read_back_file(&image).await.unwrap();
        let config = inline_files(&read_back);
        let e = build_with(Command::Update, &config, new, read_back.board, &served)
            .await
            .unwrap_err();
        failed(e);
        println!();
    }
}

/// The fire-24-a is updated to v0.9.0, which has less space. The L fire-40-a is
/// changed to v0.7.3, which only supports M.
#[tokio::test]
async fn a_rom_slot_that_doesnt_fit_the_new_firmware() {
    let v0_8_2 = FirmwareVersion::new(0, 8, 2, 0);
    let v0_9_0 = FirmwareVersion::new(0, 9, 0, 0);
    let v0_7_3 = FirmwareVersion::new(0, 7, 3, 0);
    let fire_24_a = async |sets: usize| {
        image_2364_version(v0_8_2, Board::Fire24A, &vec!["single"; sets], &[]).await
    };
    let l_fire_40_a = image_file(BoardSize::L, 4).await;
    for (image, plugin, version) in [
        (fire_24_a(31).await, false, v0_9_0),
        (fire_24_a(30).await, true, v0_9_0),
        (l_fire_40_a.clone(), false, v0_7_3),
        (l_fire_40_a, true, v0_7_3),
    ] {
        let mut read_back = read_back_file(&image).await.unwrap();
        println!(
            "### {} with firmware {}, {} ROM slots{}",
            read_back.board.name(),
            read_back.version,
            read_back.config.chip_sets.len(),
            if plugin { " and a system plugin" } else { "" }
        );
        if version == v0_9_0 {
            // Avoids a warning about the image select jumpers
            read_back.config.boot_slot = Some(0);
        }
        if plugin {
            read_back.config.insert_chip_set(0, inline_plugin(version));
        }
        println!("$ onerom update firmware --version {version}");
        failed(firmware_failure(&read_back, &[], version).await);
        println!();
    }
}

#[tokio::test]
async fn a_firmware_update_with_a_plugin_of_the_one_roms_own() {
    let v0_8_2 = FirmwareVersion::new(0, 8, 2, 0);
    let v0_9_0 = FirmwareVersion::new(0, 9, 0, 0);
    let image = image_with_plugins_version(v0_8_2, &["my-plugin.bin"]).await;
    let read_back = read_back_file(&image).await.unwrap();
    println!("$ onerom update firmware --version 0.9.0");
    failed(firmware_failure(&read_back, &[], v0_9_0).await);
    println!();

    let dir = tempfile::tempdir().unwrap();
    let spec = |name: &str, plugin_type| {
        let path = dir.path().join(name);
        std::fs::write(&path, stub_plugin(plugin_type, v0_9_0)).unwrap();
        format!("file={}", path.display())
    };
    println!("$ onerom update firmware --version 0.9.0 --plugin file=my-old-plugin.bin");
    let path = dir.path().join("my-old-plugin.bin");
    std::fs::write(&path, stub_plugin(PluginType::System, v0_8_2)).unwrap();
    let old = [format!("file={}", path.display())];
    // Remove the temporary directory from the path
    let e = firmware_failure(&read_back, &old, v0_9_0).await.to_string();
    failed(e.replace(&format!("{}/", dir.path().display()), ""));
    println!();

    println!("$ onerom update firmware --version 0.9.0 --plugin file=my-new-plugin.bin");
    let (config, _) = firmware_config(
        &read_back,
        &[spec("my-new-plugin.bin", PluginType::System)],
        &v0_9_0,
        &onerom_cli::CliFetch,
    )
    .await
    .unwrap();
    let built = build_with(
        Command::Update,
        &config,
        v0_9_0,
        read_back.board,
        &onerom_cli::CliFetch,
    )
    .await;
    match built {
        Ok(_) => {
            if let Some(line) = firmware_change(Some(v0_8_2), v0_9_0) {
                println!("~ {line}");
            }
            println!("~ Programming device - DO NOT DISCONNECT");
            println!("~ Programming complete");
        }
        Err(e) => failed(e),
    }
    println!();

    println!("$ onerom update firmware --plugin file=a.bin --plugin file=b.bin");
    let specs = ["a.bin", "b.bin"].map(|name| spec(name, PluginType::System));
    let e = firmware_config(&read_back, &specs, &v0_9_0, &onerom_cli::CliFetch).await;
    failed(e.unwrap_err());
}

/// The One ROM has standby set in slot 0, which v0.7.3 predates.
#[tokio::test]
async fn a_setting_older_firmware_doesnt_support() {
    println!("$ onerom update firmware --version 0.7.3");
    let mut read_back = read_back().await;
    read_back.config.chip_sets[0].firmware_overrides =
        serde_json::from_str(r#"{ "fire": { "standby": true } }"#).unwrap();
    let version = FirmwareVersion::new(0, 7, 3, 0);
    let e = build_failure(
        Command::Update,
        &inline_files(&read_back),
        version,
        Board::Fire24F,
    )
    .await;
    failed(e);
}

/// kernal.bin is half a 2364.
#[tokio::test]
async fn an_undersized_image() {
    println!("$ onerom update slot --slot 1 --image kernal.bin");
    let dir = tempfile::tempdir().unwrap();
    let kernal = dir.path().join("kernal.bin");
    std::fs::write(&kernal, [0; IMAGE_2364 / 2]).unwrap();
    let config = replace_rom(
        &read_back().await,
        1,
        None,
        SlotImage::File(&kernal.to_string_lossy()),
        &[],
        SizeHandling::None,
    )
    .unwrap();
    let version = FirmwareVersion::new(0, 8, 0, 0);
    let e = build_failure(Command::Update, &config, version, Board::Fire24F).await;
    let prefix = format!("{}/", dir.path().display());
    failed(e.to_string().replace(&prefix, ""));
}

/// usb is a system plugin, and the plugins manifest doesn't list nosuch.
#[tokio::test]
async fn a_plugin_that_isnt_published() {
    let catalogue = r#"{ "version": 1, "plugins": [
        { "name": "usb", "type": "system_plugin", "path": "system/usb" }
    ] }"#;
    let served = Files(vec![(
        "https://images.onerom.org/plugins/plugins.json".to_string(),
        catalogue.as_bytes().to_vec(),
    )]);
    let version = FirmwareVersion::new(0, 8, 0, 0);
    for (n, spec) in ["user/usb", "nosuch"].into_iter().enumerate() {
        if n > 0 {
            println!();
        }
        println!("$ onerom update plugin --plugin {spec}");
        let e = plugin_config(&read_back().await, spec, &version, &served)
            .await
            .unwrap_err();
        failed(e);
    }
}

/// nofile.bin doesn't exist and E126C9F97C10ADAC isn't connected.
#[tokio::test]
async fn a_source_that_isnt_found() {
    let dir = tempfile::tempdir().unwrap();
    clone_from(&dir.path().join("nofile.bin"), "nofile.bin").await;
    println!();
    println!("$ onerom clone --from E126C9F97C10ADAC --to FC9D67248E8E8023");
    written_failure(&Error::DeviceNotFound("E126C9F97C10ADAC".to_string()));
}

/// The destination is a fire-32-b, which doesn't support a 2364.
#[tokio::test]
async fn a_slot_the_destination_doesnt_support() {
    println!("$ onerom clone --from fire-24-f.bin --to FC9D67248E8E8023");
    let config = clone_config(&read_back().await, None);
    let version = FirmwareVersion::new(0, 8, 0, 0);
    let e = build_failure(Command::Clone, &config, version, Board::Fire32B).await;
    failed(e);
}
