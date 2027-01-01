// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Argument definitions for `onerom update` and `onerom clone`.

use crate::args::CommandTrait;
use crate::utils::{get_supported_boards, parse_u8};
use clap::{Args, Subcommand};
use enum_dispatch::enum_dispatch;
use onerom_config::hw::Board;
use onerom_gen::{SizeHandling, Transform, parse_transform_list};

#[derive(Debug, Args)]
pub struct UpdateArgs {
    #[command(subcommand)]
    pub command: UpdateCommands,
}

impl CommandTrait for UpdateArgs {
    fn requires_device(&self) -> bool {
        self.command.requires_device()
    }

    fn uses_device(&self) -> bool {
        self.command.uses_device()
    }
}

#[enum_dispatch(CommandTrait)]
#[derive(Debug, Subcommand)]
pub enum UpdateCommands {
    /// Change a One ROM's firmware version, keeping its configuration and ROM
    /// images.
    ///
    /// Every One ROM is built from a combination of configuration and ROM
    /// images. This command retrieves the config and ROM images used to build
    /// a One ROM's firmware and programs the One ROM with another firmware
    /// version built from them.
    ///
    /// Each published plugin is updated to its latest compatible release and
    /// any stored plugin data is reset.
    ///
    /// Examples:
    ///
    ///   onerom update firmware
    ///
    ///   onerom update firmware --version 0.8.1
    Firmware(UpdateFirmwareArgs),

    /// Replace a ROM image in a slot, keeping the configuration and the other
    /// ROM images.
    ///
    /// Every One ROM is built from a combination of configuration and ROM
    /// images. This command retrieves the config and ROM images used to build
    /// a One ROM's firmware, replaces one ROM image and programs the One ROM
    /// with firmware built from them.
    ///
    /// The new ROM image has the same chip type and chip-select settings as the
    /// one it's replacing.
    ///
    /// Examples:
    ///
    ///   onerom update slot --slot 2 --image kernal.bin
    ///
    ///   onerom update slot --slot 3 --chip 1 --image char.bin
    Slot(UpdateSlotArgs),

    /// Add ROM slots after the existing slots.
    ///
    /// Every One ROM is built from a combination of configuration and ROM
    /// images. This command retrieves the config and ROM images used to build
    /// a One ROM's firmware, adds the new slots and reprograms One ROM.
    ///
    /// Examples:
    ///
    ///   onerom update add-slot --slot file=basic.bin,type=2364,cs1=active-low
    ///
    ///   onerom update add-slot --slot file=basic.bin,type=2364,cs1=active-low --slot file=char.bin,type=2332,cs1=active-low,cs2=active-high
    AddSlot(UpdateAddSlotArgs),

    /// Add or replace a plugin keeping the rest of the configuration.
    ///
    /// Every One ROM is built from a combination of configuration and ROM
    /// images. Plugins are listed in the config. This command retrieves the
    /// config and ROM images used to build a One ROM's firmware, adds the
    /// plugin to the config and programs the One ROM with firmware built from
    /// them.
    ///
    /// A user plugin requires a system plugin.
    ///
    /// Examples:
    ///
    ///   onerom update plugin --plugin usb
    ///
    ///   onerom update plugin --plugin host-control
    Plugin(UpdatePluginArgs),

    /// Set a ROM slot to boot from instead of using the image select jumpers.
    ///
    /// Requires firmware v0.8.2 or later.
    ///
    /// Examples:
    ///
    ///   onerom update boot-slot --slot 2
    ///
    ///   onerom update boot-slot --clear
    BootSlot(UpdateBootSlotArgs),

    /// Commit the live ROM image to flash (not yet supported).
    ///
    /// The live ROM image is written to its slot in flash so it survives power
    /// cycles.
    ///
    /// Examples:
    ///
    ///   onerom update commit
    ///
    ///   onerom update commit --slot 2
    Commit(UpdateCommitArgs),
}

/// Options for every command that rebuilds a One ROM.
#[derive(Debug, Args)]
pub struct RebuildArgs {
    /// Continue despite non-fatal problems. Each problem is printed as a
    /// warning.
    #[arg(long, short)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct UpdateFirmwareArgs {
    /// Firmware version to change to. Defaults to the latest release.
    #[arg(long, value_name = "VERSION", conflicts_with = "base_firmware")]
    pub version: Option<String>,

    /// Local base firmware to build with instead of downloading a release.
    #[arg(long, value_name = "FILE")]
    pub base_firmware: Option<String>,

    /// Plugin to add or replace. May be repeated.
    ///
    /// For the format see '--plugin' in 'onerom program --help'.
    #[arg(long, value_name = "SPEC")]
    pub plugin: Vec<String>,

    #[command(flatten)]
    pub rebuild: RebuildArgs,
}

impl CommandTrait for UpdateFirmwareArgs {
    fn requires_device(&self) -> bool {
        true
    }
}

