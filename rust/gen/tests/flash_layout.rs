// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Tests the flash layout and plugin API version before and from firmware v0.9.0.

use onerom_config::chip::ChipType;
use onerom_config::fw::{FirmwareProperties, FirmwareVersion, ServeAlg};
use onerom_config::hw::{Board, BoardSize};
use onerom_config::mcu::{Family, Variant};
use onerom_gen::{Builder, Error, FileData};
use onerom_metadata::{
    DeviceMemoryView, Generations, OVERRIDE1_BOOT_SLOT, OneromMetadataHeader,
    PLUGIN_HEADER_BOOT_SLOT_ADDR_OFFSET, PLUGIN_HEADER_OVERRIDES1_OFFSET,
};

const KB: u32 = 1024;

/// Expected flash layout. Uses literals as released firmware can't change.
struct Layout {
    version: FirmwareVersion,
    api_version: u32,
    metadata: u32,
    metadata_len: usize,
    system_plugin: u32,
    user_plugin: u32,
    /// Space for slots on the first flash chip.
    space: u32,
}

const OLD: Layout = Layout {
    version: FirmwareVersion::new(0, 8, 999, 0),
    api_version: 1,
    metadata: 0x1000_C000,
    metadata_len: 0x4000,
    system_plugin: 0x1001_0000,
    user_plugin: 0x1002_0000,
    space: 1984 * KB,
};

const NEW: Layout = Layout {
    version: FirmwareVersion::new(0, 9, 0, 0),
    api_version: 2,
    metadata: 0x1001_8000,
    metadata_len: 0x6000,
    system_plugin: 0x1002_0000,
    user_plugin: 0x1003_0000,
    space: 1920 * KB,
};

/// One set per chip type. Set n's file is `f{n}.bin`.
fn config(chip_types: &[&str]) -> String {
    let sets: Vec<String> = chip_types
        .iter()
        .enumerate()
        .map(|(n, chip_type)| {
            format!(
                r#"{{ "type": "single", "chips": [{{ "file": "f{n}.bin", "type": "{chip_type}" }}] }}"#
            )
        })
        .collect();
    format!(
        r#"{{ "version": 1, "description": "flash layout", "chip_sets": [{}] }}"#,
        sets.join(",")
    )
}

fn plugin(api_version: u32) -> Vec<u8> {
    let mut image = vec![0; 256];
    image[..4].copy_from_slice(b"ORA ");
    image[4..8].copy_from_slice(&api_version.to_le_bytes());
    image
}

/// Builds one set per chip type for a Fire32B. `plugin` is used for every plugin.
fn build(
    version: FirmwareVersion,
    size: BoardSize,
    chip_types: &[&str],
    plugin: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let mut builder = Builder::from_json(version, Family::Rp2350, &config(chip_types)).unwrap();
    for (n, chip_type) in chip_types.iter().enumerate() {
        let data = match *chip_type {
            "27C040" => vec![n as u8; 512 * 1024],
            "27C010" => vec![n as u8; 128 * 1024],
            "27C512" => vec![n as u8; 64 * 1024],
            _ => plugin.to_vec(),
        };
        builder.add_file(FileData::new(n, data)).unwrap();
    }
    let props = FirmwareProperties::new(
        version,
        Board::Fire32B,
        Variant::RP2350,
        ServeAlg::Default,
        false,
    )
    .unwrap()
    .with_board_size(size);
    builder.build(props)
}

/// Each slot's data address in `metadata`.
fn slot_addresses(layout: &Layout, metadata: &[u8]) -> Vec<u32> {
    let view = DeviceMemoryView::new(metadata, layout.metadata);
    OneromMetadataHeader::parse(&view, layout.metadata, Generations::UNKNOWN)
        .unwrap()
        .rom_slots
        .iter()
        .map(|slot| slot.data.addr().unwrap())
        .collect()
}

