// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! CLI argument definitions for the One ROM command-line interface.
//!
//! The top-level structure is:
//!   onerom scan                  - Discover connected One ROMs
//!   onerom firmware <subcommand> - Firmware binary management
//!   onerom program               - Build and flash firmware to a One ROM
//!   onerom inspect <subcommand>  - Read-only One ROM state and information
//!   onerom monitor <subcommand>  - Watch a running One ROM as it works
//!   onerom console               - Talk to the retro system
//!   onerom control <subcommand>  - Transient One ROM actions
//!   onerom update <subcommand>   - Persistent One ROM modifications
//!   onerom hardware <subcommand> - One ROM hardware commissioning
//!   onerom image <subcommand>    - ROM image file manipulation
//!   onerom self <subcommand>     - One ROM CLI releases of this tool
//!
//! The --serial option is global and can be specified at any level to select
//! a specific One ROM when multiple are connected.

// rustdoc doesn't like a bunch of the doc comments, which are used for clap
// argument documentation and included in the binary.  Suppress the rustdoc
// warnings.
#![allow(rustdoc::broken_intra_doc_links)]
#![allow(rustdoc::invalid_html_tags)]
#![allow(rustdoc::bare_urls)]

/// A metadata-schema constant's value, as text, usable where Rust demands a
/// literal.
///
/// Clap takes an option's help from its doc comment, and a doc comment takes a
/// literal - so a help line stating a period or hold the firmware chose cannot
/// name the constant. It can `include_str!` a file, which `build.rs` writes for
/// every constant in the schema.
///
/// A name with no such constant fails the build, naming the file it looked for.
///
/// Build the whole help line as a `const` and give it to clap as `help = `.
/// A `#[doc = concat!(...)]` compiles but leaves the option with no help at
/// all: clap reads a doc comment as a literal and sees an unexpanded macro.
///
/// ```ignore
/// const HELP_BEACON_PERIOD: &str = concat!(
///     "Milliseconds for one blink. Defaults to ",
///     const_str!("LED_BEACON_DEFAULT_PERIOD_MS"),
///     "."
/// );
/// ```
macro_rules! const_str {
    ($name:literal) => {
        include_str!(concat!(env!("OUT_DIR"), "/const/", $name, ".txt"))
    };
}

#[cfg(feature = "airfrog")]
pub mod airfrog;
pub mod console;
pub mod control;
pub mod data_slew_drive;
pub mod firmware;
pub mod hardware;
pub mod image;
pub mod inspect;
pub mod lab;
pub mod monitor;
pub mod plugin;
pub mod program;
pub mod save;
pub mod scan;
pub mod self_cmd;
pub mod update;

use std::fmt::Display;

use clap::error::ErrorKind;
use clap::{CommandFactory, Parser, Subcommand};
use enum_dispatch::enum_dispatch;
use log::debug;
use onerom_cli::LogLevel;

use crate::utils::parse_u16_hex_only;
use onerom_cli::{Error, Options};

use console::ConsoleArgs;
use control::{
    ControlArgs, ControlCommands, ControlEraseArgs, ControlLedArgs, ControlLedBeaconArgs,
    ControlLedBlinkArgs, ControlLedCommands, ControlLedFlameArgs, ControlLedOffArgs,
    ControlLedOnArgs, ControlPinArgs, ControlPokeArgs, ControlPokeCommands, ControlPokeLiveArgs,
    ControlPokeMemoryArgs, ControlRebootArgs, ControlResetArgs, ControlRgbArgs,
    ControlRgbBeaconArgs, ControlRgbBlinkArgs, ControlRgbBreatheArgs, ControlRgbCommands,
    ControlRgbCycleArgs, ControlRgbFlameArgs, ControlRgbOffArgs, ControlRgbOnArgs,
    ControlSelectArgs, ControlStandbyArgs, ControlStandbyCommands, ControlStandbyOffArgs,
    ControlStandbyOnArgs,
};
use firmware::{
    FirmwareArgs, FirmwareBuildArgs, FirmwareChipsArgs, FirmwareCommands, FirmwareDownloadArgs,
    FirmwareInspectArgs, FirmwareReleasesArgs,
};
use hardware::{
    HardwareArgs, HardwareCommands, HardwareCommissionArgs, HardwareRequestSignatureArgs,
    HardwareSetSizeArgs, HardwareSignArgs, HardwareValidateArgs,
};
use image::{
    ImageArgs, ImageCommands, ImageConvertArgs, ImageDeinterleaveArgs, ImageSwapBytesArgs,
};
use inspect::{
    InspectArgs, InspectCommands, InspectGpioArgs, InspectHeaderArgs, InspectInfoArgs,
    InspectLedArgs, InspectOtpArgs, InspectPeekArgs, InspectPeekCommands, InspectPeekLiveArgs,
    InspectPeekMemoryArgs, InspectRgbArgs, InspectRuntimeArgs, InspectSlotsArgs, InspectSocketArgs,
    InspectTelemetryArgs,
};
use lab::{LabArgs, LabCommands, LabProgramArgs};
use monitor::{MonitorArgs, MonitorCommands, MonitorLogArgs};
use plugin::PluginArgs;
use program::ProgramArgs;
use save::SaveArgs;
use scan::ScanArgs;
use self_cmd::{SelfArgs, SelfCheckArgs, SelfCommands, SelfDownloadArgs};
use update::{
    CloneArgs, UpdateAddSlotArgs, UpdateArgs, UpdateBootSlotArgs, UpdateCommands, UpdateCommitArgs,
    UpdateFirmwareArgs, UpdatePluginArgs, UpdateSlotArgs,
};

