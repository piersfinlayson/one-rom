// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Argument definitions for `onerom program`.

use crate::args::data_slew_drive::{data_drive_parser, data_slew_parser};
use crate::args::{CommandTrait, arg_error};
use crate::utils::{parse_addr_mon_min_cs_act_ns, parse_u8};
use clap::Args;
use clap::error::ErrorKind;
use onerom_cli::pin::{Pin, parse_pin, parse_reserve_pin};
use onerom_cli::usb::RebootArgs;
use onerom_gen::{DataDrive, DataSlew};

// See the `const_str!` macro in this module's parent.
pub(crate) const HELP_MIN_CS_ACT: &str = "Set the minimum time in nanoseconds chip select \
     has to stay active for the address monitor to capture an access. A pulse \
     slightly longer than this may also not be captured";

pub(crate) const LONG_HELP_MIN_CS_ACT: &str = concat!(
    "Set the minimum time in nanoseconds chip select has to stay active for the \
     address monitor to capture an access. A pulse slightly longer than this may \
     also not be captured.\n\n\
     Unset, a pulse of ",
    const_str!("ADDR_MON_UNSET_MIN_CS_ACT_NS"),
    "ns or less isn't captured, or ",
    const_str!("ADDR_MON_UNSET_MIN_CS_ACT_NS_ALG_CS_2"),
    "ns or less for a 23QL384, at the default CPU frequency of ",
    const_str!("TARGET_FREQ_MHZ"),
    "MHz. With a lower value, shorter pulses can be captured. The value may need \
     tuning for a particular host. A per-slot value overrides it.\n\n\
     Requires firmware v0.8.1 or later."
);

const HELP_RESET_HOST: &str = "After programming, pulse this pin low to reset \
     the host system the One ROM is installed in, so it boots the ROM image just \
     flashed.";

const LONG_HELP_RESET_HOST: &str = concat!(
    "After programming, pulse this pin low to reset the host system the One ROM \
     is installed in, so it boots the ROM image just flashed.\n\n\
     This is the pin connected to the host's reset line, typically X1, X2 or \
     an image select pin. Reserve it with --reserve-pin.\n\n\
     The pin is checked against the image being flashed before anything is \
     written, and the pulse is sent once the programmed One ROM is back on the \
     USB bus, after --scan-slots and before --follow. It runs for each device in \
     a --batch.\n\n\
     The pulse is ",
    const_str!("GPIO_RESET_DEFAULT_HOLD_MS"),
    "ms, and the line is only ever driven low and then released. Use 'onerom \
     control reset' for a different hold, or to reset a host without programming \
     it.\n\n\
     Requires the One ROM to reboot into running mode with a USB system plugin, \
     which is why it cannot be combined with --stopped, --no-reboot or \
     --no-plugin, and needs the re-enumeration pause --fast skips."
);

