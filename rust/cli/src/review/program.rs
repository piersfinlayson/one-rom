// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! `program`'s checks of the image and its flash steps.

use onerom_app::{BoardSize, FlashPlan, FlashStep};
use onerom_cli::Options;
use onerom_config::fw::FirmwareVersion;
use onerom_config::hw::Board;
use onerom_config::mcu::Variant;
use onerom_gen::FlashChips;
use onerom_metadata::{MaybeKnown, OneromBoardSize};

use super::firmware_build::Files;
use super::{command_of, failed, written_failure};
use crate::firmware::{accept_image, build_rom_image};
use crate::test_board::{image_file, move_slot};
use onerom_cli::error::plan_error;
use onerom_cli::program::{plan_lines, verify_line};

/// The first flash chip's length.
const FIRST_CHIP: usize = 2 * 1024 * 1024;

/// The options `line` sets. There isn't a device.
fn options(line: &str) -> Options {
    command_of(&line.split_whitespace().collect::<Vec<_>>()).1
}

fn chips(size: BoardSize) -> FlashChips {
    FlashChips::new(Variant::RP2350, size)
}

/// Prints the transcript of `line` programming `image` on a fire-40-a, up to
/// the image check.
async fn check_image(line: &str, image: &[u8]) {
    println!("$ {line}");
    let options = options(line);
    let force = line.contains("--force");
    let checked = onerom_app::check_image(image.to_vec(), Some(Board::Fire40A)).await;
    match accept_image(&options, checked, force, Some(Board::Fire40A)) {
        Ok(_) => println!("~ (continues)"),
        Err(e) => failed(e),
    }
}

/// An image file shorter than its slots, one with a slot between the flash
/// chips, then one longer than the first chip without a slot on the second.
/// Each without and with `--force`.
#[tokio::test]
async fn an_image_file_that_doesnt_match_its_slots() {
    let mut short = image_file(BoardSize::M, 3).await;
    short.truncate(short.len() - 4096);
    let damaged = move_slot(image_file(BoardSize::M, 3).await, 2, 0x1030_0000).await;
    let mut long = image_file(BoardSize::M, 3).await;
    long.resize(FIRST_CHIP + 4096, 0xFF);
    for (name, image) in [
        ("an image file 4KB shorter than its slots", short),
        ("an image file with slot 2 between the flash chips", damaged),
        ("an M image file padded past the first chip", long),
    ] {
        println!("### {name}");
        check_image("onerom program --firmware image.bin", &image).await;
        println!();
        check_image("onerom program --firmware image.bin --force", &image).await;
        println!();
    }
}

/// Prints the transcript of `onerom program --firmware image.bin` refusing
/// `image` for a stopped One ROM with `chips` whose recorded size is `size`.
/// The lines before the refusal are the same as for any image.
fn refuse_plan(image: &[u8], chips: &FlashChips, size: Option<MaybeKnown<OneromBoardSize>>) {
    println!("$ onerom program --firmware image.bin");
    let error = FlashPlan::new(image, chips).unwrap_err();
    failed(plan_error(error, image.len(), size));
}

/// An image that uses the second chip, for a board without one of each
/// recorded size. Each has an M board's chips.
#[tokio::test]
async fn the_second_chip_on_a_board_without_one() {
    use OneromBoardSize::{BoardSizeM, BoardSizeOther, BoardSizeUnknown};
    for (name, size) in [
        ("an M fire-40-a", Some(MaybeKnown::Known(BoardSizeM))),
        (
            "a fire-40-a neither M nor L",
            Some(MaybeKnown::Known(BoardSizeOther)),
        ),
        (
            "a fire-40-a whose size isn't recorded",
            Some(MaybeKnown::Known(BoardSizeUnknown)),
        ),
        ("a fire-40-a whose size couldn't be read", None),
    ] {
        println!("### an L image on {name}");
        refuse_plan(
            &image_file(BoardSize::L, 4).await,
            &chips(BoardSize::M),
            size,
        );
        println!();
    }
}

/// An image larger than an L board's two chips.
#[tokio::test]
async fn an_image_larger_than_an_l_board() {
    let mut image = image_file(BoardSize::L, 4).await;
    image.resize(2 * FIRST_CHIP + 4096, 0xFF);
    println!("### an image 4KB larger than an L fire-40-a's flash");
    let l = Some(MaybeKnown::Known(OneromBoardSize::BoardSizeL));
    refuse_plan(&image, &chips(BoardSize::L), l);
}

