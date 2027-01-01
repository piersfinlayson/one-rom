// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! The client library for One ROM. It finds, reads and programs One ROMs over
//! USB or via Airfrog. The [`onerom`](https://crates.io/crates/onerom) CLI and
//! One ROM Studio are built on it.
//!
//! # Finding a One ROM
//!
//! - [`device::select_device`] returns a connected One ROM as a [`Device`].
//! - [`scan::scan`] lists every connected One ROM.
//!
//! # Programming
//!
//! 1. Build the image with `onerom-gen` and `onerom-app`.
//! 2. Pass it to [`flash::plan_write`].
//! 3. Pass the plan it returns to [`usb::flash_program`].
//!
//! The CLI's
//! [`program`](https://github.com/piersfinlayson/one-rom/blob/main/rust/cli/src/program.rs)
//! command is a full example.
//!
//! # Other commands
//!
//! - [`read_back::read_back`] reads a One ROM's configuration and ROM images.
//! - [`usb`] contains the rest, for example reboot, LEDs and GPIOs.

use clap::ValueEnum;

#[cfg(feature = "airfrog")]
pub mod airfrog;
pub mod byte_order;
pub mod cdc;
pub mod colour;
pub mod device;
pub mod error;
pub mod fetch;
pub mod flash;
pub mod gpio;
pub mod hint;
pub mod image;
pub mod live;
pub mod otp;
pub mod picobootx;
pub mod pin;
pub mod plugin;
pub mod program;
pub mod ram_log;
pub mod read_back;
pub mod release;
pub mod reset;
pub mod scan;
pub mod signing;
pub mod slot;
pub mod update;
pub mod usb;

#[cfg(test)]
mod test_keys;

pub use device::{Device, DeviceState, Firmware, Link};
pub use error::{Error, FlashOperation};
pub use fetch::CliFetch;

pub const LIVE_ROM_BASE: u32 = onerom_metadata::LIVE_ROM_BASE_ADDR;
pub const LIVE_ROM_MAX_OFFSET: u32 = onerom_metadata::MAX_ROM_IMAGE_SIZE as u32;

#[derive(ValueEnum, Clone, Default, Debug)]
pub enum LogLevel {
    #[default]
    Warn,
    Info,
    Debug,
    Trace,
}

#[derive(Default)]
pub struct Options {
    pub verbose: bool,
    pub log_level: LogLevel,
    pub yes: bool,
    pub unrecognised: bool,
    pub device: Option<Device>,
    pub vid_pid: Vec<(u16, u16)>,
    /// Airfrog, as `--airfrog` selects it. Devices are reached through it
    /// alone, and USB isn't used.
    #[cfg(feature = "airfrog")]
    pub airfrog: Option<airfrog_client::Airfrog>,
}