// See Commands::Program in args/mod.rs for the top-level documentation of
// this command and examples.
#[derive(Debug, Args)]
pub struct ProgramArgs {
    /// ROM configuration JSON file or http(s) URL. Mutually exclusive with
    /// --slot, --config-name, --config-description, --save-config,
    /// --no-config, and --firmware.
    #[arg(
        long = "config",
        short='j',
        visible_aliases = ["config-file", "config-json", "json"],
        value_name = "FILE",
        conflicts_with_all = ["slot", "config_name", "config_description", "save_config", "no_config", "firmware"]
    )]
    pub config_file: Option<String>,

    /// ROM slot specification. May be repeated for multiple slots.
    ///
    /// Format: file=<path_or_url>,type=<romtype>[,label=<text>][,cs1=<logic>][,cs2=<logic>][,cs3=<logic>][,cs4=<logic>][,size-handling=<handling>][,format=<binary|ihex|srec>][,load-address=<addr>][,transform=<list>][,cpu-freq=<freq>][,cpu-vreg=<voltage>][,led=<bool>][,force-16-bit=<bool>][,standby=<bool>][,addr-mon-min-cs-act-ns=<ns>][,data-slew=<rate>][,data-drive=<strength>]
    ///
    /// Label: text stored in the device metadata in place of the filename.
    ///
    /// CS logic values: active-low (or 0), active-high (or 1), ignore.  The
    /// snake_case config spellings are also accepted.
    ///
    /// Required CS lines depend on chip type (e.g. 2332 requires cs1 and cs2).
    ///
    /// Size handling values: none, duplicate (or dup), truncate (or trunc), pad.
    ///
    /// Format values:
    /// - binary (default)
    /// - ihex (Intel HEX)
    /// - srec (Motorola S-record)
    ///
    /// load-address is valid only with ihex or srec. It is the address in the
    /// file that maps to byte 0 of the ROM, in decimal or 0x-/$-prefixed hex
    /// (e.g. $E000).
    ///
    /// Transform values: swap_bytes, deinterleave:<offset>/<stride>[/<bytes>].
    /// Join several with + to apply them in order.
    ///
    /// CPU frequency: e.g. 150, 150mhz, 150MHz. Values above 150MHz require
    /// confirmation (suppressed with --yes). Sets overclock automatically.
    ///
    /// Vreg voltage: e.g. 1.1, 1.10, 1.10v, 1.10V. Values above 1.10V require
    /// confirmation (suppressed with --yes). Must be a supported voltage level.
    ///
    /// Boolean values (led, force-16-bit, standby): on/off, true/false, 1/0.
    /// force-16-bit is only valid on 40-pin boards.
    ///
    /// standby=on boots One ROM into standby mode when this slot is selected.
    /// In standby mode One ROM doesn't serve the ROM. With standby=on, file is
    /// optional. Requires firmware v0.8.0 or later.
    ///
    /// addr-mon-min-cs-act-ns overrides --addr-mon-min-cs-act-ns when this slot
    /// is selected. Requires firmware v0.8.1 or later.
    ///
    /// data-slew values: slow, fast. Overrides --data-slew when this slot is
    /// selected. Requires firmware v0.8.3 or later.
    ///
    /// data-drive values: 2mA, 4mA, 8mA, 12mA. Overrides --data-drive when this
    /// slot is selected. Requires firmware v0.8.3 or later.
    ///
    /// Examples:
    ///
    ///   --slot file=kernal.bin,type=2364,cs1=active-low
    ///
    ///   --slot file=chargen.bin,type=2332,cs1=active-low,cs2=active-high
    ///
    ///   --slot file=https://example.com/basic.bin,type=2716
    ///
    ///   --slot file=https://example.com/c64/roms/901227-03.bin,type=2364,cs1=active-low,label=kernal
    ///
    ///   --slot file=small.bin,type=2364,cs1=active-low,size-handling=duplicate
    ///
    ///   --slot file=kernal.bin,type=2364,cs1=active-low,cpu-freq=200MHz,cpu-vreg=1.2V
    ///
    ///   --slot file=char.bin,type=2332,cs1=active-low,cs2=active-high,led=off
    ///
    ///   --slot file=amiga.bin,type=27C400,force-16-bit=true
    ///
    ///   --slot file=kernal.hex,type=2364,cs1=active-low,format=ihex
    ///
    ///   --slot file=kernal.hex,type=2364,cs1=active-low,format=ihex,load-address=$E000
    ///
    ///   --slot file=undersized.bin,type=2732,size=pad
    ///
    ///   --slot file=oversized.bin,type=2732,size=trunc
    ///
    ///   --slot file=halfsized.bin,type=2732,size=dup
    ///
    ///   --slot file=amiga.bin,type=27C400,transform=swap_bytes
    ///
    ///   --slot file=rom32.bin,type=27C010,transform=deinterleave:1/2/2+swap_bytes
    ///
    /// Mutually exclusive with --config, --no-config, and --firmware.
    #[arg(
        long,
        value_name = "SPEC",
        visible_alias = "rom",
        verbatim_doc_comment,
        conflicts_with_all = ["config_file", "no_config", "firmware"]
    )]
    pub slot: Vec<String>,

    /// Plugin specification. May be repeated for multiple plugins.
    ///
    /// A maximum of one system plugin and one user plugin is supported.
    ///
    /// A user plugin requires a system plugin.
    ///
    /// System plugins are always placed in slot 0, user plugins in slot 1.
    ///
    /// May be combined with --config if the config file doesn't contain a
    /// plugin. Mutually exclusive with --firmware.
    ///
    /// The USB plugin is automatically added when a system plugin isn't specified.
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
    ///
    #[arg(long, value_name = "SPEC", conflicts_with = "firmware")]
    pub plugin: Vec<String>,

    /// Build without plugins. Without this, the USB plugin is automatically
    /// added if a system plugin isn't specified.
    ///
    /// Mutually exclusive with --plugin and --firmware.
    #[arg(long, conflicts_with_all = ["plugin", "firmware"])]
    pub no_plugin: bool,

    /// Name for the generated ROM configuration.
    ///
    /// Mutually exclusive with --config.
    #[arg(long, value_name = "NAME", conflicts_with = "config_file")]
    pub config_name: Option<String>,

    /// Description for the generated ROM configuration. Defaults to
    /// "Created by the One ROM CLI" if not specified.
    ///
    /// Mutually exclusive with --config.
    #[arg(long, value_name = "DESC", visible_aliases=["desc", "description"], conflicts_with = "config_file")]
    pub config_description: Option<String>,

    /// Save the generated ROM configuration to a JSON file.
    ///
    /// Only valid with --slot or --no-config. Mutually exclusive with
    /// --config.
    #[arg(long, value_name = "FILE", conflicts_with = "config_file")]
    pub save_config: Option<String>,

    /// Flash a pre-built complete firmware binary directly.
    ///
    /// Mutually exclusive with --config, --slot, --base-firmware,
    /// and --plugin because a pre-built firmware already contains all of the
    /// ROMs, plugins, etc.  Also conflicts with --version, --config-name,
    /// --config-description, --save-config, --instance-name, --serial-override,
    /// --logging, --disable-swd, --turbo-boot, --reserve-pin,
    /// --addr-mon-min-cs-act-ns, --data-slew, --data-drive and --boot-slot.
    #[arg(
        long,
        value_name = "FILE",
        visible_alias = "fw",
        conflicts_with_all = ["config_file", "slot", "base_firmware", "version", "plugin", "config_name", "config_description", "save_config", "instance_name", "serial_override", "logging", "disable_swd", "turbo_boot", "reserve_pin", "addr_mon_min_cs_act_ns", "data_slew", "data_drive", "boot_slot"]
    )]
    pub firmware: Option<String>,

    /// Use a local minimal firmware binary instead of downloading from the
    /// release server.
    ///
    /// Without --config or --slot it requires --no-config and is flashed as
    /// is. It then can't be used with --plugin, --no-plugin, --config-name,
    /// --config-description, --save-config, --instance-name, --serial-override,
    /// --logging, --disable-swd, --turbo-boot, --reserve-pin,
    /// --addr-mon-min-cs-act-ns, --data-slew, --data-drive or --boot-slot.
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with_all = ["firmware", "version"]
    )]
    pub base_firmware: Option<String>,

    /// Confirm flashing a base firmware with no ROM configuration.
    ///
    /// Only valid with --config-name and/or --config-description.
    /// Mutually exclusive with --config, --slot, and --firmware.
    #[arg(
        long,
        conflicts_with_all = ["config_file", "slot", "firmware", "instance_name", "serial_override", "logging", "disable_swd", "turbo_boot", "reserve_pin", "addr_mon_min_cs_act_ns", "data_slew", "data_drive", "boot_slot"]
    )]
    pub no_config: bool,

    /// Target board type (e.g. fire-24-e). Inferred from connected device
    /// if not specified.
    #[arg(long, short, value_name = "BOARD")]
    pub board: Option<String>,

    /// Firmware version to build against. Defaults to the latest release.
    #[arg(
        long,
        value_name = "VERSION",
        conflicts_with_all = ["firmware", "base_firmware"]
    )]
    pub version: Option<String>,

    /// Write the built firmware to this file in addition to flashing it.
    #[arg(long, short, visible_alias = "out", value_name = "FILE")]
    pub output: Option<String>,

    /// After flashing, reboot the device into stopped mode instead of running.
    #[arg(long, short = 'p', conflicts_with = "running")]
    pub stopped: bool,

    /// After flashing, reboot the device into running mode (the default).
    #[arg(long, short = 'r', conflicts_with = "stopped")]
    pub running: bool,

    /// Do not reboot the device after flashing.
    #[arg(long, short, conflicts_with = "stopped")]
    pub no_reboot: bool,

    /// Verify flash contents after programming by reading back.
    #[arg(long)]
    pub verify: bool,

    /// Continue despite non-fatal problems, reporting each as a warning.
    #[arg(long, short)]
    pub force: bool,

    /// Mount mass storage device when rebooting into stopped mode.
    #[arg(long, short = 'm')]
    pub msd: bool,

    /// Don't pause after final reboot for the device to re-enumerate.
    #[arg(long, conflicts_with = "no_reboot")]
    pub fast: bool,

    /// Program multiple devices, with a pause for user confirmation between
    /// each one.
    ///
    /// Note that each board will be progammed with the same firmware config,
    /// including board config, as the first board.
    #[arg(long, visible_aliases = ["multiple", "multi"])]
    pub batch: bool,

    /// After programming, automatically run `onerom scan --slots` to output
    /// the contents of the programmed One ROM.
    #[arg(long, conflicts_with = "fast")]
    pub scan_slots: bool,

    /// After programming, show the One ROM's log as it is written, as
    /// `onerom monitor log` does.
    ///
    /// Runs after --scan-slots, and only once the One ROM is back on the USB
    /// bus, so it shows the boot log of the firmware just flashed.
    ///
    /// Requires the One ROM to reboot into running mode with a USB system
    /// plugin.
    #[arg(long, conflicts_with_all = ["fast", "stopped", "no_reboot", "no_plugin", "batch"])]
    pub follow: bool,

    // `help` and `long_help` rather than a doc comment, because the pulse length
    // is quoted from the metadata schema and clap reads a doc comment as a
    // literal - it would print the macro unexpanded.  See the `const_str!` macro
    // in this module's parent.
    #[arg(
        long,
        alias = "host-reset",
        value_name = "PIN",
        value_parser = parse_pin,
        conflicts_with_all = ["fast", "stopped", "no_reboot", "no_plugin"],
        help = HELP_RESET_HOST,
        long_help = LONG_HELP_RESET_HOST
    )]
    pub reset_host: Option<Pin>,

    /// Provide this One ROM with a name
    #[arg(long, visible_aliases = ["name", "instance_name", "onerom", "onerom-name", "one-rom", "one-rom-name"], value_name = "NAME", conflicts_with_all = ["no_config"])]
    pub instance_name: Option<String>,

    /// Assign this One ROM a custom USB serial number, in place of the RP2350
    /// chip ID it would otherwise report.
    ///
    /// Used by the USB plugin while One ROM is running. A stopped One ROM is on
    /// the bootrom's USB stack and continues to report the chip ID.
    #[arg(long, visible_aliases = ["serial_override"], value_name = "SERIAL", conflicts_with_all = ["no_config"])]
    pub serial_override: Option<String>,

    /// Enable logging on this One ROM firmware
    #[arg(long, visible_aliases = ["boot-logging", "boot_logging"], default_missing_value = "true", num_args = 0..=1, conflicts_with_all = ["no_config"])]
    pub logging: Option<bool>,

    /// Shut SWD down before ROM serving starts, to stop debug port SRAM
    /// accesses stealing cycles from the serving DMAs.  SWD stays up for the
    /// whole of boot (including boot logging), then goes off until the next
    /// reset.  Not a debug lockout - BOOTSEL/PICOBOOT are unaffected
    #[arg(long, visible_aliases = ["swd-disable", "swd_disable"], default_missing_value = "true", num_args = 0..=1, conflicts_with_all = ["no_config"])]
    pub disable_swd: Option<bool>,

    /// Enable turbo boot - starts ROM serving faster by not reading the image
    /// select jumpers, so the first non-plugin slot is always the one served
    /// unless --boot-slot is provided. More than one non-plugin slot is refused
    /// unless --boot-slot or --force is provided.
    #[arg(long, visible_aliases = ["turbo_boot"], default_missing_value = "true", num_args = 0..=1, conflicts_with_all = ["no_config"])]
    pub turbo_boot: Option<bool>,

    /// Reserve a pin for another use, for example a pin connected to a host's
    /// reset line. Repeat for each reserved pin.
    ///
    /// Requires firmware v0.8.0 or later.
    ///
    /// Example: --reserve-pin sel_c --reserve-pin x1
    #[arg(long, visible_aliases = ["reserved-pin", "reserved_pins"], value_name = "PIN", value_parser = parse_reserve_pin, conflicts_with_all = ["no_config"])]
    pub reserve_pin: Vec<Pin>,

    // `help` and `long_help` rather than a doc comment: see HELP_MIN_CS_ACT.
    #[arg(
        long,
        visible_aliases = ["addr_mon_min_cs_act_ns"],
        value_name = "NS",
        value_parser = parse_addr_mon_min_cs_act_ns,
        conflicts_with_all = ["no_config"],
        help = HELP_MIN_CS_ACT,
        long_help = LONG_HELP_MIN_CS_ACT
    )]
    pub addr_mon_min_cs_act_ns: Option<u16>,

    /// Set the data pins' slew rate. The default is fast. A per-slot value
    /// overrides it.
    ///
    /// Requires firmware v0.8.3 or later.
    #[arg(long, visible_aliases = ["data_slew"], value_name = "RATE", value_parser = data_slew_parser(), conflicts_with_all = ["no_config"])]
    pub data_slew: Option<DataSlew>,

    /// Set the data pins' drive strength. The default is 8mA. A per-slot value
    /// overrides it.
    ///
    /// Requires firmware v0.8.3 or later.
    #[arg(long, visible_aliases = ["data_drive"], value_name = "STRENGTH", value_parser = data_drive_parser(), conflicts_with_all = ["no_config"])]
    pub data_drive: Option<DataDrive>,

    /// Set a ROM slot to boot from instead of using the image select jumpers.
    /// For slot numbering see 'onerom inspect slots'.
    ///
    /// Requires firmware v0.8.2 or later.
    #[arg(long, value_name = "INDEX", value_parser = parse_u8, conflicts_with_all = ["no_config"])]
    pub boot_slot: Option<u8>,
}

