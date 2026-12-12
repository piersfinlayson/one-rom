// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Reads and writes of the live ROM image, the image One ROM serves while it
//! runs.

use crate::usb::write_memory;
use crate::{Device, DeviceState, Error, LIVE_ROM_BASE, LIVE_ROM_MAX_OFFSET};

/// The device address and length of a live ROM access of `length` bytes from
/// `offset` on `device`, or to the end of the live image without a length.
///
/// Fails where `device` can't run while on USB, isn't running, or doesn't
/// report the type of the ROM it serves, or where the access is outside the
/// live image.
pub fn live_access(device: &Device, offset: u32, length: Option<u32>) -> Result<(u32, u32), Error> {
    if !device.usb_can_run {
        return Err(Error::CannotRun(device.to_string()));
    }
    if device.state != DeviceState::Running {
        return Err(Error::NotRunning);
    }
    let rom_type = device.get_active_rom_type().ok_or(Error::UnknownRomType)?;
    let chip_size = device.get_active_rom_size().ok_or(Error::UnknownRomType)?;
    live_range(&rom_type, chip_size, offset, length)
}

/// Writes `data` to `device`'s live ROM image at `offset`, as `onerom control
/// poke live` does. Fails as [`live_access`] does, without writing.
pub async fn poke_live(device: &Device, offset: u32, data: &[u8]) -> Result<(), Error> {
    let (address, _) = live_access(device, offset, Some(data.len() as u32))?;
    write_memory(device, address, data).await
}

/// The device address and length of a live ROM access of `length` bytes from
/// `offset`, or to the end of the live image without a length.
///
/// The live image is as big as the chip, up to the largest image One ROM
/// serves.
pub fn live_range(
    rom_type: &str,
    chip_size: usize,
    offset: u32,
    length: Option<u32>,
) -> Result<(u32, u32), Error> {
    let size = chip_size.min(LIVE_ROM_MAX_OFFSET as usize);
    let out_of_bounds = || Error::LiveOutOfBounds(rom_type.to_string(), size);

    let length = match length {
        Some(length) => length,
        None if (offset as usize) < size => size as u32 - offset,
        None => return Err(out_of_bounds()),
    };
    match offset.checked_add(length) {
        Some(end) if end as usize <= size => Ok((LIVE_ROM_BASE + offset, length)),
        _ => Err(out_of_bounds()),
    }
}
