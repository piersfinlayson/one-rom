// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Generates the socket and header pin to GPIO table for every Fire board.

use onerom_config::chip::ChipType;
use onerom_config::hw::{Board, Model};
use onerom_config::pin::HeaderPin;

/// What the board reports for a pin it doesn't have.
const NO_PIN: u8 = 255;

/// The chip type whose signals cover every socket pin wired to a GPIO.
fn chip_type(board: &Board) -> ChipType {
    match board.chip_pins() {
        24 => ChipType::Chip2364,
        28 => ChipType::Chip27512,
        32 => ChipType::Chip27C080,
        40 => ChipType::Chip27C400,
        pins => panic!("no chip type for a {pins} pin socket"),
    }
}

fn signal(chip: ChipType, pin: u8) -> String {
    let index = |pins: &[u8]| pins.iter().position(|p| *p == pin);
    let address = index(chip.address_pins()).map(|i| format!("A{i}"));
    let data = index(chip.data_pins()).map(|i| format!("D{i}"));
    let control = chip
        .control_lines()
        .iter()
        .find(|line| line.pin == pin)
        .map(|line| line.name.to_uppercase());

    let names: Vec<String> = [address, data, control].into_iter().flatten().collect();
    assert!(!names.is_empty(), "{} pin {pin} has no name", chip.name());
    names.join("/")
}

fn row(name: &str, pin: &str, gpios: &[u8]) -> String {
    let (first, second) = match gpios {
        [first] => (first, "NO_GPIO".to_string()),
        [first, second] => (first, second.to_string()),
        _ => panic!("{name} has {} GPIOs", gpios.len()),
    };
    format!("    {{ \"{name}\", {pin}, {{ {first}, {second} }} }},")
}

fn rows(board: &Board) -> Vec<String> {
    let mut socket_pins = board.socket_pin_map().to_vec();
    socket_pins.sort();
    let chip = chip_type(board);
    let socket = socket_pins
        .iter()
        .map(|(pin, gpios)| row(&signal(chip, *pin), &pin.to_string(), gpios));

    let header = HeaderPin::all_on(board).map(|pin| {
        // An X pin can be wired to two GPIOs.
        let gpios = match pin {
            HeaderPin::X1 => board.gpios_for_x_pin(1).to_vec(),
            HeaderPin::X2 => board.gpios_for_x_pin(2).to_vec(),
            _ => pin.gpio_on(board).into_iter().collect(),
        };
        row(&pin.silkscreen().to_string(), "HEADER_PIN", &gpios)
    });

    socket.chain(header).collect()
}

fn main() {
    let mut boards = Vec::new();
    let mut max_pins = 0;

    println!("// GENERATED FILE - DO NOT EDIT");
    println!("// Source: plugins/user/pin-diagnostics/gen-pin-map");
    for board in Model::Fire.boards() {
        let name = board.name();
        let ident = name.replace('-', "_");
        let rows = rows(board);
        let swd_shared = u8::from(board.swclk_sel_pin() != NO_PIN);

        println!("\nstatic const board_pin_t {ident}[] = {{");
        println!("{}\n}};", rows.join("\n"));

        max_pins = max_pins.max(rows.len());
        boards.push(format!(
            "    {{ \"{name}\", {ident}, {}, {swd_shared} }},",
            rows.len()
        ));
    }
    println!("\nstatic const board_t BOARDS[] = {{");
    println!("{}\n}};", boards.join("\n"));
    println!("\n#define MAX_PINS {max_pins}");
}