impl CommandTrait for ProgramArgs {
    fn requires_device(&self) -> bool {
        true
    }

    fn check_args(&self) -> Result<(), clap::Error> {
        // clap can't express a conflict or a requirement that applies only
        // without a config source.
        if self.base_firmware.is_none() || self.config_file.is_some() || !self.slot.is_empty() {
            return Ok(());
        }
        let given = [
            ("--plugin", !self.plugin.is_empty()),
            ("--no-plugin", self.no_plugin),
            ("--config-name", self.config_name.is_some()),
            ("--config-description", self.config_description.is_some()),
            ("--save-config", self.save_config.is_some()),
            ("--instance-name", self.instance_name.is_some()),
            ("--serial-override", self.serial_override.is_some()),
            ("--logging", self.logging.is_some()),
            ("--disable-swd", self.disable_swd.is_some()),
            ("--turbo-boot", self.turbo_boot.is_some()),
            ("--reserve-pin", !self.reserve_pin.is_empty()),
            (
                "--addr-mon-min-cs-act-ns",
                self.addr_mon_min_cs_act_ns.is_some(),
            ),
            ("--data-slew", self.data_slew.is_some()),
            ("--data-drive", self.data_drive.is_some()),
            ("--boot-slot", self.boot_slot.is_some()),
        ];
        if let Some((option, _)) = given.iter().find(|(_, given)| *given) {
            return Err(arg_error(
                &["program"],
                ErrorKind::ArgumentConflict,
                format!(
                    "the argument '--base-firmware <FILE>' cannot be used with '{option}' without --config or --slot"
                ),
            ));
        }
        if !self.no_config {
            return Err(arg_error(
                &["program"],
                ErrorKind::MissingRequiredArgument,
                "the argument '--base-firmware <FILE>' requires '--no-config' without --config or --slot",
            ));
        }
        Ok(())
    }
}

impl From<&ProgramArgs> for RebootArgs {
    fn from(args: &ProgramArgs) -> Self {
        if args.no_reboot {
            RebootArgs::none()
        } else if args.stopped {
            RebootArgs::stopped(args.msd, args.fast)
        } else {
            RebootArgs::running(args.fast, false)
        }
    }
}