#[enum_dispatch]
pub trait CommandTrait {
    fn requires_device(&self) -> bool;

    /// Whether the command reads a connected One ROM with these arguments.
    /// Where it doesn't, the CLI doesn't scan USB for one, so a second
    /// connected One ROM can't make it fail. A One ROM selected with
    /// `--serial` is still looked up.
    fn uses_device(&self) -> bool {
        true
    }

    /// Checks the arguments that depend on each other. It runs straight after
    /// parsing, before the CLI looks for a device.
    fn check_args(&self) -> Result<(), clap::Error> {
        Ok(())
    }
}

/// A clap error from the command at `path` below `onerom`, such as
/// `["hardware", "commission"]`. It shows that command's usage.
pub fn arg_error(path: &[&str], kind: ErrorKind, message: impl Display) -> clap::Error {
    let mut onerom = Cli::command().bin_name("onerom");
    // Sets each command's full name for its usage line.
    onerom.build();
    let mut command = &mut onerom;
    for name in path {
        command = command
            .find_subcommand_mut(name)
            .unwrap_or_else(|| panic!("onerom doesn't have the command {name}"));
    }
    command.error(kind, message)
}

/// Command line interface for One ROM - the most flexible retrom ROM replacement.
///
/// https://onerom.org/
///
/// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
///
/// Manage One ROMs, firmware, and ROM configurations. Run `onerom help
/// <command>` for detailed information on any subcommand.
///
/// Use `onerom scan` to discover connected One ROMs before running One ROM
/// commands.
///
/// Most CLI commands take either --board to identify the One ROM's board
/// type, or --serial to infer it directly from the specified One ROM.  If only
/// a single One ROM is connected and it can be identifed automatically,
/// neither --board or --serial are needed.  --board can be supplied to override
/// the current connected One ROM's board type.
///
/// Unprogrammed and unrecognised (e.g. bricked) One ROMs can be managed by
/// using the --unrecognised flag and supplying --board.
#[derive(Debug, Parser)]
#[command(name = "onerom", version = concat!("v", env!("CARGO_PKG_VERSION")), about, long_about)]
// Puts the global options under their own heading after each command's own
// options. It covers every field below so each one must be global.
#[command(next_help_heading = "Global options")]
pub struct Cli {
    /// Select a specific One ROM by serial number.
    ///
    /// Required when multiple One ROMs are connected.
    ///
    /// Accepts * and ? wildcards for partial matching.
    ///
    /// If omitted and exactly one One ROM is connected, that One ROM is
    /// used automatically.
    #[arg(global = true, long, short, value_name = "DEVICE")]
    pub serial: Option<String>,

    /// USB vendor/product ID pair (hex, e.g. 1234:abcd).
    ///
    /// Used to detect One ROMs using non-standard USB vendor/product IDs.  If
    /// specified, only those VID/PID pairs specified will be matched.
    ///
    /// Specify multiple pairs by specifying the --vid-pid argument multiple
    /// times.
    ///
    /// Use in conjunction with --unrecognised to manage One ROMs that do not
    /// have a known One ROM firmware signature, for example unprogrammed or
    /// bricked One ROMs.
    #[arg(global = true, long, visible_alias="id", value_name = "VID:PID", value_parser = parse_vid_pid, action = clap::ArgAction::Append)]
    pub vid_pid: Vec<(u16, u16)>,

