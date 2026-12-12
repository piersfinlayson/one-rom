// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Implementation of `onerom lab`.

use onerom_cli::device::{FirmwareParseError, parse_firmware};
use onerom_cli::usb::{FLASH_BASE, RebootArgs};
use onerom_cli::{Error, Firmware, Options};
use onerom_fw_parser::readers::MemoryReader;

use crate::args::lab::LabProgramArgs;
use crate::program::{flash_device, reboot_and_rescan};
use crate::utils::check_device;

pub async fn cmd_program(options: &mut Options, args: &LabProgramArgs) -> Result<(), Error> {
    check_device(options, args, false)?;
    let file = &args.firmware;
    let data = std::fs::read(file).map_err(|e| Error::io(file, e))?;
    let lab = lab_image(file, &data).await?;

    flash_device(options, &data, lab.board(), args.force, true, false).await?;
    reboot_and_rescan(options, &RebootArgs::running(false, false)).await?;
    println!("Programming complete");
    Ok(())
}

/// The firmware in `data`, the contents of `file`, where it's One ROM Lab.
pub(crate) async fn lab_image(file: &str, data: &[u8]) -> Result<Firmware, Error> {
    let mut reader = MemoryReader::new(data.to_vec(), FLASH_BASE);
    match parse_firmware(&mut reader).await {
        Ok(lab @ Firmware::Lab(_)) => Ok(lab),
        Ok(Firmware::OneRom(_)) => Err(Error::OneRomFirmware(file.to_string())),
        Err(FirmwareParseError::Unrecognised(_)) => Err(Error::NotLabFirmware {
            file: file.to_string(),
            reason: None,
        }),
        Err(FirmwareParseError::Lab(reason)) => Err(Error::NotLabFirmware {
            file: file.to_string(),
            reason: Some(reason),
        }),
    }
}