#[test]
fn the_metadata_and_slots_are_where_the_firmware_reads_them() {
    for layout in [OLD, NEW] {
        let version = layout.version;
        let (metadata, _) = build(version, BoardSize::M, &["27C040"; 2], &[]).unwrap();
        assert_eq!(metadata.len(), layout.metadata_len, "{version}");
        assert_eq!(
            slot_addresses(&layout, &metadata),
            [layout.system_plugin, layout.system_plugin + 512 * KB],
            "{version}"
        );
    }
}

#[test]
fn plugins_are_where_theyre_linked_to_run() {
    let types = ["system_plugin", "user_plugin", "27C010"];
    for layout in [OLD, NEW] {
        let version = layout.version;
        let plugin = plugin(layout.api_version);
        let (metadata, roms) = build(version, BoardSize::M, &types, &plugin).unwrap();
        assert_eq!(
            slot_addresses(&layout, &metadata),
            [
                layout.system_plugin,
                layout.user_plugin,
                layout.user_plugin + 64 * KB
            ],
            "{version}"
        );
        // ROM data starts with the plugins
        for at in [0, 64 * 1024] {
            assert!(roms[at..at + 256] == plugin[..], "{version}: {at:#x}");
        }
    }
}

#[test]
fn a_boot_slot_address_is_in_the_firmwares_plugin_region() {
    let types = ["system_plugin", "27C010"];
    for (layout, other) in [(OLD, NEW), (NEW, OLD)] {
        let version = layout.version;
        for (addr, builds) in [
            (layout.system_plugin, true),
            (layout.system_plugin + 64 * KB - 1, true),
            (layout.system_plugin + 64 * KB, false),
            (layout.system_plugin - 1, false),
            (other.system_plugin, false),
        ] {
            let mut plugin = plugin(layout.api_version);
            plugin[PLUGIN_HEADER_OVERRIDES1_OFFSET] = OVERRIDE1_BOOT_SLOT;
            plugin[PLUGIN_HEADER_BOOT_SLOT_ADDR_OFFSET..][..4].copy_from_slice(&addr.to_le_bytes());
            let result = build(version, BoardSize::M, &types, &plugin);
            assert_eq!(result.is_ok(), builds, "{version} {addr:#x}: {result:?}");
        }
    }
}

/// The config fills the first chip before v0.9.0. v0.9.0 has 64KB less, which is
/// the size of the 27C512.
#[test]
fn a_config_that_filled_the_first_chip_doesnt_fit_with_v0_9_0() {
    let full = [
        "27C040", "27C040", "27C040", "27C010", "27C010", "27C010", "27C512",
    ];
    let sizes = [512, 512, 512, 128, 128, 128, 64];
    let total: u32 = sizes.iter().sum::<u32>() * KB;
    assert_eq!(total, OLD.space);
    assert_eq!(total - 64 * KB, NEW.space);

    let (_, roms) = build(OLD.version, BoardSize::M, &full, &[]).unwrap();
    assert_eq!(roms.len(), OLD.space as usize);

    let error = build(NEW.version, BoardSize::M, &full, &[]).unwrap_err();
    assert!(
        matches!(error, Error::SlotDoesNotFit { slot: 6 }),
        "{error:?}"
    );
    let (_, roms) = build(NEW.version, BoardSize::M, &full[..6], &[]).unwrap();
    assert_eq!(roms.len(), NEW.space as usize);

    // It fits on an L board's second chip
    let (metadata, roms) = build(NEW.version, BoardSize::L, &full, &[]).unwrap();
    assert_eq!(slot_addresses(&NEW, &metadata)[6], 0x1100_0000);
    assert_eq!(roms.len(), (NEW.space + 64 * KB) as usize);
}

