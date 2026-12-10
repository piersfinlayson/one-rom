// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Output for One ROMs reached through Airfrog: the scan list, the password
//! prompt, the errors and the options' help.

use std::net::{IpAddr, Ipv4Addr};

use onerom_app::{BoardSize, MemoryOtp};
use onerom_cli::Error;
use onerom_cli::airfrog::AirfrogError;
use onerom_cli::airfrog::FoundAirfrog;
use onerom_cli::otp::Commissioning;
use onerom_cli::scan::NetworkOneRom;
use onerom_config::hw::Board;

use super::{
    UNRECOGNISED, device, help, newer_firmware_flash, refused_lines, unrecognised_reasons,
    written_failure,
};
use crate::commissioning::device_lines;
use crate::inspect::unrecognised_firmware_lines;
use crate::scan::{Sources, found_line, network_line, network_status, scanning_line};
use crate::test_board::{blank_board, commissioned_board, table};

/// An Airfrog a network scan found, the `n`th.
fn found(n: u8) -> FoundAirfrog {
    FoundAirfrog {
        hostname: if n == 1 {
            "airfrog.local".to_string()
        } else {
            format!("airfrog-{n}.local")
        },
        configured_hostname: None,
        address: IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20 + n)),
    }
}

/// The line of a running M fire-24-f, written from `Device`'s `Display`.
fn running() -> String {
    device("fire-24-f", Some(BoardSize::M)).replace("Stopped", "Running")
}

/// The line of a stopped L fire-40-a, written from `Device`'s `Display`.
fn stopped() -> String {
    device("fire-40-a", Some(BoardSize::L)).replace("5B6B", "5B6C")
}

/// What a scan says about each Airfrog whose One ROM wasn't read, with
/// `--verbose` where `verbose`.
fn unread(verbose: bool) -> Vec<String> {
    [
        NetworkOneRom::PasswordRequired,
        NetworkOneRom::LoginFailed,
        NetworkOneRom::Unavailable,
        NetworkOneRom::Unrecognised,
        NetworkOneRom::Unreadable("Airfrog closed the connection".to_string()),
    ]
    .iter()
    .map(|one_rom| network_status(one_rom, verbose))
    .collect()
}

/// Prints a scan's first two lines, for `sources` and `count` devices.
fn heading(sources: &Sources, board: Option<&str>, count: usize) {
    let board = board.and_then(Board::try_from_str);
    println!("~ {}", scanning_line(sources, board.as_ref()));
    println!("~ {}", found_line(count));
}

/// Prints the commissioning lines a verbose scan shows beneath a One ROM on
/// `board` whose OTP is `otp`, from running the code.
async fn commissioning(otp: &mut MemoryOtp, board: &str) {
    let area = onerom_app::read_commissioning(otp).await.unwrap();
    let commissioning = Commissioning::Read(area);
    let board = Board::try_from_str(board);
    for line in device_lines(board, &commissioning, (true, true), &table(None)) {
        println!("    {line}");
    }
}

/// Prints `scan --network`, with `--verbose` where `verbose`, finding two
/// One ROMs and an Airfrog for each of [`unread`]. Every line is written, as
/// a USB scan's are. With `--verbose` the lines beneath each One ROM are its
/// MCU line and, from running the code, its commissioning lines. The running
/// One ROM isn't commissioned.
async fn network_scan(verbose: bool) {
    let unread = unread(verbose);
    println!(
        "$ onerom scan --network{}",
        if verbose { " --verbose" } else { "" }
    );
    heading(&Sources::Network, None, unread.len() + 2);
    println!("~   {}", network_line(&found(1), &running()));
    if verbose {
        println!("~     MCU: RP235xA Chip ID: DE3F9C232F655B6B");
        commissioning(&mut blank_board(), "fire-24-f").await;
    }
    println!("~   {}", network_line(&found(2), &stopped()));
    if verbose {
        println!("~     MCU: RP235xB Chip ID: DE3F9C232F655B6C");
        let mut otp = commissioned_board("fire-40-a", BoardSize::L).await;
        commissioning(&mut otp, "fire-40-a").await;
    }
    for (n, status) in (3..).zip(&unread) {
        println!("~   {}", network_line(&found(n), status));
    }
}

#[tokio::test]
async fn a_network_scan() {
    network_scan(false).await;
    println!();
    network_scan(true).await;
}

/// A scan that finds nothing, and a scan of USB and the network.
#[test]
fn usb_and_the_network() {
    println!("$ onerom scan --network");
    heading(&Sources::Network, None, 0);
    println!();
    println!("$ onerom scan --usb --network");
    heading(&Sources::UsbAndNetwork, None, 3);
    println!("~   {}", stopped());
    println!("~   {}", network_line(&found(1), &running()));
    let password = network_status(&NetworkOneRom::PasswordRequired, false);
    println!("~   {}", network_line(&found(3), &password));
}

/// `scan --airfrog` lists the One ROM fitted to that Airfrog.
#[test]
fn an_airfrog_scan() {
    println!("$ onerom scan --airfrog airfrog.local");
    heading(&Sources::Airfrog("airfrog.local"), None, 1);
    println!("~   {}", running());
}

/// `--board` lists the One ROMs on that board, and the Airfrogs whose One ROM
/// wasn't read.
#[test]
fn a_network_scan_for_a_board() {
    println!("$ onerom scan --network --board fire-24-f");
    heading(&Sources::Network, Some("fire-24-f"), 2);
    println!("~   {}", network_line(&found(1), &running()));
    let password = network_status(&NetworkOneRom::PasswordRequired, false);
    println!("~   {}", network_line(&found(3), &password));
}