/// Prints the lines `--verbose` shows programming and verifying `image` on a
/// board with `chips`. The lines before and after are unchanged.
fn verbose_steps(image: &[u8], chips: &FlashChips) {
    println!("$ onerom program --firmware image.bin --verify --verbose");
    println!("~ (the lines before are unchanged)");
    println!("~ Programming device - DO NOT DISCONNECT");
    let plan = FlashPlan::new(image, chips).unwrap();
    for line in plan_lines(&plan) {
        println!("{line}");
    }
    for step in plan.steps() {
        if let FlashStep::Write { addr, data } = *step {
            println!("{}", verify_line(addr, data));
        }
    }
    println!("~ Verification passed");
    println!("~ (the lines after are unchanged)");
}

/// An image on the first chip, then one that uses the second.
#[tokio::test]
async fn verbose_steps_for_each_image() {
    println!("### an M image on an L fire-40-a");
    verbose_steps(&image_file(BoardSize::M, 3).await, &chips(BoardSize::L));
    println!();
    println!("### an L image on an L fire-40-a");
    verbose_steps(&image_file(BoardSize::L, 4).await, &chips(BoardSize::L));
}

/// Four 512KB sets for a running M fire-40-a. `program` builds for the One
/// ROM's size, so it doesn't advise `--size`.
#[tokio::test]
async fn a_set_that_doesnt_fit_an_m_one_rom() {
    let files = Files::new(8, 4);
    let line = "onerom program --config sets.json --base-firmware base.bin";
    println!("### a running M fire-40-a");
    println!("$ {line}");
    let words = files.words(line);
    let config = std::fs::read_to_string(&words[3]).unwrap();
    let result = build_rom_image(
        &options(line),
        &config,
        FirmwareVersion::new(0, 8, 0, 0),
        Board::Fire40A,
        Variant::RP2350,
        BoardSize::M,
        false,
        &onerom_cli::CliFetch,
        |_| Ok(()),
        onerom_cli::byte_order::reporter(false),
    )
    .await;
    match result {
        Ok(_) => println!("~ (built)"),
        Err(e) => failed(e),
    }
}

#[tokio::test]
async fn a_reset_host_pin_that_isnt_reserved() {
    use crate::program::unreserved_reset_pin;
    use crate::test_board::image_2364;
    use onerom_cli::image::parse_firmware;
    use onerom_cli::pin::parse_pin;

    let pin = parse_pin("x1")
        .unwrap()
        .resolve(Some(&Board::Fire24F))
        .unwrap();
    for (name, reserved) in [
        ("an image that doesn't reserve X1", &[][..]),
        ("an image that reserves X1", &["x1"][..]),
    ] {
        println!("### {name}");
        println!("$ onerom program --firmware image.bin --reset-host x1");
        let image = parse_firmware(&image_2364(1, reserved).await).await;
        if let Some(warning) = unreserved_reset_pin(&image, pin) {
            println!("Warning: {warning}");
        }
        println!("~ (continues)");
        println!();
    }
}

#[tokio::test]
async fn a_reset_host_pin_a_slot_uses() {
    use crate::test_board::image_2364_sets;
    use onerom_cli::image::parse_firmware;
    use onerom_cli::pin::parse_pin;

    for (name, board, sets, pin) in [
        ("an address line", Board::Fire24F, &["single"][..], "gpio16"),
        (
            "bank select on X1",
            Board::Fire24F,
            &["single", "banked"][..],
            "x1",
        ),
        (
            "bank select on X1, the GPIO a banked set doesn't read",
            Board::Fire28C,
            &["banked"][..],
            "gpio9",
        ),
        (
            "bank select on X1 in two slots",
            Board::Fire24F,
            &["banked", "single", "banked"][..],
            "x1",
        ),
    ] {
        println!("### {name}, {board}");
        println!("$ onerom program --firmware image.bin --reset-host {pin}");
        let pin = parse_pin(pin).unwrap().resolve(Some(&board)).unwrap();
        let image = parse_firmware(&image_2364_sets(board, sets, &[]).await).await;
        match crate::control::refuse_reset_pin_in_use(&image, pin) {
            Ok(()) => println!("~ (continues)"),
            Err(e) => failed(e),
        }
        println!();
    }
}

