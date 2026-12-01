// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

use crate::utils::check_device_nand_board;
use crate::{args, utils};
#[cfg(feature = "airfrog")]
use onerom_cli::airfrog::{DISCOVERY_TIME, FoundAirfrog, discover};
#[cfg(feature = "airfrog")]
use onerom_cli::scan::{NetworkOneRom, network_one_rom, on_board};
use onerom_cli::{Device, Error, Options};
use onerom_config::hw::Board;

pub async fn cmd_scan(options: &Options, args: &args::scan::ScanArgs) -> Result<(), Error> {
    if args.list_boards {
        crate::board::print_board_types();
        return Ok(());
    }

    check_device_nand_board(options, &args.board)?;

    let board = match &args.board {
        Some(board) => {
            let board = Board::try_from_str(board)
                .ok_or_else(|| Error::InvalidBoard(board.clone(), utils::get_supported_boards()))?;
            // A scan reaches devices over picoboot, so an Ice board can never be
            // among the results - filtering for one is a mistake worth naming.
            utils::check_fire_board(&board)?;
            Some(board)
        }
        None => None,
    };

    // USB, or Airfrog --airfrog selects, is scanned unless --network is the
    // only source given.
    #[cfg(not(feature = "airfrog"))]
    let sources = Sources::Usb;
    #[cfg(feature = "airfrog")]
    let sources = match (&options.airfrog, args.usb, args.network) {
        (Some(airfrog), _, _) => Sources::Airfrog(airfrog.host()),
        (None, true, true) => Sources::UsbAndNetwork,
        (None, false, true) => Sources::Network,
        (None, _, false) => Sources::Usb,
    };
    println!("{}", scanning_line(&sources, board.as_ref()));

    #[cfg_attr(not(feature = "airfrog"), allow(unused_mut))]
    let mut devices = Vec::new();
    if !matches!(sources, Sources::Network) {
        devices = onerom_cli::scan::scan(options, board).await?;
        if let Some(serial) = args.serial.as_ref() {
            devices.retain(|d| d.matches_serial(serial));
        }
    }
    #[cfg(feature = "airfrog")]
    {
        let mut airfrogs = Vec::new();
        if matches!(sources, Sources::Network | Sources::UsbAndNetwork) {
            airfrogs = scan_network(options, args, board.as_ref()).await?;
        }

        println!("{}", found_line(devices.len() + airfrogs.len()));
        for device in &devices {
            print_device(device, options, args.slots).await;
        }
        for (airfrog, one_rom) in &airfrogs {
            print_airfrog(airfrog, one_rom, options, args.slots).await;
        }
    }
    #[cfg(not(feature = "airfrog"))]
    {
        println!("{}", found_line(devices.len()));
        for device in &devices {
            print_device(device, options, args.slots).await;
        }
    }
    Ok(())
}

/// Where a scan looks.
#[cfg_attr(not(feature = "airfrog"), allow(dead_code))]
pub(crate) enum Sources<'a> {
    Usb,
    /// Airfrog, at the host `--airfrog` selects.
    Airfrog(&'a str),
    Network,
    UsbAndNetwork,
}

/// The line a scan of `sources` starts with. `board` is `--board`.
pub(crate) fn scanning_line(sources: &Sources, board: Option<&Board>) -> String {
    let sources = match sources {
        Sources::Usb => "USB",
        Sources::Airfrog(host) => host,
        Sources::Network => "the network",
        Sources::UsbAndNetwork => "USB and the network",
    };
    match board {
        Some(board) => format!("Scanning {sources} for {board} ... "),
        None => format!("Scanning {sources} ... "),
    }
}

/// The line above a scan's `count` devices.
pub(crate) fn found_line(count: usize) -> String {
    match count {
        0 => "No matching devices found.".to_string(),
        1 => "found 1 device:".to_string(),
        n => format!("found {n} devices:"),
    }
}

/// Prints the lines a scan shows for `device`. `slots` is `--slots`.
async fn print_device(device: &Device, options: &Options, slots: bool) {
    // A board's commissioning information needs --verbose, with or without
    // --slots. A warning shows beneath the board where one applies.
    let commissioning =
        crate::inspect::commissioning_lines(device, options.verbose, options.verbose);
    if slots {
        // output_slot_info prints the device header followed by:
        // - the MCU / chip-ID line (when verbose)
        // - the commissioning lines
        // - the slot detail
        // It fails where this build doesn't recognise the firmware, and the
        // parser's reasons go where the slot detail would.
        println!("---");
        match crate::inspect::output_slot_info(device, options, "", &commissioning).await {
            Ok(()) => {}
            Err(_) if device.firmware.is_none() => {
                let reasons = device.unrecognised_firmware_reasons();
                for line in crate::inspect::unrecognised_firmware_lines(reasons) {
                    println!("  {line}");
                }
            }
            Err(_) => log::error!("Failed to read slots"),
        }
    } else {
        println!("  {device}");
        print_details(device, options, commissioning);
    }
}