    /// Use One ROM over WiFi via Airfrog.
    ///
    /// HOST is the Airfrog hostname or IP address.
    #[cfg(feature = "airfrog")]
    #[arg(
        global = true,
        long,
        short = 'A',
        visible_alias = "af",
        value_name = "HOST",
        value_parser = airfrog_cli::args::parse_host,
        conflicts_with = "vid_pid"
    )]
    pub airfrog: Option<String>,

    /// The Airfrog password.
    ///
    /// If required and not provided it is prompted for.
    #[cfg(feature = "airfrog")]
    #[arg(global = true, long, value_name = "PASSWORD", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    pub airfrog_password: Option<String>,

    /// Allow management of unrecognised and unprogrammed One ROMs.
    ///
    /// This is a global flag that can be used with any command to allow
    /// this tool to manage RP2350-based One ROMs that do not have a known One
    /// ROM firmware signature, for example unprogrammed or bricked One ROMs.
    ///
    /// Note that even unrecognised One ROMs must answer on a valid picoboot
    /// USB interface to be detected and managed by this tool.  A device that
    /// does not answer at all is ignored, with or without this flag, since it
    /// cannot be programmed either.
    ///
    /// Use with caution as this allows programming of any non-One ROM RP2350
    /// boards that are attached.
    ///
    /// Use in conjunction with --vid-pid to manage One ROMs that have
    /// unexpected USB vendor and/or product IDs.
    #[arg(global = true, visible_alias = "unrecognized", long, short)]
    pub unrecognised: bool,

    /// Auto-confirm all prompts with "yes".
    ///
    /// This is a global flag that can be used with any command to
    /// automatically answer "yes" to all prompts, allowing for non-interactive
    /// use.
    ///
    /// Use with caution, as it may lead to unintended consequences if used
    /// without fully understanding the implications of the command being
    /// run.
    #[arg(global = true, long, short)]
    pub yes: bool,

    /// Enable verbose output.
    #[arg(global = true, long, short)]
    pub verbose: bool,

    /// Set logging level.
    #[arg(global = true, long, value_enum, default_value_t = LogLevel::Warn)]
    pub log_level: LogLevel,

    #[command(subcommand)]
    pub command: Commands,
}

fn parse_vid_pid(s: &str) -> Result<(u16, u16), String> {
    let (vid, pid) = s
        .split_once(':')
        .ok_or_else(|| format!("expected VID:PID, got '{s}'"))?;
    let vid = parse_u16_hex_only(vid).map_err(|e| format!("invalid VID '{vid}': {e}"))?;
    let pid = parse_u16_hex_only(pid).map_err(|e| format!("invalid PID '{pid}': {e}"))?;
    Ok((vid, pid))
}

fn check_vid_pid_unique(vid_pid_list: &[(u16, u16)]) -> Result<(), Error> {
    let mut seen = std::collections::HashSet::new();
    for (vid, pid) in vid_pid_list {
        if !seen.insert((*vid, *pid)) {
            return Err(Error::InvalidArgument(
                "global".to_string(),
                format!("Duplicate VID:PID pair '{:04x}:{:04x}'", vid, pid),
            ));
        }
    }
    Ok(())
}

impl Cli {
    /// Checks the global options against the command's. It runs straight
    /// after parsing, as [`CommandTrait::check_args`] does.
    pub fn check_global_args(&self) -> Result<(), clap::Error> {
        #[cfg(feature = "airfrog")]
        self.check_airfrog_args()?;
        Ok(())
    }

    #[cfg(feature = "airfrog")]
    fn check_airfrog_args(&self) -> Result<(), clap::Error> {
        let (sources, network) = if let Commands::Scan(scan) = &self.command {
            (scan.usb || scan.network, scan.network)
        } else {
            (false, false)
        };
        let airfrog_command = matches!(&self.command, Commands::Airfrog(_));
        if sources && self.airfrog.is_some() {
            let source = if network { "--network" } else { "--usb" };
            return Err(arg_error(
                &["scan"],
                ErrorKind::ArgumentConflict,
                format!("the argument '--airfrog <HOST>' cannot be used with '{source}'"),
            ));
        }
        if self.airfrog_password.is_some() && self.airfrog.is_none() && !network && !airfrog_command
        {
            return Err(arg_error(
                &[],
                ErrorKind::MissingRequiredArgument,
                "the argument '--airfrog-password <PASSWORD>' requires '--airfrog <HOST>', 'scan --network' or an airfrog command",
            ));
        }
        Ok(())
    }