#[test]
fn a_reset_host_pin_the_board_uses() {
    use onerom_cli::pin::parse_pin;

    // GPIO29 is fire-24-f's status LED and RGB LED.
    let line = "onerom program --firmware image.bin --reset-host gpio29";
    println!("### fire-24-f");
    println!("$ {line}");
    let pin = parse_pin("gpio29").unwrap();
    match crate::control::check_reset_pin(&options(line), &pin, Some(&Board::Fire24F)) {
        Ok(_) => println!("~ (continues)"),
        Err(e) => failed(e),
    }
}

/// `--serial` selecting a One ROM another program has open, then one that
/// isn't connected. Finding the One ROM needs USB.
#[test]
fn a_serial_one_rom_that_cant_be_used() {
    use onerom_cli::Error;
    use onerom_cli::usb::AccessFailure;

    println!("$ onerom program --serial E7E47917A0C2B0CE --firmware image.bin");
    written_failure(&Error::DeviceInaccessible {
        serial: "E7E47917A0C2B0CE".to_string(),
        failure: AccessFailure::NotOpened,
    });
    println!();
    println!("$ onerom program --serial 62CD9AE3C0771A7E --firmware image.bin");
    written_failure(&Error::DeviceNotFound("62CD9AE3C0771A7E".to_string()));
}

#[test]
fn help() {
    super::help(&["onerom", "program", "--help"]);
}

/// Each of these fails to parse:
/// - a value above the maximum
/// - a value with a unit
/// - the option with `--no-config`
#[test]
fn an_addr_mon_min_cs_act_ns_that_fails_to_parse() {
    super::refused_lines(&[
        "onerom program --config sets.json --addr-mon-min-cs-act-ns 2541",
        "onerom program --config sets.json --addr-mon-min-cs-act-ns 140ns",
        "onerom program --no-config --addr-mon-min-cs-act-ns 140",
    ]);
}

/// Each of these fails to parse:
/// - an unsupported slew rate
/// - an unsupported drive strength
/// - each option with `--no-config`
#[test]
fn a_data_slew_or_drive_that_fails_to_parse() {
    super::refused_lines(&[
        "onerom program --config sets.json --data-slew medium",
        "onerom program --config sets.json --data-drive 6mA",
        "onerom program --no-config --data-slew slow",
        "onerom program --no-config --data-drive 4mA",
    ]);
}

/// Each option written into a firmware the CLI builds, with a firmware it
/// doesn't build.
const BUILD_OPTIONS: [&str; 12] = [
    "--config-name c64",
    "--config-description c64",
    "--save-config c64.json",
    "--instance-name kernal",
    "--serial-override 0001",
    "--logging",
    "--disable-swd",
    "--turbo-boot",
    "--reserve-pin x1",
    "--addr-mon-min-cs-act-ns 140",
    "--data-slew slow",
    "--data-drive 4mA",
];

/// Each of these fails to parse.
#[test]
fn a_build_option_with_a_prebuilt_image() {
    let lines: Vec<String> = BUILD_OPTIONS
        .iter()
        .map(|option| format!("onerom program --firmware image.bin {option}"))
        .collect();
    super::refused_lines(&lines);
}

/// Each fails to parse except the last three, which have `--no-config` or a
/// config source.
#[test]
fn a_base_firmware_without_a_config_or_slot() {
    let mut lines: Vec<String> = BUILD_OPTIONS
        .iter()
        .chain(&["--plugin usb", "--no-plugin"])
        .map(|option| format!("onerom program --base-firmware base.bin {option}"))
        .collect();
    lines.push("onerom program --base-firmware base.bin --no-config --config-name c64".into());
    lines.push("onerom program --base-firmware base.bin".into());
    lines.push("onerom program --base-firmware base.bin --no-config".into());
    lines.push(
        "onerom program --base-firmware base.bin --config c64.json --instance-name kernal".into(),
    );
    lines.push(
        "onerom program --base-firmware base.bin --slot file=kernal.bin,type=2364 --instance-name kernal"
            .into(),
    );
    super::refused_lines(&lines);
}