/// `--slots` shows each One ROM's slots beneath its line: a running One ROM
/// with 2 slots and a stopped board whose firmware is newer than this build
/// reads. An Airfrog whose One ROM wasn't read has its line alone. The slot
/// count, slot headings and reasons come from running the code. The chip
/// lines are written.
#[tokio::test]
async fn a_network_scan_with_slots() {
    use crate::inspect::{slot_count_line, slot_heading, slot_override_lines};
    use crate::test_board::image_addr_mon;
    use onerom_cli::image::parse_firmware;

    let image = parse_firmware(&image_addr_mon(None, &[None, None]).await).await;
    let metadata = image
        .as_schema()
        .and_then(|onerom| onerom.metadata())
        .unwrap();
    let reasons = unrecognised_reasons(newer_firmware_flash()).await;
    println!("$ onerom scan --network --slots --unrecognised");
    heading(&Sources::Network, None, 3);
    println!("~ ---");
    println!("~ {}", network_line(&found(1), &running()));
    println!(
        "  {}",
        slot_count_line(metadata.rom_slots.len(), Some(0), false)
    );
    for (n, slot) in metadata.rom_slots.iter().enumerate() {
        println!("  {}", slot_heading(n, n == 0, false));
        for line in slot_override_lines(slot) {
            println!("{line}");
        }
        println!("~     Chip 0: 2364");
    }
    println!("~ ---");
    println!("~ {}", network_line(&found(2), UNRECOGNISED));
    for line in unrecognised_firmware_lines(&reasons) {
        println!("  {line}");
    }
    println!("~ ---");
    let password = network_status(&NetworkOneRom::PasswordRequired, false);
    println!("~ {}", network_line(&found(3), &password));
}

/// `--airfrog` asks for the password of an Airfrog that has one. It isn't
/// echoed.
#[test]
fn the_password_prompt() {
    println!("$ onerom scan --airfrog airfrog.local");
    println!("~ Password for airfrog.local: ");
}

/// The error for a failure accessing `host`, `reason` from Airfrog's client.
fn accessing(host: &str, reason: AirfrogError) -> Error {
    Error::Airfrog {
        host: host.to_string(),
        reason: reason.to_string(),
    }
}

#[test]
fn errors() {
    let connect = |reason: &str| AirfrogError::Connect(reason.to_string());
    for (line, error) in [
        (
            "onerom scan --airfrog airfrog.local < /dev/null",
            Error::AirfrogPasswordRequired("airfrog.local".to_string()),
        ),
        (
            "onerom scan --airfrog airfrog.local",
            Error::AirfrogNoPassword,
        ),
        (
            "onerom scan --airfrog airfrog.local --airfrog-password wrong",
            accessing("airfrog.local", AirfrogError::LoginFailed),
        ),
        (
            "onerom scan --airfrog airfrog.local --airfrog-password secret",
            accessing("airfrog.local", AirfrogError::LoginBlocked(Some(30))),
        ),
        (
            "onerom scan --airfrog airfrog.local",
            Error::AirfrogNoOneRom("airfrog.local".to_string()),
        ),
        (
            "onerom inspect slots --airfrog airfrog.local",
            accessing("airfrog.local", AirfrogError::Busy(String::new())),
        ),
        (
            "onerom inspect slots --airfrog airfrog.local",
            accessing(
                "airfrog.local",
                AirfrogError::Busy("slot-switcher".to_string()),
            ),
        ),
        (
            "onerom scan --airfrog nosuch.local",
            accessing("nosuch.local", connect("Host not found")),
        ),
        (
            "onerom scan --airfrog 192.168.1.99",
            accessing("192.168.1.99", connect("Connection timed out")),
        ),
        (
            "onerom scan --airfrog 192.168.1.50",
            accessing("192.168.1.50", connect("Connection refused")),
        ),
        (
            "onerom scan --airfrog 10.9.9.9",
            accessing("10.9.9.9", connect("Host unreachable")),
        ),
        (
            "onerom scan --airfrog airfrog.local",
            accessing("airfrog.local", AirfrogError::TooManyConnections),
        ),
        (
            "onerom scan --airfrog airfrog.local --airfrog-password secret",
            accessing("airfrog.local", AirfrogError::LoginTimeout),
        ),
        (
            "onerom control reboot --stopped --airfrog airfrog.local",
            Error::Airfrog {
                host: "airfrog.local".to_string(),
                reason: "One ROM didn't enter its bootloader".to_string(),
            },
        ),
        (
            "onerom control reboot --stopped --airfrog airfrog.local",
            accessing("airfrog.local", AirfrogError::NotOffered),
        ),
    ] {
        println!("$ {line}");
        written_failure(&error);
        println!();
    }
}

#[test]
fn refused_lines_() {
    refused_lines(&[
        "onerom scan --airfrog airfrog.local --usb",
        "onerom scan --airfrog airfrog.local --network",
        "onerom scan --airfrog airfrog.local --vid-pid 1234:abcd",
        "onerom scan --airfrog http://airfrog.local",
        "onerom inspect info --airfrog-password secret",
    ]);
}

#[test]
fn scan_help() {
    help(&["onerom", "scan", "--help"]);
}

/// `control reboot --stopped` resets a One ROM that isn't responding into its
/// bootloader. Written from the command's output.
#[test]
fn a_stopped_reboot_of_a_one_rom_that_isnt_responding() {
    println!("$ onerom control reboot --stopped --airfrog airfrog.local");
    println!("~ Rebooting device...");
    println!("~ Rebooted device into stopped mode");
}