    /// Whether the command is `control reboot --stopped` or its alias
    /// `reboot --stopped`.
    #[cfg(feature = "airfrog")]
    pub fn stopped_reboot(&self) -> bool {
        if let Commands::Reboot(args) = &self.command {
            return args.stopped;
        }
        if let Commands::Control(control) = &self.command
            && let ControlCommands::Reboot(args) = &control.command
        {
            return args.stopped;
        }
        false
    }

    pub async fn try_into_options(&mut self) -> Result<Options, Error> {
        // Build the options struct first.
        let mut options = Options {
            log_level: self.log_level.clone(),
            verbose: self.verbose,
            yes: self.yes,
            unrecognised: self.unrecognised,
            device: None,
            vid_pid: self.vid_pid.clone(),
            #[cfg(feature = "airfrog")]
            airfrog: None,
        };

        // Check for duplicate VID/PID pairs
        check_vid_pid_unique(&options.vid_pid)?;

        // The recovery commands reach Airfrog through One ROM over USB.
        #[cfg(feature = "airfrog")]
        if self.airfrog.is_some()
            && let Commands::Airfrog(args) = &self.command
            && args.requires_device()
        {
            // Displayed without onerom's line before a failure, as an Airfrog
            // command's failure is (AW11).
            eprintln!("{}", airfrog_cli::recovery::OVER_USB);
            return Err(Error::Reported);
        }

        // The command's session with Airfrog, held until the CLI exits. A
        // command that doesn't use a device doesn't open one.
        #[cfg(feature = "airfrog")]
        if let Some(host) = &self.airfrog
            && self.command.uses_device()
        {
            let password = self.airfrog_password.clone();
            let airfrog = onerom_cli::airfrog::connect(host, password, || {
                crate::hardware::read_airfrog_password(host)
            })
            .await?;
            options.airfrog = Some(airfrog);
        }

        let requires_device = self.command.requires_device();

        // Check if command needs a device
        if let Some(device) = self.serial.as_ref()
            && !requires_device
        {
            debug!("Device {device} specified but not required, retrieving it anyway");
        }

        // If a serial was specified, select it and add it to the options,
        // unless handling a scan command (in which case we're scanning for
        // all devices that meet some criteria).
        if let Commands::Scan(scan) = &mut self.command {
            // Save off the serial for special handling in the scan case.
            scan.serial = self.serial.clone();
            #[cfg(feature = "airfrog")]
            {
                scan.airfrog_password = self.airfrog_password.clone();
            }
            return Ok(options);
        } else if let Some(serial) = self.serial.as_ref() {
            if options.verbose {
                println!("Scanning for device with serial '{}' ...", serial);
            }
            match onerom_cli::device::select_device(Some(serial), &options).await {
                Ok(device) => {
                    if options.verbose {
                        println!("Found device: {device}");
                    }
                    options.device = Some(device);
                }
                Err(e) => {
                    eprintln!("Error selecting device with serial '{}': {e}", serial);
                    std::process::exit(1);
                }
            }
        }

        // If no device was specified, attempt to detect one
        if options.device.is_none() && self.command.uses_device() {
            if options.verbose {
                println!("No device specified, scanning for connected devices ...");
            }
            match onerom_cli::device::select_device(None, &options).await {
                Ok(device) => {
                    if options.verbose {
                        println!("Found device: {device}");
                    }
                    options.device = Some(device);
                }
                Err(Error::NoDevices) => {
                    // No devices found, this may or may not be an error depending on the command.
                    if requires_device {
                        debug!("No devices found.");
                    }
                }
                // A stopped reboot resets One ROM through Airfrog instead.
                #[cfg(feature = "airfrog")]
                Err(Error::AirfrogNoOneRom(host)) if self.stopped_reboot() => {
                    debug!("One ROM at {host} isn't responding");
                }
                Err(e) => {
                    return Err(e);
                }
            }
        }

        Ok(options)
    }
}

#[derive(Debug, clap::Args)]
pub struct BoardArgs {
    #[command(subcommand)]
    pub command: BoardCommands,
}

impl CommandTrait for BoardArgs {
    fn requires_device(&self) -> bool {
        // Every form works offline given a board name, and the header/socket
        // views only *infer* the board from a connected device when no name is
        // supplied - they never require one. So a device is never mandatory.
        false
    }

