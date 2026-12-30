// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Tests for the data pin slew rate and drive strength in runtime info.

use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, Waker};

use onerom_fw_parser::readers::{MemoryReader, RegionKind};
use onerom_fw_parser::{ParsedDevice, Parser, SDRR_INFO_FW_OFFSET};
use onerom_metadata::{
    DataDrive, DataSlew, FLASH_CS0_BASE_ADDR, FirmwareType, MaybeKnown, ONEROM_FAMILY_MAGIC,
    ONEROM_INFO_FIRMWARE_TYPE_OFFSET, ONEROM_INFO_MINOR_VERSION_OFFSET,
    ONEROM_INFO_PATCH_VERSION_OFFSET, ONEROM_INFO_RUNTIME_OFFSET, ONEROM_INFO_VERSION,
    ONEROM_INFO_VERSION_OFFSET, ONEROM_RUNTIME_INFO_SIZE, RUNTIME_INFO_VERSION,
};

const RAM_BASE: u32 = 0x2008_0000;

/// The field is followed by the 2 reserved bytes that end the structure.
const DATA_SLEW_DRIVE_OFFSET: usize = ONEROM_RUNTIME_INFO_SIZE - 3;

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

/// A v0.8.`patch` One ROM whose runtime info is version `version` and holds
/// `data_slew_drive`. `None` is a stopped One ROM.
fn device(patch: u16, runtime: Option<(u32, u8)>) -> ParsedDevice {
    let mut image = vec![0u8; 0x400];
    let base = SDRR_INFO_FW_OFFSET as usize;
    let mut put = |offset: usize, bytes: &[u8]| {
        image[base + offset..base + offset + bytes.len()].copy_from_slice(bytes);
    };
    put(0, ONEROM_FAMILY_MAGIC.as_bytes());
    put(ONEROM_INFO_MINOR_VERSION_OFFSET, &8u16.to_le_bytes());
    put(ONEROM_INFO_PATCH_VERSION_OFFSET, &patch.to_le_bytes());
    // build_date, into the zeroed tail of the image
    put(12, &(FLASH_CS0_BASE_ADDR + 0x300).to_le_bytes());
    put(ONEROM_INFO_RUNTIME_OFFSET, &RAM_BASE.to_le_bytes());
    put(
        ONEROM_INFO_VERSION_OFFSET,
        &ONEROM_INFO_VERSION.to_le_bytes(),
    );
    put(
        ONEROM_INFO_FIRMWARE_TYPE_OFFSET,
        &(FirmwareType::FirmwareTypeOneRom as u16).to_le_bytes(),
    );

    let mut reader = MemoryReader::new(image, FLASH_CS0_BASE_ADDR);
    if let Some((version, data_slew_drive)) = runtime {
        let mut ram = vec![0u8; ONEROM_RUNTIME_INFO_SIZE];
        ram[0..4].copy_from_slice(b"sdrr");
        ram[4..8].copy_from_slice(&version.to_le_bytes());
        ram[38] = 1; // bit_mode: 8-bit
        ram[DATA_SLEW_DRIVE_OFFSET] = data_slew_drive;
        reader.add_region(RegionKind::Ram, ram, RAM_BASE);
    }
    block_on(
        Parser::with_base_flash_address(&mut reader, FLASH_CS0_BASE_ADDR, RAM_BASE).parse_device(),
    )
}

type Values = (Option<MaybeKnown<DataSlew>>, Option<MaybeKnown<DataDrive>>);

/// The values in `device`'s runtime info. `None` where it doesn't have any.
fn values(device: &ParsedDevice) -> Option<Values> {
    let runtime = device.as_schema()?.runtime()?;
    Some((runtime.data_slew(), runtime.data_drive()))
}

#[test]
fn every_value_is_read() {
    for (slew, slew_bits) in [(DataSlew::DataSlewSlow, 1), (DataSlew::DataSlewFast, 2)] {
        for (drive, drive_bits) in [
            (DataDrive::DataDrive2ma, 1),
            (DataDrive::DataDrive4ma, 2),
            (DataDrive::DataDrive8ma, 3),
            (DataDrive::DataDrive12ma, 4),
        ] {
            let byte = slew_bits | (drive_bits << 2);
            let device = device(3, Some((RUNTIME_INFO_VERSION, byte)));
            assert_eq!(
                values(&device),
                Some((
                    Some(MaybeKnown::Known(slew)),
                    Some(MaybeKnown::Known(drive))
                ))
            );
        }
    }
}

/// - Runtime info version 5 doesn't have the field, whatever its byte is.
/// - 0 is the value before the firmware sets it.
#[test]
fn values_that_arent_recorded_read_as_none() {
    for (patch, runtime) in [(2, (5, 0x05)), (3, (RUNTIME_INFO_VERSION, 0))] {
        assert_eq!(
            values(&device(patch, Some(runtime))),
            Some((None, None)),
            "{runtime:?}"
        );
    }
    assert_eq!(values(&device(3, None)), None);
}
