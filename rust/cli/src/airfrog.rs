// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! `onerom airfrog`: Airfrog's commands run by airfrog-cli, and the One ROM
//! Airfrog recovery commands.

use std::time::Duration;

use onerom_cli::program::STOP_BEFORE_ERASE;
use onerom_cli::usb::{flash_read, run_ram_image};
use onerom_cli::{DeviceState, Error, Options};

use crate::args::airfrog::{AirfrogArgs, AirfrogCommands};
use crate::program::{flash_device, reboot_and_rescan, reboot_to_stopped};

/// How often One ROM is looked for while it runs the recovery firmware.
const BOOTLOADER_POLL: Duration = Duration::from_secs(1);

/// The longest One ROM's bootloader is looked for after the reboot into the
/// recovery firmware, before the wait for its return.
const LEAVE_LIMIT: Duration = Duration::from_secs(10);

/// Runs `onerom airfrog`.  `host` and `password` are `--airfrog` and
/// `--airfrog-password`.  A failure is displayed without onerom's line
/// before it, as AW11 has an Airfrog command's failure.
pub async fn cmd_airfrog(
    options: &mut Options,
    args: &AirfrogArgs,
    host: Option<String>,
    password: Option<String>,
) -> Result<(), Error> {
    run(options, args, host, password).await.map_err(|e| {
        if !matches!(e, Error::Reported) {
            eprintln!("{e}");
        }
        Error::Reported
    })
}

#[allow(clippy::wildcard_enum_match_arm)]
async fn run(
    options: &mut Options,
    args: &AirfrogArgs,
    host: Option<String>,
    password: Option<String>,
) -> Result<(), Error> {
    let mut terminal = airfrog_cli::Terminal { yes: options.yes };
    let verbose = options.verbose;
    let mut ctx = airfrog_cli::Context {
        cli: "onerom airfrog",
        airfrog: host,
        airfrog_password: password,
        serial_adapter: None,
        verbose,
        console: &mut terminal,
        manifests: airfrog_cli::ManifestSource::default(),
    };
    let result = match &args.command {
        AirfrogCommands::Airfrog(command) => airfrog_cli::run(command, &mut ctx).await,
        AirfrogCommands::Recovery(recovery) => {
            let Some(device) = options.device.as_ref() else {
                return Err(Error::NoDevice);
            };
            let board = match &recovery.board {
                Some(name) => onerom_config::hw::Board::try_from_str(name)
                    .ok_or_else(|| {
                        Error::InvalidBoard(name.clone(), crate::utils::get_supported_boards())
                    })?
                    .name()
                    .to_string(),
                None => board_name(options),
            };
            if board.is_empty() {
                return Err(Error::NoBoardFromDevice(device.to_string()));
            }
            let mut onerom = UsbOneRom { options, board };
            airfrog_cli::recovery::run(&recovery.command, &mut ctx, &mut onerom).await
        }
    };
    result.map_err(|e| match e {
        airfrog_cli::Error::Reported => Error::Reported,
        e => Error::Other(e.to_string()),
    })
}

/// The One ROM connected by USB.
struct UsbOneRom<'a> {
    options: &'a mut Options,
    /// The board, read before One ROM's flash holds the recovery firmware,
    /// which doesn't identify it.
    board: String,
}

/// The board of the selected One ROM, from its firmware or commissioning.
fn board_name(options: &Options) -> String {
    options
        .device
        .as_ref()
        .and_then(|d| d.firmware_board().or_else(|| d.commissioned_board()))
        .map(|b| b.name().to_string())
        .unwrap_or_default()
}

fn failure(e: Error) -> airfrog_cli::Error {
    airfrog_cli::Error::Message(e.to_string())
}

impl UsbOneRom<'_> {
    fn device(&self) -> Result<&onerom_cli::Device, airfrog_cli::Error> {
        self.options
            .device
            .as_ref()
            .ok_or_else(|| failure(Error::NoDevice))
    }
}

impl airfrog_cli::recovery::OneRom for UsbOneRom<'_> {
    fn board(&self) -> String {
        self.board.clone()
    }

    fn description(&self) -> String {
        self.options
            .device
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default()
    }

    fn serial(&self) -> String {
        self.options
            .device
            .as_ref()
            .and_then(|d| d.serial.clone())
            .unwrap_or_default()
    }

    async fn write_flash(&mut self, blocks: &[(u32, Vec<u8>)]) -> Result<(), airfrog_cli::Error> {
        const FLASH_BASE: u32 = picoboot::FLASH_START;
        let end = blocks
            .iter()
            .map(|(address, data)| address + data.len() as u32)
            .max()
            .unwrap_or(FLASH_BASE);
        let mut image = vec![0xFF; (end - FLASH_BASE) as usize];
        for (address, data) in blocks {
            let at = (address - FLASH_BASE) as usize;
            image[at..at + data.len()].copy_from_slice(data);
        }
        flash_device(self.options, &image, None, true, false, false)
            .await
            .map_err(failure)?;
        // The recovery firmware doesn't have USB, so the reboot isn't waited
        // for.
        let reboot = onerom_cli::usb::RebootArgs::running(true, false);
        reboot_and_rescan(self.options, &reboot)
            .await
            .map_err(failure)?;
        println!("Programming complete");
        Ok(())
    }

    async fn wait_for_bootloader(&mut self) -> Result<(), airfrog_cli::Error> {
        let chip_id = self.device()?.chip_id;
        // Its flash holds the recovery firmware, which this build doesn't
        // recognise.  The chip ID identifies it.
        let unrecognised = std::mem::replace(&mut self.options.unrecognised, true);
        // One ROM leaves USB as the recovery firmware starts. Until it has,
        // the bootloader that wrote the firmware can still be found.
        let leaving = std::time::Instant::now() + LEAVE_LIMIT;
        while std::time::Instant::now() < leaving {
            match onerom_cli::device::select_device_by_chip_id(chip_id, self.options).await {
                Ok(device) if device.state == DeviceState::Stopped => {
                    tokio::time::sleep(BOOTLOADER_POLL).await
                }
                Ok(_) | Err(_) => break,
            }
        }
        let device = loop {
            match onerom_cli::device::select_device_by_chip_id(chip_id, self.options).await {
                Ok(device) if device.state == DeviceState::Stopped => break device,
                Ok(_) | Err(_) => tokio::time::sleep(BOOTLOADER_POLL).await,
            }
        };
        self.options.unrecognised = unrecognised;
        self.options.device = Some(device);
        Ok(())
    }

    async fn read_flash(&mut self, address: u32, len: u32) -> Result<Vec<u8>, airfrog_cli::Error> {
        flash_read(self.device()?, address, len)
            .await
            .map_err(failure)
    }

    async fn run_in_ram(&mut self, address: u32, image: &[u8]) -> Result<(), airfrog_cli::Error> {
        reboot_to_stopped(self.options, &STOP_BEFORE_ERASE)
            .await
            .map_err(failure)?;
        run_ram_image(self.device()?, address, image)
            .await
            .map_err(failure)
    }
}

/// Every Airfrog command is in `onerom`'s tree, as AW1 requires.
#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    #[test]
    fn airfrog_commands_are_under_onerom_airfrog() {
        let onerom = crate::args::Cli::command();
        let airfrog = onerom.find_subcommand("airfrog").expect("onerom airfrog");
        for name in [
            "scan",
            "inspect",
            "program",
            "wifi",
            "target",
            "recovery",
            "commission",
            "monitor",
            "pico",
        ] {
            assert!(
                airfrog.find_subcommand(name).is_some(),
                "onerom airfrog {name}"
            );
        }
    }
}