    fn uses_device(&self) -> bool {
        match &self.command {
            BoardCommands::List(args) => args.uses_device(),
            BoardCommands::Header(args) => args.uses_device(),
            BoardCommands::Socket(args) => args.uses_device(),
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum BoardCommands {
    /// List the supported One ROM board types.
    ///
    /// Example:
    ///
    ///   onerom board list
    List(BoardListArgs),

    /// Draw a board's pin (jumper / programming) header as ASCII.
    ///
    /// The picture includes each image select and X pin's MCU GPIO and, on
    /// RP2350 (Fire) boards, whether that GPIO is 5V-tolerant or 3.3V-only.
    ///
    /// The board is taken from --board, or inferred from a connected One ROM
    /// when omitted.
    ///
    /// Examples:
    ///
    ///   onerom board header --board fire-24-f
    ///
    ///   onerom board header
    Header(BoardHeaderArgs),

    /// Draw a board's ROM socket pinout as ASCII.
    ///
    /// Without --chip-type each socket pin is labelled with the GPIO(s) behind it.
    /// With --chip-type <chip> the pins are labelled with that ROM's functions
    /// (address / data / chip-select / …); add --gpio to overlay both.
    ///
    /// The board is taken from --board, or inferred from a connected One ROM
    /// when omitted.
    ///
    /// Examples:
    ///
    ///   onerom board socket --board fire-24-f
    ///
    ///   onerom board socket --board fire-24-f --chip-type 2364
    ///
    ///   onerom board socket --board fire-24-f --chip-type 2364 --gpio
    Socket(BoardSocketArgs),
}

#[derive(Debug, clap::Args)]
pub struct BoardListArgs {}

impl CommandTrait for BoardListArgs {
    fn requires_device(&self) -> bool {
        false
    }

    fn uses_device(&self) -> bool {
        false
    }
}

#[derive(Debug, clap::Args)]
pub struct BoardHeaderArgs {
    /// Board type to show (e.g. fire-24-f). Inferred from a connected One ROM
    /// if omitted.
    #[arg(long, short, value_name = "BOARD")]
    pub board: Option<String>,
}

impl CommandTrait for BoardHeaderArgs {
    fn requires_device(&self) -> bool {
        false
    }

    fn uses_device(&self) -> bool {
        self.board.is_none()
    }
}

#[derive(Debug, clap::Args)]
pub struct BoardSocketArgs {
    /// Board type to show (e.g. fire-24-f). Inferred from a connected One ROM
    /// if omitted.
    #[arg(long, short, value_name = "BOARD")]
    pub board: Option<String>,

    /// Show ROM pin functions for this chip type (e.g. 2364) instead of GPIOs.
    #[arg(long, short = 'c', value_name = "CHIP")]
    pub chip_type: Option<String>,

    /// Overlay the GPIO(s) behind each pin onto the --chip-type function view.
    #[arg(long, requires = "chip_type")]
    pub gpio: bool,
}

impl CommandTrait for BoardSocketArgs {
    fn requires_device(&self) -> bool {
        false
    }

    fn uses_device(&self) -> bool {
        self.board.is_none()
    }
}

#[enum_dispatch(CommandTrait)]
#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Discover and list connected One ROM.
    Scan(ScanArgs),

    /// Flash One ROM firmware to a connected One ROM.
    ///
    /// This is the primary workflow for most users. The board is
    /// inferred from the connected One ROM if not specified explicitly.
    ///
    /// This command either flashes a provided firmware binary, or builds on
    /// based on the configuration provided.
    ///
    /// With a single One ROM connected and a config file:
    ///
    ///   onerom program --config c64.json
    ///
    /// With a config file URL:
    ///
    ///   onerom program --config https://images.onerom.org/configs/c64.json
    ///
    /// With multiple One ROMs connected, using a wildcard to select the target
    /// One ROM:
    ///
    ///   onerom program --serial '5*' --config c64.json
    ///
    /// With explicit ROM arguments instead of a config file:
    ///
    ///   onerom program --board fire-24-e \
    ///       --slot file=kernal.bin,type=2364,cs1=active_low \
    ///       --slot file=basic.bin,type=2364,cs1=active_low
    ///
    /// Using a local, pre-built firmware binary, containing the ROM metadata and
    /// images:
    ///
    ///   onerom program --firmware firmware.bin
    ///
    /// Using a local, pre-built minimal firmware, with no ROM metadata or images,
    /// and specifying the ROMs via arguments:
    ///
    ///   onerom program --firmware minimal.bin \
    ///       --slot file=kernal.bin,type=2364,cs1=active_low \
    ///       --slot file=basic.bin,type=2364,cs1=active_low
    ///
    /// To save the firmware to file, **as well** as programming the One ROM, use
    /// --out.
    ///
    ///   onerom program --config c64.json --out firmware.bin
    ///
    /// To generate a firmware binary without programming a One ROM, use the
    /// 'firmware' command.
    Program(ProgramArgs),

    /// Save a One ROM's configuration and ROM images to files.
    ///
    /// Every One ROM is built from a combination of configuration and ROM
    /// images. This command retrieves the config and ROM images used to
    /// build a One ROM's firmware or firmware file.
    ///
    /// Use --path to save the config and every ROM image, or --slot to save
    /// one ROM image. The file paths in config.json start with the --path
    /// directory. Use 'onerom program --config' in the directory where
    /// 'onerom save' was used. A published plugin is listed in config.json by
    /// name and isn't saved.
    ///
    /// Examples:
    ///
    ///   onerom save --slot 4 --output basic.bin
    ///
    ///   onerom save --slot 3 --chip 1 --output char.bin
    ///
    ///   onerom save --path c64
    ///
    ///   onerom save --firmware old.bin --path c64
    Save(SaveArgs),

    /// Read-only inspection of a connected One ROM.
    #[command(
        subcommand_value_name = "COMMAND",
        subcommand_help_heading = "Commands"
    )]
    Inspect(InspectArgs),

