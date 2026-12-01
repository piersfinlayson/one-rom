// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};

#[cfg(feature = "airfrog")]
use crate::airfrog::FoundAirfrog;
#[cfg(feature = "airfrog")]
use crate::usb::enumerate_airfrog;
use crate::usb::enumerate_devices;
use crate::{Device, Error, Options};
#[cfg(feature = "airfrog")]
use airfrog_client::{Airfrog, AirfrogError};
use onerom_config::hw::Board;

/// Scan for connected One ROM Fire (RP2350) devices.
///
/// Returns all discovered devices. The board_filter argument is reserved
/// for future use when additional device metadata is available post-scan.
pub async fn scan(options: &Options, board_filter: Option<Board>) -> Result<Vec<Device>, Error> {
    let mut devices = enumerate_devices(options).await?;

    // Now filter based on the board_type
    if let Some(board) = board_filter.as_ref() {
        devices.retain(|d| on_board(d, board));
    }

    // And/or the device. Prefer the invariant chip ID; fall back to the serial
    // only when the chip ID of the selected device isn't known.
    if let Some(device) = options.device.as_ref() {
        match device.chip_id {
            Some(id) => devices.retain(|d| d.chip_id == Some(id)),
            None => devices.retain(|d| d.serial == device.serial),
        }
    }

    devices.sort_by_key(|d| d.sort_key());

    Ok(devices)
}

/// Whether `device` is a `board`, by its commissioned board or else its
/// firmware's.
pub fn on_board(device: &Device, board: &Board) -> bool {
    device.board().as_ref() == Some(board)
}

/// The One ROM an Airfrog `scan --network` found is fitted to.
#[cfg(feature = "airfrog")]
#[derive(Debug)]
pub enum NetworkOneRom {
    /// One ROM, read as USB enumeration reads one.
    Found(Box<Device>),
    /// Airfrog has a password and none was provided.
    PasswordRequired,
    /// Airfrog didn't accept the password.
    LoginFailed,
    /// Airfrog can't communicate with One ROM.
    Unavailable,
    /// This build doesn't recognise One ROM's firmware and `--unrecognised`
    /// isn't given.
    Unrecognised,
    /// Airfrog or One ROM couldn't be read, and why.
    Unreadable(String),
}

/// The One ROM `found` is fitted to, logging in with `password`. Its session
/// is held by the One ROM's [`Device`].
#[cfg(feature = "airfrog")]
#[allow(clippy::wildcard_enum_match_arm)]
pub async fn network_one_rom(
    found: &FoundAirfrog,
    password: Option<String>,
    options: &Options,
) -> NetworkOneRom {
    let airfrog = match Airfrog::connect(&found.address.to_string(), password.as_deref()).await {
        Ok(airfrog) => airfrog,
        Err(AirfrogError::PasswordRequired) => {
            return NetworkOneRom::PasswordRequired;
        }
        Err(AirfrogError::LoginFailed) => {
            return NetworkOneRom::LoginFailed;
        }
        Err(e) => return NetworkOneRom::Unreadable(e.to_string()),
    };
    match enumerate_airfrog(&airfrog, options).await {
        Ok(devices) => match devices.into_iter().next() {
            Some(device) => NetworkOneRom::Found(Box::new(device)),
            None => NetworkOneRom::Unrecognised,
        },
        Err(Error::AirfrogNoOneRom(_)) => NetworkOneRom::Unavailable,
        // The line names Airfrog's host, so the reason is enough.
        Err(Error::Airfrog { reason, .. }) => NetworkOneRom::Unreadable(reason),
        Err(e) => NetworkOneRom::Unreadable(e.to_string()),
    }
}
