// tests/flash_layout.rs
//
// Tests FlashRegions, MIN_FLASH_CS0_SIZE and FLASH_LAYOUTS.
//
// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
// MIT License

use std::ops::Range;

use onerom_config::fw::FirmwareVersion;
use onerom_config::hw::BoardSize;
use onerom_metadata::otp::{FLASH_LAYOUTS, FlashLayout, flash_size_bytes};
use onerom_metadata::{
    FIRMWARE_OFFSET, FIRMWARE_SIZE, FIRMWARE_SIZE_0_9_0, FlashRegions, METADATA_OFFSET,
    METADATA_OFFSET_0_9_0, METADATA_SIZE, METADATA_SIZE_0_9_0, MIN_FLASH_CS0_SIZE, OneromFlashSize,
    RESERVED_OFFSET_0_9_0, RESERVED_SIZE_0_9_0, SYSTEM_PLUGIN_OFFSET, SYSTEM_PLUGIN_OFFSET_ORA_V2,
    SYSTEM_PLUGIN_SIZE, TOTAL_FLASH_SIZE_L, TOTAL_FLASH_SIZE_M, USER_PLUGIN_OFFSET,
    USER_PLUGIN_OFFSET_ORA_V2, USER_PLUGIN_SIZE,
};

const BEFORE_0_9_0: [FirmwareVersion; 3] = [
    FirmwareVersion::new(0, 6, 6, 0),
    FirmwareVersion::new(0, 6, 7, 0),
    FirmwareVersion::new(0, 8, 999, 0),
];

const FROM_0_9_0: [FirmwareVersion; 2] = [
    FirmwareVersion::new(0, 9, 0, 0),
    FirmwareVersion::new(1, 0, 0, 0),
];

fn region(offset: u32, size: usize) -> Range<u32> {
    offset..offset + size as u32
}

/// Each region's name and flash offsets, including the plugins.
fn regions(firmware: FirmwareVersion) -> Vec<(&'static str, Range<u32>)> {
    let flash = FlashRegions::new(firmware);
    let user_plugin = match flash.reserved {
        None => USER_PLUGIN_OFFSET,
        Some(_) => USER_PLUGIN_OFFSET_ORA_V2,
    };
    let mut regions = vec![("firmware", flash.firmware), ("metadata", flash.metadata)];
    regions.extend(flash.reserved.map(|reserved| ("reserved", reserved)));
    regions.push((
        "system plugin",
        region(flash.slots_start, SYSTEM_PLUGIN_SIZE),
    ));
    regions.push(("user plugin", region(user_plugin, USER_PLUGIN_SIZE)));
    regions
}

#[test]
fn the_regions_before_v0_9_0() {
    for firmware in BEFORE_0_9_0 {
        let regions = FlashRegions::new(firmware);
        assert_eq!(regions.firmware, region(FIRMWARE_OFFSET, FIRMWARE_SIZE));
        assert_eq!(regions.metadata, region(METADATA_OFFSET, METADATA_SIZE));
        assert_eq!(regions.reserved, None, "{firmware}");
        assert_eq!(regions.slots_start, SYSTEM_PLUGIN_OFFSET, "{firmware}");
    }
}

#[test]
fn the_regions_from_v0_9_0() {
    for firmware in FROM_0_9_0 {
        let regions = FlashRegions::new(firmware);
        assert_eq!(
            regions.firmware,
            region(FIRMWARE_OFFSET, FIRMWARE_SIZE_0_9_0)
        );
        assert_eq!(
            regions.metadata,
            region(METADATA_OFFSET_0_9_0, METADATA_SIZE_0_9_0)
        );
        assert_eq!(
            regions.reserved,
            Some(region(RESERVED_OFFSET_0_9_0, RESERVED_SIZE_0_9_0))
        );
        assert_eq!(regions.slots_start, SYSTEM_PLUGIN_OFFSET_ORA_V2);
    }
}

#[test]
fn the_regions_follow_each_other_from_the_start_of_flash() {
    for firmware in BEFORE_0_9_0.into_iter().chain(FROM_0_9_0) {
        let mut end = 0;
        for (name, region) in regions(firmware) {
            assert_eq!(region.start, end, "{firmware}'s {name} region");
            assert!(region.end > region.start, "{firmware}'s {name} region");
            end = region.end;
        }
    }
}

/// Chip sizes are powers of two, so the smallest chip holding every region is
/// the first power of two at or above the end of the last region.
#[test]
fn min_flash_cs0_size_is_the_smallest_chip_holding_every_region() {
    for firmware in BEFORE_0_9_0.into_iter().chain(FROM_0_9_0) {
        let (_, last) = regions(firmware).pop().expect("there is a last region");
        assert_eq!(
            MIN_FLASH_CS0_SIZE,
            (last.end as usize).next_power_of_two(),
            "{firmware}'s regions end at {:#x}",
            last.end
        );
    }
}

#[test]
fn every_board_size_has_one_layout() {
    for &size in BoardSize::supported_values() {
        let rows = FLASH_LAYOUTS
            .iter()
            .filter(|(row_size, _)| *row_size == size);
        assert_eq!(rows.count(), 1, "{size}");
        assert_eq!(FlashLayout::of(size).board_size(), Some(size), "{size}");
    }
}

#[test]
fn every_layouts_first_chip_holds_every_region() {
    for (size, layout) in FLASH_LAYOUTS {
        let first = flash_size_bytes(layout.cs0);
        assert!(
            first >= MIN_FLASH_CS0_SIZE,
            "{size}'s first chip has {first:#x} bytes"
        );
    }
}

#[test]
fn every_layout_has_its_board_sizes_total_flash() {
    for (size, layout) in FLASH_LAYOUTS {
        let total = flash_size_bytes(layout.cs0) + flash_size_bytes(layout.cs1);
        let expected = match size {
            BoardSize::M => TOTAL_FLASH_SIZE_M,
            BoardSize::L => TOTAL_FLASH_SIZE_L,
        };
        assert_eq!(total, expected, "{size}");
    }
}

/// A layout's board size comes from its total flash, whether or not the tools
/// make that layout.
#[test]
fn a_layouts_board_size_comes_from_its_total_flash() {
    use OneromFlashSize::*;
    let cases = [
        (FlashSize1mb, FlashSize1mb, Some(BoardSize::M)),
        (FlashSize4mb, FlashSizeNone, Some(BoardSize::L)),
        (FlashSize2mb, FlashSize1mb, None),
        (FlashSize16mb, FlashSize16mb, None),
    ];
    for (cs0, cs1, size) in cases {
        let layout = FlashLayout { cs0, cs1 };
        assert_eq!(layout.board_size(), size, "{layout:?}");
    }
}