#[derive(Debug, Args)]
pub struct UpdateSlotArgs {
    /// Slot being updated. For slot numbering see
    /// 'onerom inspect slots'.
    #[arg(long, value_name = "INDEX", value_parser = parse_u8)]
    pub slot: u8,

    /// Chip to replace in a slot with multiple chips. Chips are numbered
    /// from 0.
    #[arg(long, value_name = "INDEX", value_parser = parse_u8)]
    pub chip: Option<u8>,

    /// ROM image file or http(s) URL.
    #[arg(long, value_name = "FILE")]
    pub image: String,

    /// Transform the ROM image: swap_bytes,
    /// deinterleave:<offset>/<stride>[/<bytes>]. Join several with + to apply
    /// them in order.
    #[arg(long, value_name = "LIST", value_parser = parse_transforms)]
    pub transform: Option<::std::vec::Vec<Transform>>,

    /// Fit a ROM image of a different size to the chip: none, duplicate (or
    /// dup), truncate (or trunc), pad.
    #[arg(
        long,
        value_name = "HANDLING",
        default_value = "none",
        value_parser = parse_size_handling
    )]
    pub size_handling: SizeHandling,

    #[command(flatten)]
    pub rebuild: RebuildArgs,
}

fn parse_transforms(value: &str) -> Result<Vec<Transform>, String> {
    parse_transform_list(value).map_err(|e| e.to_string())
}

fn parse_size_handling(value: &str) -> Result<SizeHandling, String> {
    serde_json::from_value(serde_json::Value::String(value.to_string()))
        .map_err(|_| "expected none, duplicate, truncate or pad".to_string())
}

impl CommandTrait for UpdateSlotArgs {
    fn requires_device(&self) -> bool {
        true
    }
}

#[derive(Debug, Args)]
pub struct UpdateAddSlotArgs {
    /// ROM slot specification. May be repeated for multiple slots.
    ///
    /// For the format see '--slot' in 'onerom program --help'.
    #[arg(long, value_name = "SPEC", required = true)]
    pub slot: Vec<String>,

    #[command(flatten)]
    pub rebuild: RebuildArgs,
}

impl CommandTrait for UpdateAddSlotArgs {
    fn requires_device(&self) -> bool {
        true
    }
}

#[derive(Debug, Args)]
pub struct UpdatePluginArgs {
    /// Plugin to add.
    ///
    /// Forms:
    ///
    ///   --plugin usb                       latest compatible version by name
    ///
    ///   --plugin system/usb                with explicit type
    ///
    ///   --plugin usb,version=0.1.0         pinned version
    ///
    ///   --plugin file=path/to/plugin.bin   local or remote file
    ///
    ///   --plugin file=https://example.com/plugin.bin
    #[arg(long, value_name = "SPEC")]
    pub plugin: String,

    #[command(flatten)]
    pub rebuild: RebuildArgs,
}

impl CommandTrait for UpdatePluginArgs {
    fn requires_device(&self) -> bool {
        true
    }
}

#[derive(Debug, Args)]
#[group(required = true, multiple = false)]
pub struct UpdateBootSlotArgs {
    /// Slot to boot. For slot numbering see 'onerom inspect slots'.
    #[arg(long, value_name = "INDEX", value_parser = parse_u8)]
    pub slot: Option<u8>,

    /// Clear the boot slot so it is selected by the image select jumpers.
    #[arg(long)]
    pub clear: bool,
}

impl CommandTrait for UpdateBootSlotArgs {
    fn requires_device(&self) -> bool {
        true
    }
}

#[derive(Debug, Args)]
pub struct UpdateCommitArgs {
    /// Slot to commit. Defaults to the active slot.
    #[arg(long, value_name = "INDEX")]
    pub slot: Option<u8>,
}

impl CommandTrait for UpdateCommitArgs {
    fn requires_device(&self) -> bool {
        true
    }
}

#[derive(Debug, Args)]
pub struct CloneArgs {
    /// Source One ROM to copy from. Can be the serial number of the One ROM to
    /// copy or a firmware file.
    #[arg(long, value_name = "SOURCE")]
    pub from: String,

    /// Serial number of the destination One ROM.
    #[arg(long, value_name = "DEVICE")]
    pub to: String,

    /// Board type of the destination One ROM. Required for an uncommissioned One
    /// ROM without One ROM firmware.
    #[arg(long, short, value_name = "BOARD", value_parser = parse_board)]
    pub board: Option<Board>,

    #[command(flatten)]
    pub rebuild: RebuildArgs,
}

/// Parse a board's name.
fn parse_board(text: &str) -> Result<Board, String> {
    Board::try_from_str(text)
        .ok_or_else(|| format!("unknown board\n  Boards: {}", get_supported_boards()))
}

impl CommandTrait for CloneArgs {
    // clone's One ROMs are selected by --from and --to.
    fn requires_device(&self) -> bool {
        false
    }

    fn uses_device(&self) -> bool {
        false
    }
}