/// Uses standby slots without images, as they only use metadata.
#[test]
fn metadata_too_large_for_its_region_fails_with_the_regions_size() {
    let build = |layout: &Layout, sets: usize| {
        let sets: Vec<String> = (0..sets)
            .map(|n| {
                format!(
                    r#"{{ "type": "single",
                        "chips": [{{ "label": "{n:0>100}", "type": "2364", "cs1": "active_low" }}],
                        "firmware_overrides": {{ "fire": {{ "standby": true }} }} }}"#
                )
            })
            .collect();
        let json = format!(
            r#"{{ "version": 1, "description": "metadata", "chip_sets": [{}] }}"#,
            sets.join(",")
        );
        let builder = Builder::from_json(layout.version, Family::Rp2350, &json).unwrap();
        let props = FirmwareProperties::new(
            layout.version,
            Board::Fire24F,
            Variant::RP2350,
            ServeAlg::Default,
            false,
        )
        .unwrap();
        builder.build(props)
    };
    // The most slots that fit
    let most = |layout: &Layout| {
        let failed = (1..=255).find(|&sets| match build(layout, sets) {
            Ok((metadata, _)) => {
                assert_eq!(metadata.len(), layout.metadata_len);
                false
            }
            Err(Error::MetadataOverflow { size }) => {
                assert_eq!(size, layout.metadata_len, "{}", layout.version);
                true
            }
            Err(error) => panic!("{}: {sets} sets: {error:?}", layout.version),
        });
        failed.unwrap_or_else(|| panic!("{}: 255 slots fit", layout.version)) - 1
    };
    let (old, new) = (most(&OLD), most(&NEW));
    assert!(new > old, "{new} slots with v0.9.0, {old} before");
}

#[test]
fn a_plugin_with_another_api_version_fails() {
    for (layout, other) in [(OLD, NEW), (NEW, OLD)] {
        let version = layout.version;
        for (plugin_type, types) in [
            (ChipType::SystemPlugin, &["system_plugin", "27C010"][..]),
            (
                ChipType::UserPlugin,
                &["system_plugin", "user_plugin", "27C010"][..],
            ),
        ] {
            let mut builder = Builder::from_json(version, Family::Rp2350, &config(types)).unwrap();
            for (n, chip_type) in types.iter().enumerate() {
                let api_version = if n + 2 == types.len() {
                    other.api_version
                } else {
                    layout.api_version
                };
                let data = match *chip_type {
                    "27C010" => vec![0; 128 * 1024],
                    _ => plugin(api_version),
                };
                builder.add_file(FileData::new(n, data)).unwrap();
            }
            let props = FirmwareProperties::new(
                version,
                Board::Fire32B,
                Variant::RP2350,
                ServeAlg::Default,
                false,
            )
            .unwrap();
            let error = builder.build(props).unwrap_err();
            let Error::PluginForOtherFirmware {
                plugin_type: failed,
                error: text,
                ..
            } = &error
            else {
                panic!("{version}: {error:?}");
            };
            assert_eq!(*failed, plugin_type, "{version}");
            for value in [
                format!("version is {}", other.api_version),
                format!("{version} requires version {}", layout.api_version),
            ] {
                assert!(text.contains(&value), "{version}: {text}");
            }
        }
    }
}

#[test]
fn a_plugin_that_requires_later_firmware_is_for_other_firmware() {
    let types = ["system_plugin", "27C010"];
    let build = |image: &[u8]| {
        let mut builder = Builder::from_json(NEW.version, Family::Rp2350, &config(&types)).unwrap();
        builder.add_file(FileData::new(0, image.to_vec())).unwrap();
        builder
            .add_file(FileData::new(1, vec![0; 128 * 1024]))
            .unwrap();
        let props = FirmwareProperties::new(
            NEW.version,
            Board::Fire32B,
            Variant::RP2350,
            ServeAlg::Default,
            false,
        )
        .unwrap();
        builder.build(props).unwrap_err()
    };

    let mut later = plugin(NEW.api_version);
    // Minimum firmware version 0.9.1
    later[24..30].copy_from_slice(&[0, 0, 9, 0, 1, 0]);
    let error = build(&later);
    assert!(
        matches!(error, Error::PluginForOtherFirmware { .. }),
        "{error:?}"
    );

    let mut magic = plugin(NEW.api_version);
    magic[0] = 0;
    for image in [&magic[..], &magic[..128]] {
        let error = build(image);
        assert!(
            matches!(error, Error::InvalidPluginImage { .. }),
            "{error:?}"
        );
    }
}