/// Prints a device's details beneath its line, where `--slots` isn't given.
/// The line contains the board size.
fn print_details(device: &Device, options: &Options, commissioning: Vec<String>) {
    if options.verbose
        && let Some(line) = device.mcu_chip_id_line()
    {
        println!("    {line}");
    }
    for line in commissioning {
        println!("    {line}");
    }
}

/// Prints the lines a scan shows for `airfrog` and its One ROM. `slots` is
/// `--slots`.
#[cfg(feature = "airfrog")]
async fn print_airfrog(
    airfrog: &FoundAirfrog,
    one_rom: &NetworkOneRom,
    options: &Options,
    slots: bool,
) {
    let line = network_line(airfrog, &network_status(one_rom, options.verbose));
    if slots {
        println!("---");
        println!("{line}");
        if let NetworkOneRom::Found(device) = one_rom {
            print_slot_detail(device, options).await;
        }
    } else {
        println!("  {line}");
        if let NetworkOneRom::Found(device) = one_rom {
            let commissioning =
                crate::inspect::commissioning_lines(device, options.verbose, options.verbose);
            print_details(device, options, commissioning);
        }
    }
}

/// The Airfrogs on the local network and the One ROM each is fitted to.
/// `--board` and `--serial` apply to the One ROMs as they do to a USB scan.
/// An Airfrog whose One ROM wasn't read is kept, except with `--serial`.
#[cfg(feature = "airfrog")]
async fn scan_network(
    options: &Options,
    args: &args::scan::ScanArgs,
    board: Option<&Board>,
) -> Result<Vec<(FoundAirfrog, NetworkOneRom)>, Error> {
    let mut found = Vec::new();
    for airfrog in discover(DISCOVERY_TIME)? {
        let one_rom = network_one_rom(&airfrog, args.airfrog_password.clone(), options).await;
        if let NetworkOneRom::Found(device) = &one_rom {
            let wrong_board = board.is_some_and(|board| !on_board(device, board));
            let wrong_serial = args
                .serial
                .as_deref()
                .is_some_and(|pattern| !device.matches_serial(pattern));
            if wrong_board || wrong_serial {
                continue;
            }
        } else if args.serial.is_some() {
            continue;
        }
        found.push((airfrog, one_rom));
    }
    Ok(found)
}

/// Prints what `scan --slots` prints beneath `device`'s line.
#[cfg(feature = "airfrog")]
async fn print_slot_detail(device: &Device, options: &Options) {
    let commissioning =
        crate::inspect::commissioning_lines(device, options.verbose, options.verbose);
    match crate::inspect::output_slot_detail(device, options, "", &commissioning).await {
        Ok(()) => {}
        Err(_) if device.firmware.is_none() => {
            let reasons = device.unrecognised_firmware_reasons();
            for line in crate::inspect::unrecognised_firmware_lines(reasons) {
                println!("  {line}");
            }
        }
        Err(_) => log::error!("Failed to read slots"),
    }
}

/// The line `scan --network` lists `airfrog` with, `status` describing its
/// One ROM.
#[cfg(feature = "airfrog")]
pub(crate) fn network_line(airfrog: &FoundAirfrog, status: &str) -> String {
    format!("{} {} - {status}", airfrog.hostname, airfrog.address)
}

/// What [`network_line`] says about `one_rom`. `verbose` adds the reason to an
/// error.
#[cfg(feature = "airfrog")]
pub(crate) fn network_status(one_rom: &NetworkOneRom, verbose: bool) -> String {
    match one_rom {
        NetworkOneRom::Found(device) => device.to_string(),
        NetworkOneRom::PasswordRequired => "password-protected".to_string(),
        NetworkOneRom::LoginFailed => "incorrect password".to_string(),
        NetworkOneRom::Unavailable => "One ROM not responding".to_string(),
        NetworkOneRom::Unrecognised => "One ROM not recognised".to_string(),
        NetworkOneRom::Unreadable(reason) if verbose => format!("read failed: {reason}"),
        NetworkOneRom::Unreadable(_) => "read failed".to_string(),
    }
}