    /// Watch a running One ROM as it works.
    #[command(
        subcommand_value_name = "COMMAND",
        subcommand_help_heading = "Commands"
    )]
    Monitor(MonitorArgs),

    /// Talk to the retro system through One ROM's USB port
    ///
    /// Displays what One ROM sends, like 'monitor log', and additionally sends
    /// what you type to the retro system.
    ///
    /// Line by line by default: type, edit, press Enter.  --raw sends each key
    /// as you press it.  Ctrl-C exits.
    ///
    /// If the retro system is not reading its input pipe, typed input waits and this
    /// command says so after a second.
    ///
    /// Requirements:
    /// - Minimum firmware v0.7.3
    /// - One ROM running
    /// - USB and host-control (or other compatible) plugins
    ///
    /// Examples:
    ///
    ///   onerom console
    ///
    ///   onerom console --raw
    ///
    ///   onerom console --line-ending crlf --output session.txt
    ///
    ///   echo 'LOAD "*",8' | onerom console
    #[command(verbatim_doc_comment)]
    Console(ConsoleArgs),

    /// Perform transient actions on a connected One ROM.
    ///
    /// These actions affect the One ROM's current state but do not persist
    /// across power cycles.
    #[command(
        subcommand_value_name = "COMMAND",
        subcommand_help_heading = "Commands"
    )]
    Control(ControlArgs),

    /// Make persistent modifications to a connected One ROM.
    ///
    /// Every One ROM is built from a combination of configuration and ROM
    /// images. The firmware, slot, add-slot and plugin commands retrieve the
    /// config and ROM images used to build a One ROM's firmware, make one
    /// change and program the One ROM with firmware built from the result.
    ///
    /// Each change is written to the One ROM's flash so it survives power
    /// cycles.
    #[command(
        subcommand_value_name = "COMMAND",
        subcommand_help_heading = "Commands"
    )]
    Update(UpdateArgs),

    /// Copy a One ROM or firmware file to another One ROM.
    ///
    /// Every One ROM is built from a combination of configuration and ROM
    /// images. This command retrieves the config and ROM images used to build
    /// the source One ROM's firmware or firmware file and programs the
    /// destination One ROM with firmware built from them.
    ///
    /// The destination can be a different board type. Its board must:
    ///
    /// - support the source's chip types
    ///
    /// - have the source's reserved pins
    ///
    /// - have room for the source's ROM images
    ///
    /// Otherwise the destination isn't programmed. A programmed destination
    /// has the source's firmware version, and its own instance name and USB
    /// serial override.
    ///
    /// Examples:
    ///
    ///   onerom clone --from E126C9F97C10ADAC --to FC9D67248E8E8023
    ///
    ///   onerom clone --from old.bin --to FC9D67248E8E8023
    Clone(CloneArgs),

    /// Commission and check a One ROM's hardware.
    ///
    /// Commissioning writes the board's identity and other manufacturing
    /// information to the RP2350's OTP memory with a signature. OTP cannot be
    /// erased.
    #[command(
        subcommand_value_name = "COMMAND",
        subcommand_help_heading = "Commands"
    )]
    Hardware(HardwareArgs),

    /// Manage One ROM Lab.
    #[command(
        subcommand_value_name = "COMMAND",
        subcommand_help_heading = "Commands"
    )]
    Lab(LabArgs),

    /// Manipulate ROM image files.
    ///
    /// File-based operations for preparing and transforming ROM binary images
    /// before programming. No device connection required.
    ///
    /// Example:
    ///
    ///   onerom image swap-bytes --input kick.bin --output kick-swapped.bin
    #[command(
        subcommand_value_name = "COMMAND",
        subcommand_help_heading = "Commands"
    )]
    Image(ImageArgs),

    /// Read data from One ROM's live ROM image.
    ///
    /// Top-level alias for `inspect peek live`. See `onerom inspect peek live --help`
    /// for full documentation.
    ///
    /// Example:
    ///
    ///   onerom peek --address 0x100 --length 64
    Peek(InspectPeekLiveArgs),

    /// Write data to One ROM's live ROM image.
    ///
    /// Top-level alias for `control poke live`. See `onerom control poke live --help`
    /// for full documentation.
    ///
    /// Example:
    ///
    ///   onerom poke --address 0x100 --input patch.bin
    Poke(ControlPokeLiveArgs),

    /// Reboot a One ROM.
    ///
    /// Restarts a selected One ROM. The One ROM re-initialises and
    /// resumes serving ROM images after the reboot.
    ///
    /// By default, this command briefly pauses after a reboot to give the
    /// One ROM time to re-enumerate.
    ///
    /// Example:
    ///
    ///   onerom reboot
    Reboot(ControlRebootArgs),

    /// Build, inspect, and manage One ROM firmware binaries.
    ///
    /// Used to build complete One ROM firmware binaries from configuraton files,
    /// command line configuation, and also inspect firmware binaries.
    ///
    /// Use `program` to flash firmware to a One ROM - `program` can also
    /// build the firmware as part of the programming process.
    #[command(
        subcommand_value_name = "COMMAND",
        subcommand_help_heading = "Commands"
    )]
    Firmware(FirmwareArgs),

    /// List available One ROM plugins.
    ///
    /// Displays plugins from the release manifest with version and minimum
    /// firmware version information.
    Plugin(PluginArgs),

    /// List supported chip types.
    ///
    /// For a board, displays each chip type it can emulate with the flash each
    /// one uses, or with --all, every chip type grouped by pin count.
    ///
    /// Examples:
    ///
    ///   onerom chips --board fire-24-e
    ///
    ///   onerom chips --board fire-24-e --chip-type 2364
    ///
    ///   onerom chips --all
    Chips(FirmwareChipsArgs),

    /// List supported One ROM board types, or view a board's pin layouts.
    ///
    /// `list` prints the supported One ROM board types. `header` and `socket`
    /// draw a board's pin (jumper) header and ROM socket pinout as ASCII.
    ///
    /// Examples:
    ///
    ///   onerom board list
    ///
    ///   onerom board header --board fire-24-f
    ///
    ///   onerom board socket --board fire-24-f --chip-type 2364
    #[command(
        subcommand_value_name = "COMMAND",
        subcommand_help_heading = "Commands"
    )]
    Board(BoardArgs),

    /// Manage and recover Airfrog.
    #[cfg(feature = "airfrog")]
    #[command(
        subcommand_value_name = "COMMAND",
        subcommand_help_heading = "Commands"
    )]
    Airfrog(airfrog::AirfrogArgs),

    /// Check for and download new releases of this tool.
    ///
    /// Reads the One ROM CLI's own release channel, which is separate from One
    /// ROM firmware releases. Nothing is installed: `download` fetches the
    /// published artifact for a platform, verifies it, and tells you how to
    /// install it.
    ///
    /// Examples:
    ///
    ///   onerom self check
    ///
    ///   onerom self download
    #[command(
        name = "self",
        subcommand_value_name = "COMMAND",
        subcommand_help_heading = "Commands"
    )]
    SelfCmd(SelfArgs),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A command that can run without a One ROM uses one only where its
    /// arguments don't provide what it would read from the One ROM.
    #[test]
    fn a_command_uses_a_device_only_where_it_reads_one() {
        let cases = [
            ("firmware build", true),
            ("firmware build --board fire-24-e", false),
            ("firmware inspect", true),
            ("firmware inspect --firmware f.bin", false),
            ("firmware inspect --board fire-24-e", false),
            ("firmware releases", true),
            ("firmware releases --all", false),
            ("firmware releases --board fire-24-e", false),
            ("firmware download", true),
            ("firmware download --board fire-24-e", false),
            ("firmware chips", true),
            ("firmware chips --all", false),
            ("firmware chips --board fire-24-e", false),
            ("chips", true),
            ("chips --all", false),
            ("chips --board fire-24-e", false),
            ("board header", true),
            ("board header --board fire-24-e", false),
            ("board socket", true),
            ("board socket --board fire-24-e", false),
            ("plugin", true),
            ("plugin --fw-version 0.8.0", false),
            ("board list", false),
            ("image swap-bytes --input a --output b", false),
            (
                "image deinterleave --input a --output b --offset 0 --stride 2",
                false,
            ),
            (
                "image convert --from binary --to ihex --input a --output b",
                false,
            ),
            (
                "hardware sign --chip-id E126C9F97C10ADAC --board fire-24-f \
                 --manufacturer m --key k.pem",
                false,
            ),
            ("self check", false),
            ("self download", false),
            ("inspect slots", true),
            ("save --path c64", true),
            ("save --slot 0 --output a.bin", true),
            ("save --firmware f.bin --path c64", false),
            ("update firmware", true),
            ("update slot --slot 0 --image a.bin", true),
            ("update plugin --plugin usb", true),
            ("clone --from f.bin --to E126C9F97C10ADAC", false),
        ];
        for (line, uses) in cases {
            let words: Vec<&str> = std::iter::once("onerom")
                .chain(line.split_whitespace())
                .collect();
            let cli = Cli::try_parse_from(&words).unwrap_or_else(|e| panic!("{line}: {e}"));
            assert_eq!(cli.command.uses_device(), uses, "{line}");
        }
    }

    /// `words` parsed and checked as the CLI does before it looks for a
    /// device.
    fn checked(words: &str) -> Result<Cli, clap::Error> {
        let cli = Cli::try_parse_from(words.split_whitespace())?;
        cli.command.check_args()?;
        cli.check_global_args()?;
        Ok(cli)
    }

    /// Only a stopped reboot goes ahead when Airfrog's One ROM isn't
    /// responding.
    #[cfg(feature = "airfrog")]
    #[test]
    fn a_stopped_reboot_is_recognised() {
        for (line, stopped) in [
            ("onerom control reboot --stopped", true),
            ("onerom reboot --stopped", true),
            ("onerom control reboot", false),
            ("onerom control reboot --running", false),
            ("onerom inspect info", false),
        ] {
            let cli = checked(line).unwrap();
            assert_eq!(cli.stopped_reboot(), stopped, "{line}");
        }
    }

    #[cfg(feature = "airfrog")]
    #[test]
    fn airfrog_has_a_short_flag_and_an_alias() {
        for flag in ["--airfrog", "-A", "--af"] {
            let cli = checked(&format!("onerom scan {flag} airfrog.local")).unwrap();
            assert_eq!(cli.airfrog.as_deref(), Some("airfrog.local"), "{flag}");
        }
    }

    #[cfg(feature = "airfrog")]
    #[test]
    fn airfrog_is_a_host_not_a_url() {
        for host in ["http://airfrog.local", "airfrog.local/api", "user@airfrog"] {
            assert!(
                checked(&format!("onerom scan --airfrog {host}")).is_err(),
                "{host}"
            );
        }
    }

    #[cfg(feature = "airfrog")]
    #[test]
    fn airfrog_conflicts_with_vid_pid() {
        assert!(checked("onerom scan --airfrog airfrog.local --vid-pid 1234:abcd").is_err());
    }

    /// `--airfrog` names its own source, so a scan can't also name one.
    #[cfg(feature = "airfrog")]
    #[test]
    fn scan_airfrog_conflicts_with_the_other_sources() {
        for source in ["--usb", "--network"] {
            let line = format!("onerom scan --airfrog airfrog.local {source}");
            assert!(checked(&line).is_err(), "{line}");
        }
        assert!(checked("onerom scan --usb --network").is_ok());
    }

    #[test]
    fn network_is_only_on_scan() {
        assert!(checked("onerom inspect info --network").is_err());
        assert!(checked("onerom inspect info --usb").is_err());
    }

    #[cfg(feature = "airfrog")]
    #[test]
    fn an_airfrog_password_requires_an_airfrog_or_a_network_scan() {
        assert!(checked("onerom scan --airfrog-password pw").is_err());
        assert!(checked("onerom inspect info --airfrog-password pw").is_err());
        assert!(checked("onerom scan --network --airfrog-password pw").is_ok());
        assert!(checked("onerom inspect info -A airfrog.local --airfrog-password pw").is_ok());
        assert!(checked("onerom scan --network --airfrog-password").is_err());
    }
}
