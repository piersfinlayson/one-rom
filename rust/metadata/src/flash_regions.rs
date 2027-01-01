// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
// MIT License

use core::ops::Range;

use onerom_config::fw::FirmwareVersion;

use crate::{
    FIRMWARE_OFFSET, FIRMWARE_SIZE, FIRMWARE_SIZE_0_9_0, METADATA_OFFSET, METADATA_OFFSET_0_9_0,
    METADATA_SIZE, METADATA_SIZE_0_9_0, RESERVED_OFFSET_0_9_0, RESERVED_SIZE_0_9_0,
    SYSTEM_PLUGIN_OFFSET, SYSTEM_PLUGIN_OFFSET_ORA_V2,
};

/// Flash offsets of the firmware, metadata and reserved regions.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FlashRegions {
    pub firmware: Range<u32>,
    pub metadata: Range<u32>,
    /// `None` before firmware v0.9.0.
    pub reserved: Option<Range<u32>>,
    /// Where the first slot starts, including plugins.
    pub slots_start: u32,
}

impl FlashRegions {
    /// The regions used by firmware version `firmware`.
    pub fn new(firmware: FirmwareVersion) -> Self {
        if firmware < FirmwareVersion::new(0, 9, 0, 0) {
            Self {
                firmware: region(FIRMWARE_OFFSET, FIRMWARE_SIZE),
                metadata: region(METADATA_OFFSET, METADATA_SIZE),
                reserved: None,
                slots_start: SYSTEM_PLUGIN_OFFSET,
            }
        } else {
            Self {
                firmware: region(FIRMWARE_OFFSET, FIRMWARE_SIZE_0_9_0),
                metadata: region(METADATA_OFFSET_0_9_0, METADATA_SIZE_0_9_0),
                reserved: Some(region(RESERVED_OFFSET_0_9_0, RESERVED_SIZE_0_9_0)),
                slots_start: SYSTEM_PLUGIN_OFFSET_ORA_V2,
            }
        }
    }
}

fn region(offset: u32, size: usize) -> Range<u32> {
    offset..offset + size as u32
}
