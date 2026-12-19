// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Generates the socket and header pin tables for every Fire board.

use onerom_config::chip::ChipType;
use onerom_config::hw::{Board, HeaderRole, HeaderSlot, Model};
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

/// The name of a socket pin with no GPIO, such as VCC.
fn power(chip: ChipType, pin: u8) -> String {
    chip.power_pins()
        .iter()
        .find(|power| power.pin == pin)
        .map_or_else(|| "NC".to_string(), |power| power.name.to_uppercase())
}

struct Pin {
    name: String,
    pin: String,
    gpios: Vec<u8>,
    header_pin: Option<HeaderPin>,
}

impl Pin {
    fn row(&self) -> String {
        let gpio = |i: usize| {
            self.gpios
                .get(i)
                .map_or_else(|| "NO_GPIO".to_string(), u8::to_string)
        };
        assert!(self.gpios.len() <= 2, "{} has too many GPIOs", self.name);
        format!(
            "    {{ \"{}\", {}, {{ {}, {} }} }},",
            self.name,
            self.pin,
            gpio(0),
            gpio(1)
        )
    }
}

/// Every socket pin in order, then the header pins wired to GPIOs.
fn pins(board: &Board) -> Vec<Pin> {
    let chip = chip_type(board);
    let socket = (1..=board.chip_pins()).map(|pin| {
        let gpios = board.gpios_for_socket_pin(pin).to_vec();
        let name = if gpios.is_empty() {
            power(chip, pin)
        } else {
            signal(chip, pin)
        };
        Pin {
            name,
            pin: pin.to_string(),
            gpios,
            header_pin: None,
        }
    });

    let header = HeaderPin::all_on(board).map(|pin| {
        // An X pin can be wired to two GPIOs.
        let gpios = match pin {
            HeaderPin::X1 => board.gpios_for_x_pin(1).to_vec(),
            HeaderPin::X2 => board.gpios_for_x_pin(2).to_vec(),
            _ => pin.gpio_on(board).into_iter().collect(),
        };
        Pin {
            name: pin.silkscreen().to_string(),
            pin: "HEADER_PIN".to_string(),
            gpios,
            header_pin: Some(pin),
        }
    });

    socket.chain(header).collect()
}

fn label(role: &HeaderRole) -> String {
    match role {
        HeaderRole::Power5V => "5V".to_string(),
        HeaderRole::Gnd => "GND".to_string(),
        HeaderRole::Run => "RUN".to_string(),
        HeaderRole::Bootsel => "BOOTSEL".to_string(),
        HeaderRole::Select(bit) => HeaderPin::Select(*bit).silkscreen().to_string(),
        HeaderRole::Swclk => "SWCLK".to_string(),
        HeaderRole::Swdio => "SWDIO".to_string(),
        HeaderRole::X1 => HeaderPin::X1.silkscreen().to_string(),
        HeaderRole::X2 => HeaderPin::X2.silkscreen().to_string(),
        HeaderRole::Addr(line) => format!("A{line}"),
    }
}

/// The index of the pin a header role is wired to, if it has a GPIO.
fn role_pin(board: &Board, pins: &[Pin], role: &HeaderRole) -> Option<usize> {
    let header_pin = match role {
        HeaderRole::Select(bit) => HeaderPin::Select(*bit),
        HeaderRole::X1 => HeaderPin::X1,
        HeaderRole::X2 => HeaderPin::X2,
        HeaderRole::Addr(line) => {
            // A broken out address line is also a socket pin.
            let gpio = board.addr_pins()[*line as usize];
            let index = pins.iter().position(|pin| pin.gpios.contains(&gpio));
            return Some(index.unwrap_or_else(|| panic!("A{line} isn't on the socket")));
        }
        _ => return None,
    };
    pins.iter()
        .position(|pin| pin.header_pin == Some(header_pin))
}

/// The header cells, and the number of header columns.
fn header(board: &Board, pins: &[Pin]) -> (Vec<String>, u8) {
    let Some(header) = board.jumper_header() else {
        return (Vec::new(), 0);
    };

    let mut cells = Vec::new();
    let mut used = Vec::new();
    for column in header.columns {
        let rows = [Some(column.row1), Some(column.row2), column.row3];
        for (row, slot) in rows.iter().enumerate() {
            let (label, index) = match slot {
                None | Some(HeaderSlot::NotPopulated) => continue,
                Some(HeaderSlot::NotConnected) => ("n/c".to_string(), None),
                Some(HeaderSlot::Roles(roles)) => {
                    let wired = roles
                        .iter()
                        .find_map(|role| role_pin(board, pins, role).map(|i| (role, i)));
                    match wired {
                        Some((role, index)) => (label(role), Some(index)),
                        None => (label(&roles[0]), None),
                    }
                }
            };
            used.extend(index);
            let index = index.map_or_else(|| "NO_INDEX".to_string(), |i| i.to_string());
            cells.push(format!(
                "    {{ \"{label}\", {}, {}, {index} }},",
                row + 1,
                column.col
            ));
        }
    }

    for (index, pin) in pins.iter().enumerate() {
        assert!(
            pin.header_pin.is_none() || used.contains(&index),
            "{} isn't on {}'s header",
            pin.name,
            board.name()
        );
    }

    let columns = header.columns.iter().map(|c| c.col).max().unwrap_or(0);
    (cells, columns)
}

fn main() {
    let mut boards = Vec::new();
    let mut max_pins = 0;

    println!("// GENERATED FILE - DO NOT EDIT");
    println!("// Source: plugins/user/pin-diagnostics/gen-pin-map");
    for board in Model::Fire.boards() {
        let name = board.name();
        let ident = name.replace('-', "_");
        let pins = pins(board);
        let (cells, columns) = header(board, &pins);
        let swd_shared = u8::from(board.swclk_sel_pin() != NO_PIN);
        let half = usize::from(board.chip_pins() / 2);
        let name_width = pins[..half].iter().map(|p| p.name.len()).max().unwrap();

        let rows: Vec<String> = pins.iter().map(Pin::row).collect();
        println!("\nstatic const board_pin_t {ident}[] = {{");
        println!("{}\n}};", rows.join("\n"));

        let header = if cells.is_empty() {
            "NULL".to_string()
        } else {
            println!("\nstatic const header_cell_t {ident}_header[] = {{");
            println!("{}\n}};", cells.join("\n"));
            format!("{ident}_header")
        };

        max_pins = max_pins.max(pins.len());
        boards.push(format!(
            "    {{ \"{name}\", {ident}, {}, {}, {name_width}, {header}, {}, {columns}, {swd_shared} }},",
            pins.len(),
            board.chip_pins(),
            cells.len(),
        ));
    }
    println!("\nstatic const board_t BOARDS[] = {{");
    println!("{}\n}};", boards.join("\n"));
    println!("\n#define MAX_PINS {max_pins}");
}
