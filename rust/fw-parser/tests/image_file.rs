// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Tests for checking an image file's slots against the file's length, and
//! for the smallest board size an image requires.

use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, Waker};

use onerom_config::fw::{FirmwareProperties, FirmwareVersion, ServeAlg};
use onerom_config::hw::{Board, BoardSize};
use onerom_config::mcu::{Family, Variant};
use onerom_fw_parser::readers::MemoryReader;
use onerom_fw_parser::{
    ImageFileError, McuLine, McuStorage, ParsedDevice, Parser, SDRR_INFO_FW_OFFSET, Sdrr,
    SdrrCsState, SdrrInfo, SdrrRomSet, SdrrServe, parse_image_file,
};
use onerom_gen::{Builder, FileData, FlashChips};
use onerom_metadata::{
    FLASH_CS0_BASE_ADDR, FirmwareType, FlashRegions, ONEROM_FAMILY_MAGIC,
    ONEROM_INFO_FIRMWARE_TYPE_OFFSET as TYPE_OFF, ONEROM_INFO_METADATA_OFFSET as METADATA_OFF,
    ONEROM_INFO_VERSION, ONEROM_INFO_VERSION_OFFSET as VERSION_OFF, plugin_api_version,
};

const RP235X_FLASH_BASE: u32 = FLASH_CS0_BASE_ADDR;
const RP235X_RAM_BASE: u32 = 0x2008_0000;

/// Where ROM data starts before v0.9.0
const ROM_DATA_OFFSET: usize = 0x1_0000;

/// Firmware before and after the flash layout changed
const VERSIONS: [FirmwareVersion; 2] = [
    FirmwareVersion::new(0, 8, 0, 0),
    FirmwareVersion::new(0, 9, 0, 0),
];

const KB: usize = 1024;
const MB: usize = 1024 * KB;

/// Runs a future to completion.  The reader is backed by memory and never
/// pends, so one poll always completes.
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("in-memory reader pended"),
    }
}

/// The first chip's addresses on a Fire board.
fn first() -> core::ops::Range<u32> {
    FlashChips::first_for(Variant::RP2350)
}

// ---------------------------------------------------------------------------
// Schema images
// ---------------------------------------------------------------------------

/// A `version` image file for a `size` Fire32B with a single-chip set of each
/// `chip_types` entry, parsed. Returns the device and the file's length.
fn schema_file(
    version: FirmwareVersion,
    size: BoardSize,
    chip_types: &[&str],
) -> (ParsedDevice, usize) {
    let (image, rom_data) = schema_regions(version, size, chip_types);
    let len = image.len() + rom_data.len();
    let mut reader = MemoryReader::new(image, RP235X_FLASH_BASE);
    let device = block_on(
        Parser::with_base_flash_address(&mut reader, RP235X_FLASH_BASE, RP235X_RAM_BASE)
            .parse_device(),
    );
    assert!(
        device
            .as_schema()
            .and_then(|onerom| onerom.metadata())
            .is_some(),
        "the image's metadata should parse"
    );
    (device, len)
}

/// The image file [`schema_file`] parses, as its bytes.
fn schema_file_bytes(version: FirmwareVersion, size: BoardSize, chip_types: &[&str]) -> Vec<u8> {
    let (mut image, rom_data) = schema_regions(version, size, chip_types);
    image.extend(rom_data);
    image
}

