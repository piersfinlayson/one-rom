// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! The scenario catalogue, grouped into suites.

use crate::Suite;

pub mod descriptors;
pub mod exclusive;
pub mod gpio;
pub mod i2c;
pub mod input;
pub mod irq;
pub mod led;
pub mod log;
pub mod picobootx;
pub mod serial_port_2;
pub mod serve_slot;
pub mod standby;

/// Every suite, in the order they run.
pub static SUITES: &[Suite] = &[
    Suite {
        name: "picobootx",
        blurb: "does One ROM's picoboot extension behave?",
        scenarios: picobootx::SCENARIOS,
    },
    Suite {
        name: "gpio",
        blurb: "are bounded GPIO holds honoured?",
        scenarios: gpio::SCENARIOS,
    },
    Suite {
        name: "led",
        blurb: "do the device's LEDs do as they are told?",
        scenarios: led::SCENARIOS,
    },
    Suite {
        name: "serve_slot",
        blurb: "does One ROM serve the slot asked for?",
        scenarios: serve_slot::SCENARIOS,
    },
    Suite {
        name: "standby",
        blurb: "does standby turn on and off as asked?",
        scenarios: standby::SCENARIOS,
    },
    Suite {
        name: "log",
        blurb: "does the CDC port carry the device's log?",
        scenarios: log::SCENARIOS,
    },
    Suite {
        name: "input",
        blurb: "does what a terminal types reach the input channel?",
        scenarios: input::SCENARIOS,
    },
    Suite {
        name: "exclusive",
        blurb: "does a plugin get exclusive use of the serial port?",
        scenarios: exclusive::SCENARIOS,
    },
    Suite {
        name: "serial_port_2",
        blurb: "does serial port 2 move the user plugin's data?",
        scenarios: serial_port_2::SCENARIOS,
    },
    Suite {
        name: "irq",
        blurb: "does the reserved USB interrupt reach tinyusb's handler?",
        scenarios: irq::SCENARIOS,
    },
    Suite {
        name: "i2c",
        blurb: "does One ROM answer ORICP over I2C?",
        scenarios: i2c::SCENARIOS,
    },
    Suite {
        name: "descriptors",
        blurb: "does the device say what it is?",
        scenarios: descriptors::SCENARIOS,
    },
];