/// [`schema_file`]'s image, split where its ROM data starts.
fn schema_regions(
    version: FirmwareVersion,
    size: BoardSize,
    chip_types: &[&str],
) -> (Vec<u8>, Vec<u8>) {
    let sets: Vec<String> = chip_types
        .iter()
        .enumerate()
        .map(|(n, chip_type)| {
            format!(
                r#"{{ "type": "single", "chips": [{{ "file": "f{n}.bin", "type": "{chip_type}" }}] }}"#
            )
        })
        .collect();
    let json = format!(
        r#"{{ "version": 1, "description": "image file", "chip_sets": [{}] }}"#,
        sets.join(",")
    );
    let mut builder = Builder::from_json(version, Family::Rp2350, &json).unwrap();
    for (n, chip_type) in chip_types.iter().enumerate() {
        let data = match *chip_type {
            "27C040" => vec![0xAA; 512 * KB],
            "system_plugin" | "user_plugin" => plugin_image(version),
            other => panic!("no image for {other}"),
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
    let (metadata, rom_data) = builder.build(props).unwrap();
    (firmware_and_metadata(version, &metadata), rom_data)
}

/// An image without ROM data. The firmware is only an onerom_info_t.
fn firmware_and_metadata(version: FirmwareVersion, metadata: &[u8]) -> Vec<u8> {
    let regions = FlashRegions::new(version);
    let mut image = vec![0u8; regions.slots_start as usize];
    let base = SDRR_INFO_FW_OFFSET as usize;
    let mut put = |offset: usize, bytes: &[u8]| {
        image[base + offset..base + offset + bytes.len()].copy_from_slice(bytes);
    };
    put(0, ONEROM_FAMILY_MAGIC.as_bytes());
    put(6, &version.minor().to_le_bytes());
    // build_date, into the zeroed tail of the header's page
    put(12, &(RP235X_FLASH_BASE + 0x300).to_le_bytes());
    let metadata_offset = regions.metadata.start;
    put(
        METADATA_OFF,
        &(RP235X_FLASH_BASE + metadata_offset).to_le_bytes(),
    );
    put(VERSION_OFF, &ONEROM_INFO_VERSION.to_le_bytes());
    put(
        TYPE_OFF,
        &(FirmwareType::FirmwareTypeOneRom as u16).to_le_bytes(),
    );
    let metadata_offset = metadata_offset as usize;
    image[metadata_offset..metadata_offset + metadata.len()].copy_from_slice(metadata);
    image
}

/// A valid plugin for firmware `version`.
fn plugin_image(version: FirmwareVersion) -> Vec<u8> {
    let mut image = vec![0u8; 256];
    image[0..4].copy_from_slice(b"ORA ");
    image[4..8].copy_from_slice(&plugin_api_version(version).unwrap().to_le_bytes());
    image
}

#[test]
fn a_first_chip_image_passes() {
    for version in VERSIONS {
        let (device, len) = schema_file(version, BoardSize::M, &["27C040"; 3]);
        assert_eq!(device.check_image_file(len, first()), Ok(()), "{version}");
    }
}

/// Three 512KB sets fill the first chip, so a fourth is on the second.
#[test]
fn an_image_using_the_second_chip_passes() {
    for version in VERSIONS {
        let (device, len) = schema_file(version, BoardSize::L, &["27C040"; 4]);
        assert_eq!(len, 2 * MB + 512 * KB, "{version}");
        assert_eq!(device.check_image_file(len, first()), Ok(()), "{version}");
    }
}

#[test]
fn a_file_cut_short_of_a_slot_on_the_first_chip_is_refused() {
    for (version, rom_data) in VERSIONS.into_iter().zip([64 * KB, 128 * KB]) {
        let (device, len) = schema_file(version, BoardSize::M, &["27C040"; 3]);
        assert_eq!(len, rom_data + 3 * 512 * KB, "{version}");
        assert_eq!(
            device.check_image_file(len - 1, first()),
            Err(ImageFileError::TooShort { short_by: 1 }),
            "{version}"
        );
    }
}

#[test]
fn a_file_cut_short_of_a_slot_on_the_second_chip_is_refused() {
    let (device, len) = schema_file(VERSIONS[1], BoardSize::L, &["27C040"; 4]);
    for short in [len - 1, 2 * MB + 1, 2 * MB] {
        assert_eq!(
            device.check_image_file(short, first()),
            Err(ImageFileError::TooShort {
                short_by: len - short
            }),
            "{short:#x}"
        );
    }
}

/// The file must hold the last slot's data, and plugins count among the
/// slots.
#[test]
fn a_file_must_hold_the_slot_that_ends_last() {
    for version in VERSIONS {
        let types = ["system_plugin", "user_plugin", "27C040"];
        let (device, len) = schema_file(version, BoardSize::M, &types);
        assert_eq!(
            device.check_image_file(len - 1, first()),
            Err(ImageFileError::TooShort { short_by: 1 }),
            "{version}"
        );
    }
}

#[test]
fn a_file_longer_than_the_first_chip_needs_a_slot_on_the_second() {
    let (device, _) = schema_file(VERSIONS[1], BoardSize::M, &["27C040"; 3]);
    assert_eq!(
        device.check_image_file(2 * MB + 4 * KB, first()),
        Err(ImageFileError::TooLong {
            too_long_by: 4 * KB
        })
    );
    assert_eq!(device.check_image_file(2 * MB, first()), Ok(()));
}

/// Each slot's data address in `device`'s metadata.
fn slot_addresses(device: &ParsedDevice) -> Vec<Option<u32>> {
    let metadata = device.as_schema().and_then(|onerom| onerom.metadata());
    metadata
        .expect("the image's metadata should parse")
        .rom_slots
        .iter()
        .map(|slot| slot.data.addr())
        .collect()
}

#[test]
fn an_image_file_on_the_first_chip_parses() {
    for (version, slots) in VERSIONS.into_iter().zip([
        [0x1001_0000, 0x1009_0000, 0x1011_0000],
        [0x1002_0000, 0x100a_0000, 0x1012_0000],
    ]) {
        let file = schema_file_bytes(version, BoardSize::M, &["27C040"; 3]);
        let device = block_on(parse_image_file(&file, first()));
        assert_eq!(slot_addresses(&device), slots.map(Some), "{version}");
        assert_eq!(device.check_image_file(file.len(), first()), Ok(()));
    }
}

#[test]
fn the_whole_metadata_region_is_read() {
    let version = VERSIONS[1];
    // Standby slots without an image only use metadata
    let build = |sets: usize| {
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
        let props = FirmwareProperties::new(
            version,
            Board::Fire24F,
            Variant::RP2350,
            ServeAlg::Default,
            false,
        )
        .unwrap();
        Builder::from_json(version, Family::Rp2350, &json)
            .unwrap()
            .build(props)
            .ok()
    };
    let (sets, (metadata, rom_data)) = (1..=255)
        .rev()
        .find_map(|sets| Some((sets, build(sets)?)))
        .unwrap();
    // Unused metadata is 0xFF
    assert!(metadata[16 * KB..].iter().any(|&b| b != 0xFF));

    let mut file = firmware_and_metadata(version, &metadata);
    file.extend(rom_data);
    let device = block_on(parse_image_file(&file, first()));
    assert_eq!(slot_addresses(&device).len(), sets);
}

/// The part of the file past the first chip is the second chip.
#[test]
fn an_image_file_using_the_second_chip_parses() {
    for (version, slots) in VERSIONS.into_iter().zip([
        [0x1001_0000, 0x1009_0000, 0x1011_0000, 0x1100_0000],
        [0x1002_0000, 0x100a_0000, 0x1012_0000, 0x1100_0000],
    ]) {
        let file = schema_file_bytes(version, BoardSize::L, &["27C040"; 4]);
        assert_eq!(file.len(), 2 * MB + 512 * KB, "{version}");
        let device = block_on(parse_image_file(&file, first()));
        assert_eq!(slot_addresses(&device), slots.map(Some), "{version}");
        assert_eq!(device.check_image_file(file.len(), first()), Ok(()));
    }
}

#[test]
fn a_file_that_isnt_an_image_isnt_recognised() {
    let device = block_on(parse_image_file(&[0xFF; 64 * KB], first()));
    assert!(!device.is_recognised());
}

#[test]
fn a_lab_passes() {
    assert_eq!(ParsedDevice::Lab.check_image_file(4 * MB, first()), Ok(()));
}

// ---------------------------------------------------------------------------
// Original-format images
// ---------------------------------------------------------------------------

/// A parsed pre-v0.7.0 device whose ROM sets have these data pointers and
/// sizes.
fn original_device(sets: &[(u32, u32)]) -> ParsedDevice {
    let rom_sets = sets
        .iter()
        .map(|&(data_ptr, size)| SdrrRomSet {
            data_ptr,
            size,
            roms: Vec::new(),
            rom_count: 0,
            serve: SdrrServe::AddrOnCs,
            multi_rom_cs1_state: SdrrCsState::ActiveLow,
            firmware_overrides: None,
        })
        .collect();
    ParsedDevice::Original(Sdrr {
        flash: Some(SdrrInfo {
            major_version: 0,
            minor_version: 6,
            patch_version: 0,
            build_number: 0,
            commit: [0; 8],
            stm_line: McuLine::Rp2350,
            stm_storage: McuStorage::Storage2MB,
            freq: 150,
            overclock: false,
            swd_enabled: true,
            preload_image_to_ram: true,
            bootloader_capable: false,
            status_led_enabled: false,
            boot_logging_enabled: false,
            mco_enabled: false,
            rom_set_count: sets.len() as u8,
            count_rom_access: false,
            boot_config: [0; 4],
            build_date: None,
            hw_rev: None,
            rom_sets,
            pins: None,
            parse_errors: Vec::new(),
            extra_info: None,
            metadata_present: true,
            version: FirmwareVersion::new(0, 6, 0, 0),
            board: Some(Board::Fire24A),
            model: None,
            mcu_variant: Some(Variant::RP2350),
            runtime_info_ptr: 0,
        }),
        ram: None,
    })
}

/// Two 16KB sets from 0x10010000, and a set without data between them.
#[test]
fn an_original_image_is_checked_the_same_way() {
    let device = original_device(&[(0x1001_0000, 0x4000), (0, 0x4000), (0x1001_4000, 0x4000)]);
    let len = ROM_DATA_OFFSET + 0x8000;
    assert_eq!(device.check_image_file(len, first()), Ok(()));
    assert_eq!(
        device.check_image_file(len - 1, first()),
        Err(ImageFileError::TooShort { short_by: 1 })
    );
    assert_eq!(
        device.check_image_file(2 * MB + 1, first()),
        Err(ImageFileError::TooLong { too_long_by: 1 })
    );
}

/// A slot that spans the end of the first chip, or sits between the chips,
/// is in neither, so a file can't hold it.
#[test]
fn a_slot_outside_both_chips_is_refused_whatever_the_length() {
    for set in [(0x101f_c000, 0x8000), (0x1080_0000, 0x4000)] {
        let device = original_device(&[(0x1001_0000, 0x4000), set]);
        for len in [ROM_DATA_OFFSET + 0x4000, 2 * MB, 4 * MB] {
            assert_eq!(
                device.check_image_file(len, first()),
                Err(ImageFileError::BadAddress {
                    slot: 1,
                    addr: set.0
                }),
                "{set:x?} {len:#x}"
            );
        }
    }
}

/// The first slot outside both chips is reported. Its index counts every
/// slot, including one without data.
#[test]
fn a_slot_outside_both_chips_is_reported_by_its_absolute_index() {
    let device = original_device(&[
        (0x1001_0000, 0x4000),
        (0, 0x4000),
        (0x1080_0000, 0x4000),
        (0x1090_0000, 0x4000),
    ]);
    assert_eq!(
        device.check_image_file(ROM_DATA_OFFSET + 0x4000, first()),
        Err(ImageFileError::BadAddress {
            slot: 2,
            addr: 0x1080_0000
        })
    );
}

// ---------------------------------------------------------------------------
// Minimum board size
// ---------------------------------------------------------------------------

/// Three 512KB sets fit the first chip whichever size they're built for, and a
/// fourth goes on the second chip.
#[test]
fn an_image_requires_the_smallest_board_size_holding_it() {
    for (size, sets, min) in [
        (BoardSize::M, 3, BoardSize::M),
        (BoardSize::L, 3, BoardSize::M),
        (BoardSize::L, 4, BoardSize::L),
    ] {
        for version in VERSIONS {
            let (device, _) = schema_file(version, size, &vec!["27C040"; sets]);
            assert_eq!(
                device.min_board_size(),
                Some(min),
                "{version} {size} {sets}"
            );
        }
    }
}

#[test]
fn a_lab_doesnt_have_a_board_size() {
    assert_eq!(ParsedDevice::Lab.min_board_size(), None);
}

/// A slot ending past 2MB into the second chip requires more than 4MB.
#[test]
fn an_image_too_big_for_any_board_size_doesnt_have_one() {
    let device = original_device(&[(0x1001_0000, 0x4000), (0x111f_c000, 0x8000)]);
    assert_eq!(device.min_board_size(), None);
}
