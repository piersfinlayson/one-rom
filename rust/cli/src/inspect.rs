// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

use std::fmt::Display;
use std::io::Write;

use crate::args::inspect::{
    InspectGpioArgs, InspectHeaderArgs, InspectInfoArgs, InspectLedArgs, InspectOtpArgs,
    InspectPeekLiveArgs, InspectPeekMemoryArgs, InspectRgbArgs, InspectSlotsArgs,
    InspectSocketArgs, InspectTelemetryArgs,
};
use crate::commissioning::{board_size_value, device_lines, report_lines};
use crate::utils::{
    active_chip_type, check_device, check_device_running, check_fire_board,
    check_fire_board_optional, check_live_read_write, print_hex_dump, resolve_board,
    resolve_board_optional, standby_suffix,
};
use onerom_app::{LocalOtpAccess, SignerTable, read_report};
use onerom_cli::CliFetch;
use onerom_cli::LIVE_ROM_BASE;
use onerom_cli::colour::RgbColour;
use onerom_cli::gpio;
use onerom_cli::otp::{Commissioning, PicobootOtp};
use onerom_cli::plugin::{PluginOrigin, PluginType, resolve_plugin_display};
use onerom_cli::usb::{
    GpioEntry, GpioUse, LedId, LedState, get_caps, gpio_query, gpio_query_all, led_query,
    leds_share_gpio, read_memory,
};
use onerom_cli::{Device, Error, Firmware, Options};
use onerom_config::chip::ChipType;
use onerom_config::hw::Board;
use onerom_config::mcu::PinTolerance;
use onerom_fw_parser::{
    NewerGeneration, ParseError, ParsedDevice, RuntimeAbsence, SdrrCsState, SlotKind,
};
use onerom_lab_parser::Lab;
use onerom_metadata::{
    DataDrive, DataSlew, MaybeKnown, OneromAlgDataConfig, OneromFirmwareOverrides, OneromRomSlot,
};

pub async fn cmd_info(options: &Options, args: &InspectInfoArgs) -> Result<(), Error> {
    // Print the device summary
    check_device(options, args, false)?;
    let device = options.device.as_ref().unwrap();

    println!("{device}");
    if let Some(size) = device.board_size() {
        let current = match &device.commissioning {
            Commissioning::Read(area) => area.current(),
            Commissioning::Unreadable | Commissioning::LabRunning | Commissioning::NotRead => None,
        };
        println!("  Board size: {}", board_size_value(size, current));
    }
    for line in commissioning_lines(device, true, options.verbose) {
        println!("  {line}");
    }

    // Print the detailed device information as JSON if available
    match device.firmware.as_ref() {
        Some(Firmware::OneRom(onerom)) => print_onerom_info(onerom)?,
        Some(Firmware::Lab(lab)) => print_lab_info(lab)?,
        None => {}
    }

    Ok(())
}

/// The lines describing `device`'s commissioning data that `scan` and
/// `inspect info` print, from the commissioning area enumeration read.
/// `details` adds the commissioning data itself to the warnings.
pub fn commissioning_lines(device: &Device, details: bool, verbose: bool) -> Vec<String> {
    device_lines(
        device.firmware_board(),
        &device.commissioning,
        (details, verbose),
        &SignerTable::built_in(),
    )
}

pub async fn cmd_otp(options: &Options, args: &InspectOtpArgs) -> Result<(), Error> {
    check_device(options, args, false)?;
    let device = options.device.as_ref().unwrap();

    let mut otp = PicobootOtp::open(device).await?;
    if args.json {
        let report = read_report(&mut otp).await?;
        let json =
            serde_json::to_string_pretty(&report).map_err(|e| Error::Other(e.to_string()))?;
        println!("{json}");
        Ok(())
    } else {
        let table = SignerTable::built_in();
        write_otp(
            &mut otp,
            device,
            &table,
            options.verbose,
            &mut std::io::stdout(),
        )
        .await
    }
}

/// Writes what `inspect otp` prints for the board `otp` reaches to `out`,
/// beneath the board's device line `device`. Key names come from `table`.
pub(crate) async fn write_otp<O: LocalOtpAccess>(
    otp: &mut O,
    device: &impl Display,
    table: &SignerTable,
    verbose: bool,
    out: &mut impl Write,
) -> Result<(), Error> {
    let report = read_report(otp).await?;
    let failed = |e| Error::io("stdout", e);
    writeln!(out, "{device}").map_err(failed)?;
    for line in report_lines(&report, verbose, table) {
        writeln!(out, "  {line}").map_err(failed)?;
    }
    Ok(())
}

pub(crate) fn print_onerom_info(onerom: &ParsedDevice) -> Result<(), Error> {
    if let Some(sdrr) = onerom.as_original() {
        if let Some(info) = sdrr.flash.as_ref() {
            let json =
                serde_json::to_string_pretty(info).map_err(|e| Error::Other(e.to_string()))?;
            println!("Flash information:");
            println!("{json}");
        }
        if let Some(info) = sdrr.ram.as_ref() {
            let json =
                serde_json::to_string_pretty(info).map_err(|e| Error::Other(e.to_string()))?;
            println!("Runtime information:");
            println!("{json}");
        }
    } else if let Some(schema) = onerom.as_schema() {
        // A schema device dumps as a single tree: unlike the original
        // format, whose flash and RAM information are siblings, the
        // metadata and runtime information are both nested within the info
        // header, so one dump covers the lot.
        if let Some(info) = schema.info() {
            let json =
                serde_json::to_string_pretty(info).map_err(|e| Error::Other(e.to_string()))?;
            println!("Device information:");
            println!("{json}");
        }
        print_parser_notes(schema.runtime_absence(), &schema.newer_generations())?;
    }

    Ok(())
}

fn print_lab_info(lab: &Lab) -> Result<(), Error> {
    let json =
        serde_json::to_string_pretty(&lab_tree(lab)?).map_err(|e| Error::Other(e.to_string()))?;
    println!("Device information:");
    println!("{json}");
    print_parser_notes(
        lab.runtime.as_ref().err().copied(),
        &lab.newer_generations(),
    )
}

/// A Lab as one tree, the shape a schema-format One ROM dumps in.  Lab's
/// metadata and runtime sit where `onerom_info_t`'s pointers to them are.
/// The keys come out sorted, because serde_json sorts a value's maps.
fn lab_tree(lab: &Lab) -> Result<serde_json::Value, Error> {
    let json_err = |e: serde_json::Error| Error::Other(e.to_string());
    let mut tree = serde_json::to_value(&lab.info).map_err(json_err)?;
    tree["metadata"] = serde_json::to_value(lab.metadata.as_ref().ok()).map_err(json_err)?;
    tree["runtime"] = serde_json::to_value(lab.runtime.as_ref().ok()).map_err(json_err)?;
    Ok(tree)
}

fn print_parser_notes(
    runtime_absence: Option<RuntimeAbsence>,
    newer_generations: &[NewerGeneration],
) -> Result<(), Error> {
    if let Some(json) = parser_notes(runtime_absence, newer_generations)? {
        println!("Parser notes:");
        println!("{json}");
    }

    Ok(())
}

/// What the parser could not show, printed as its own JSON block.
///
/// A block of its own rather than keys added to the dump, so anything already
/// reading that dump - `"runtime": null` included - sees exactly what it saw
/// before.  Each note carries a word a caller can match on and a sentence for
/// whoever is reading it.
#[derive(serde::Serialize)]
struct ParserNotes {
    /// Why there is no runtime structure, absent where there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime_absent: Option<RuntimeAbsentNote>,

    /// The structures newer than this build knows, absent where there are
    /// none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    newer_generations: Vec<NewerGenerationNote>,
}

#[derive(serde::Serialize)]
struct RuntimeAbsentNote {
    reason: RuntimeAbsence,
    detail: String,
}

#[derive(serde::Serialize)]
struct NewerGenerationNote {
    structure: &'static str,
    device_generation: u32,
    known_generation: u32,
    detail: String,
}

/// Build the notes block, or `None` where there is nothing to say.
fn parser_notes(
    runtime_absence: Option<RuntimeAbsence>,
    newer_generations: &[NewerGeneration],
) -> Result<Option<String>, Error> {
    let notes = ParserNotes {
        runtime_absent: runtime_absence.map(|absence| RuntimeAbsentNote {
            reason: absence,
            detail: absence.to_string(),
        }),
        newer_generations: newer_generations
            .iter()
            .map(|g| NewerGenerationNote {
                structure: g.structure,
                device_generation: g.device_generation,
                known_generation: g.known_generation,
                detail: g.to_string(),
            })
            .collect(),
    };

    if notes.runtime_absent.is_none() && notes.newer_generations.is_empty() {
        return Ok(None);
    }

    serde_json::to_string_pretty(&notes)
        .map(Some)
        .map_err(|e| Error::Other(e.to_string()))
}

/// The one mode that picks its own colour rather than showing the stored one.
const MODE_CYCLE: u8 = 4;

/// Print one LED's state, as `inspect led` and `inspect rgb` both do.
///
/// The two differ only in which LED they name and whether a colour means
/// anything, so what a user sees stays consistent between them.
fn print_led(name: &str, state: &LedState, coloured: bool, verbose: bool, shared: bool) {
    if !state.present {
        println!("{name}: this board does not have one");
        return;
    }

    let mode = state
        .mode_name()
        .map(str::to_string)
        // A device newer than this CLI can be in a mode it has no word for.
        // Saying so beats printing nothing or guessing.
        .unwrap_or_else(|| format!("unknown (mode {})", state.mode));

    println!("{name}:");
    println!("  Mode:       {mode}");

    if coloured {
        // Cycle walks the hues itself and never shows the stored colour, so
        // printing that colour would name one the LED is not lit.  Brightness
        // still applies, and is still printed.
        if state.mode != MODE_CYCLE {
            let colour = RgbColour {
                red: state.red,
                green: state.green,
                blue: state.blue,
            };
            match colour.name() {
                Some(named) => println!("  Colour:     {colour} ({named})"),
                None => println!("  Colour:     {colour}"),
            }
        }
        println!("  Brightness: {}%", state.brightness);
    }

    // Only the repeating modes have a period, and the device reports 0 for the
    // rest.  Printing "0ms" there would read as a period of no time at all.
    if state.period_ms != 0 {
        println!("  Period:     {}ms", state.period_ms);
    }

    // Which pin the LED is on, and whether it shares it, describe the board
    // rather than what the LED is doing.  They are the same on every read.
    if verbose {
        println!("  GPIO:       {}", state.gpio);

        if shared {
            println!("  Shared:     yes, with the other LED on this board");
        }
    }
}

pub async fn cmd_led(options: &Options, args: &InspectLedArgs) -> Result<(), Error> {
    check_device(options, args, true)?;
    let device = options.device.as_ref().unwrap();

    let state = led_query(device, LedId::Status).await?;
    let shared = if options.verbose {
        leds_share_gpio(device, &state, LedId::Rgb).await?
    } else {
        false
    };
    print_led("Status LED", &state, false, options.verbose, shared);

    Ok(())
}

pub async fn cmd_rgb(options: &Options, args: &InspectRgbArgs) -> Result<(), Error> {
    check_device(options, args, true)?;
    let device = options.device.as_ref().unwrap();

    let state = led_query(device, LedId::Rgb).await?;
    let shared = if options.verbose {
        leds_share_gpio(device, &state, LedId::Status).await?
    } else {
        false
    };
    print_led("RGB LED", &state, true, options.verbose, shared);

    Ok(())
}

pub async fn cmd_telemetry(options: &Options, args: &InspectTelemetryArgs) -> Result<(), Error> {
    check_device(options, args, true)?;
    let _device = options.device.as_ref().unwrap();
    Err(Error::Unimplemented("inspect telemetry".into()))
}

/// The lines shown beneath a device whose firmware this build doesn't
/// recognise, from the parser's `reasons`. A reason after the first sits
/// beneath the one before it.
pub fn unrecognised_firmware_lines(reasons: &[ParseError]) -> Vec<String> {
    const LABEL: &str = "Firmware not recognised: ";
    // The parser doesn't provide a reason where flash doesn't hold One ROM
    // firmware, as when it's erased.
    let mut reasons = reasons.iter().map(|error| error.reason.as_str());
    let first = reasons.next().unwrap_or("One ROM firmware not found");
    let indent = " ".repeat(LABEL.len());
    std::iter::once(format!("{LABEL}{first}"))
        .chain(reasons.map(|reason| format!("{indent}{reason}")))
        .collect()
}

/// The error for a device whose firmware this build doesn't recognise. It
/// carries the parser's `reasons` as [`unrecognised_firmware_lines`] lays
/// them out.
pub fn unrecognised_firmware_error(reasons: &[ParseError]) -> Error {
    Error::Other(unrecognised_firmware_lines(reasons).join("\n"))
}

/// The lines printed for `slot`'s firmware overrides, empty where none is set.
pub(crate) fn slot_override_lines(slot: &OneromRomSlot) -> Vec<String> {
    let overrides = slot.firmware_overrides.clone().unwrap_or_default();
    override_lines(&overrides, forces_16_bit(slot))
}

/// Whether `slot` was built with force-16-bit, which isn't stored as an
/// override. A chip with an 8-bit mode is served as 16-bit `AlgData0` only
/// with force-16-bit. See onerom-gen's `reads_byte_pin`.
pub(crate) fn forces_16_bit(slot: &OneromRomSlot) -> bool {
    let has_8_bit_mode = slot
        .roms
        .first()
        .and_then(|rom| ChipType::try_from_str(&rom.rom_type))
        .is_some_and(|chip| chip.supports_bit_mode(8));
    has_8_bit_mode
        && slot.alg.as_ref().is_some_and(|alg| {
            matches!(
                alg.alg_data,
                OneromAlgDataConfig::AlgData0 { word_size: 16, .. }
            )
        })
}

/// The lines for `overrides` and force-16-bit, empty where none is set.
pub(crate) fn override_lines(
    overrides: &OneromFirmwareOverrides,
    force_16_bit: bool,
) -> Vec<String> {
    let mut lines = Vec::new();
    if !overrides.any_present() && !force_16_bit {
        return lines;
    }
    lines.push("    Firmware overrides:".to_string());
    if let Some(enabled) = overrides.led_enabled() {
        lines.push(format!(
            "      Status LED: {}",
            if enabled { "on" } else { "off" }
        ));
    }
    if let Some(freq) = overrides.cpu_freq() {
        lines.push(format!("      CPU frequency: {freq}MHz"));
    }
    if let Some(vreg) = overrides.vreg() {
        lines.push(format!("      CPU voltage: {vreg}"));
    }
    if let Some(overclock) = overrides.overclock_enabled() {
        lines.push(format!(
            "      Overclock: {}",
            if overclock { "enabled" } else { "disabled" }
        ));
    }
    if let Some(swd) = overrides.swd_enabled() {
        lines.push(format!("      SWD: {}", if swd { "on" } else { "off" }));
    }
    if let Some(standby) = overrides.standby() {
        lines.push(format!("      Standby at boot: {standby}"));
    }
    if let Some(ns) = overrides.addr_mon_min_cs_act_ns() {
        lines.push(format!("      {}", addr_mon_min_cs_act_text(ns)));
    }
    for line in data_pin_lines(overrides.data_slew(), overrides.data_drive()) {
        lines.push(format!("      {line}"));
    }
    if force_16_bit {
        lines.push("      Force 16-bit".to_string());
    }
    lines
}

/// A line for each of `slew` and `drive` that is set.
fn data_pin_lines(
    slew: Option<MaybeKnown<DataSlew>>,
    drive: Option<MaybeKnown<DataDrive>>,
) -> Vec<String> {
    slew.map(|slew| format!("Data pin slew rate: {slew}"))
        .into_iter()
        .chain(drive.map(|drive| format!("Data pin drive strength: {drive}")))
        .collect()
}

fn addr_mon_min_cs_act_text(ns: u16) -> String {
    format!("Address monitor minimum CS-active time: {ns}ns")
}

/// Print a device's slot configuration.
///
/// Plugins are presented separately from ROM slots and by their friendly name:
/// an official plugin (image source under `images.onerom.org`) shows its
/// manifest display name, a user/sideloaded one its file stem. The manifest
/// lookup is best-effort - a network failure degrades the name to the slug, it
/// never fails the listing. ROM slots are numbered from 0, excluding plugins,
/// so the first real ROM is "Slot 0".
///
/// `--verbose` adds, per plugin, its image source and (for official plugins)
/// version and description; and, per ROM slot, its flash location.
///
/// `commissioning` holds lines describing the device's commissioning to show
/// beneath its identity.
///
/// Firmware this build doesn't recognise is an error carrying the parser's
/// reasons, from [`unrecognised_firmware_error`].
pub async fn output_slot_info(
    device: &Device,
    options: &Options,
    prefix: &str,
    commissioning: &[String],
) -> Result<(), Error> {
    print!("{prefix}");
    println!("{device}");
    output_slot_detail(device, options, prefix, commissioning).await
}

/// What [`output_slot_info`] prints beneath the device's line.
pub async fn output_slot_detail(
    device: &Device,
    options: &Options,
    prefix: &str,
    commissioning: &[String],
) -> Result<(), Error> {
    let verbose = options.verbose;

    // Device identity sits directly beneath the header, before slot detail.
    // The header carries the board size.
    if verbose && let Some(line) = device.mcu_chip_id_line() {
        println!("{prefix}  {line}");
    }
    for line in commissioning {
        println!("{prefix}  {line}");
    }

    let parsed = match device.firmware.as_ref() {
        Some(Firmware::OneRom(parsed)) => parsed,
        // A Lab doesn't have slots, so its line is all there is.
        Some(Firmware::Lab(_)) => return Ok(()),
        None => {
            return Err(unrecognised_firmware_error(
                device.unrecognised_firmware_reasons(),
            ));
        }
    };

    // First pass over the neutral slot view: split plugin slots from ROM slots.
    // ROM slots are renumbered from 0 via the view's `user_index` (which counts
    // ROM slots only); the absolute `slot_index` is retained so the
    // format-specific detail below can be read from the matching Original/Schema
    // slot. Plugin slots keep only their image source, resolved to a name later.
    let mut plugin_slots: Vec<(usize, Option<String>)> = Vec::new();
    let mut rom_slots: Vec<(usize, usize, bool)> = Vec::new();
    for slot in parsed.slots() {
        match slot.kind {
            SlotKind::Plugin => {
                let source = slot
                    .roms()
                    .next()
                    .and_then(|r| r.filename.map(|s| s.to_string()));
                plugin_slots.push((slot.slot_index, source));
            }
            SlotKind::Rom => {
                // A ROM slot always has a user_index.
                let user_index = slot.user_index.unwrap_or(0);
                rom_slots.push((slot.slot_index, user_index, slot.active));
            }
        }
    }

    // Plugins, presented separately and by friendly name.
    if !plugin_slots.is_empty() {
        print!("{prefix}");
        println!("  Plugins:");
        for (slot_index, source) in &plugin_slots {
            output_plugin(prefix, verbose, *slot_index, source.as_deref()).await;
        }
    }

    // ROM slot count and the selected marker both use the plugin-excluding
    // numbering.
    let rom_count = rom_slots.len();
    let selected = rom_slots
        .iter()
        .find(|(_, _, active)| *active)
        .map(|(_, user_index, _)| *user_index);
    let standby = device.in_standby();
    print!("{prefix}");
    println!("  {}", slot_count_line(rom_count, selected, standby));
    if let Some(line) = reserved_pins_line(parsed) {
        println!("{prefix}  {line}");
    }
    if let Some(line) = addr_mon_min_cs_act_line(parsed) {
        println!("{prefix}  {line}");
    }
    for line in global_data_pin_lines(parsed) {
        println!("{prefix}  {line}");
    }

    // Second pass: print each ROM slot's detail, reaching into the
    // format-specific data by absolute `slot_index`.
    match parsed {
        ParsedDevice::Original(sdrr) => {
            let info = sdrr.flash.as_ref().ok_or_else(|| {
                Error::Other("No recognised information found on device flash".to_string())
            })?;

            for (slot_index, user_index, active) in &rom_slots {
                let set = &info.rom_sets[*slot_index];
                print!("{prefix}");
                println!("  {}", slot_heading(*user_index, *active, standby));

                if verbose {
                    print!("{prefix}");
                    println!(
                        "    Flash location 0x{:08x} size 0x{:08x} bytes",
                        set.data_ptr, set.size
                    );
                }

                if let Some(overrides) = &set.firmware_overrides {
                    print!("{prefix}");
                    println!("    Firmware overrides:");
                    if let Some(led) = &overrides.led {
                        print!("{prefix}");
                        println!(
                            "      Status LED: {}",
                            if led.enabled { "on" } else { "off" }
                        );
                    }
                    if let Some(fire) = &overrides.fire {
                        if let Some(freq) = fire.cpu_freq {
                            print!("{prefix}");
                            println!("      CPU frequency: {freq}");
                        }
                        if let Some(vreg) = &fire.vreg {
                            print!("{prefix}");
                            println!("      CPU voltage: {vreg}");
                        }
                        if let Some(serve_mode) = &fire.serve_mode {
                            print!("{prefix}");
                            println!("      Serve mode: {serve_mode}");
                        }
                        if !fire.rom_dma_preload {
                            print!("{prefix}");
                            println!("      ROM DMA preload disabled");
                        }
                        if fire.force_16_bit {
                            print!("{prefix}");
                            println!("      Force 16-bit ROM enabled");
                        }
                    }
                    if let Some(debug) = &overrides.swd {
                        print!("{prefix}");
                        println!(
                            "      SWD: {}",
                            if debug.swd_enabled { "on" } else { "off" }
                        );
                    }
                }

                for (j, rom) in set.roms.iter().enumerate() {
                    let mut cs = String::new();
                    if rom.cs1_state != SdrrCsState::NotUsed {
                        cs.push_str(&format!("Chip Select 1: {} ", rom.cs1_state));
                    }
                    if rom.cs2_state != SdrrCsState::NotUsed {
                        cs.push_str(&format!("Chip Select 2: {} ", rom.cs2_state));
                    }
                    if rom.cs3_state != SdrrCsState::NotUsed {
                        cs.push_str(&format!("Chip Select 3: {} ", rom.cs3_state));
                    }
                    let rom_type = rom.rom_type;
                    print!("{prefix}");
                    println!("    Chip {j}: {rom_type} {cs}");
                    if let Some(filename) = &rom.filename {
                        print!("{prefix}");
                        println!("      Image source: {filename}");
                    }
                }
            }
            Ok(())
        }

        ParsedDevice::Schema(onerom) => {
            let metadata = onerom
                .metadata()
                .ok_or_else(|| Error::Other("No metadata found on device flash".to_string()))?;

            for (slot_index, user_index, active) in &rom_slots {
                let slot = &metadata.rom_slots[*slot_index];
                print!("{prefix}");
                println!("  {}", slot_heading(*user_index, *active, standby));

                if verbose {
                    print!("{prefix}");
                    let data_addr = slot
                        .data
                        .addr()
                        .map(|a| format!("{a:#010x}"))
                        .unwrap_or_else(|| "(null)".to_string());
                    println!(
                        "    Flash location {data_addr}  size {:#x} bytes",
                        slot.size
                    );
                }

                for line in slot_override_lines(slot) {
                    print!("{prefix}");
                    println!("{line}");
                }

                for (j, rom) in slot.roms.iter().enumerate() {
                    print!("{prefix}");
                    println!("    Chip {j}: {}", rom.rom_type);
                    if let Some(filename) = &rom.filename {
                        print!("{prefix}");
                        println!("      Image source: {filename}");
                    }
                }
            }
            Ok(())
        }

        // Firmware::OneRom never holds a Lab.
        ParsedDevice::Lab => Ok(()),
        _ => Ok(()),
    }
}

/// The state of the slot selected at boot.
fn selected_state(standby: bool) -> &'static str {
    if standby { "standby" } else { "active" }
}

/// The text for ROM slot `slot`, selected at boot. `standby` is whether One ROM
/// is in standby.
pub(crate) fn selected_slot_text(slot: usize, standby: bool) -> String {
    format!("Slot {slot} is selected ({})", selected_state(standby))
}

/// The line counting `rom_count` ROM slots, with `selected` the slot selected
/// at boot where One ROM is running. `standby` is whether One ROM is in
/// standby.
pub(crate) fn slot_count_line(rom_count: usize, selected: Option<usize>, standby: bool) -> String {
    let plural = if rom_count == 1 { "" } else { "s" };
    match selected {
        Some(slot) => format!(
            "Configured with {rom_count} slot{plural} - {}",
            selected_slot_text(slot, standby)
        ),
        None => format!("Configured with {rom_count} slot{plural}"),
    }
}

/// The heading of ROM slot `user_index`, `selected` when One ROM serves it.
/// `standby` is whether One ROM is in standby.
pub(crate) fn slot_heading(user_index: usize, selected: bool, standby: bool) -> String {
    if selected {
        format!("Slot {user_index} (selected, {}):", selected_state(standby))
    } else {
        format!("Slot {user_index}:")
    }
}

pub(crate) fn reserved_pins_line(parsed: &ParsedDevice) -> Option<String> {
    let reserved = parsed.reserved_pins()?;
    (!reserved.is_empty()).then(|| format!("Reserved pins: {reserved}"))
}

pub(crate) fn addr_mon_min_cs_act_line(parsed: &ParsedDevice) -> Option<String> {
    parsed
        .addr_mon_min_cs_act_ns()
        .map(addr_mon_min_cs_act_text)
}

pub(crate) fn global_data_pin_lines(parsed: &ParsedDevice) -> Vec<String> {
    data_pin_lines(parsed.data_slew(), parsed.data_drive())
}

/// Print one plugin line (and, when verbose, its detail).
///
/// Resolves the plugin's image `source` to a friendly name via `onerom-app`.
/// The manifest lookup for official plugins is best-effort: any fetch or parse
/// failure degrades the name to the slug rather than erroring. A plugin slot
/// with no recorded source falls back to its slot-derived type.
async fn output_plugin(prefix: &str, verbose: bool, slot_index: usize, source: Option<&str>) {
    let Some(source) = source else {
        let label = PluginType::from_slot_index(slot_index)
            .map(|t| t.short())
            .unwrap_or("unknown");
        print!("{prefix}");
        println!("    {label} plugin (no image source)");
        return;
    };

    match resolve_plugin_display(slot_index, source, &CliFetch).await {
        Some(display) => {
            print!("{prefix}");
            println!("    {}", display.display_label());
            if verbose {
                print!("{prefix}");
                println!("      Source: {source}");
                if let PluginOrigin::Manifest { plugin, version } = &display.origin {
                    print!("{prefix}");
                    println!("      Version: {version}");
                    if let Some(description) = &plugin.description {
                        print!("{prefix}");
                        println!("      Description: {description}");
                    }
                }
            }
        }
        None => {
            // slot_index was not a plugin slot; show the raw source rather than
            // inventing a name.
            print!("{prefix}");
            println!("    {source}");
        }
    }
}

pub async fn cmd_slots(options: &Options, args: &InspectSlotsArgs) -> Result<(), Error> {
    check_device(options, args, false)?;
    let device = options.device.as_ref().unwrap();

    output_slot_info(device, options, "", &[]).await
}

// Outputs some bytes of data read from the device, either to the console as a
// hex dump or to a file if an output path is provided.
//
// addr_offset is subtracted from the displayed addresses in the hex dump, so
// it can be used to convert from a physical memory address to an offset within
// a range.
async fn read_and_output(
    device: &Device,
    address: u32,
    length: u32,
    addr_offset: u32,
    out: Option<&String>,
) -> Result<(), Error> {
    let data = read_memory(device, address, length).await?;

    if let Some(filename) = out {
        std::fs::write(filename, &data).map_err(|e| Error::io(filename, e))?;
    } else {
        print_hex_dump(address - addr_offset, &data);
    }

    Ok(())
}

pub async fn cmd_peek_live(options: &Options, args: &InspectPeekLiveArgs) -> Result<(), Error> {
    let (address, length) = check_live_read_write(options, args.address, args.length, args)?;

    let device = options.device.as_ref().unwrap();
    println!(
        "{}",
        read_live_line(length, args.address, device.in_standby())
    );
    read_and_output(device, address, length, LIVE_ROM_BASE, args.output.as_ref()).await
}

/// The line `peek live` prints ahead of reading `length` bytes at live ROM
/// `offset`. `standby` is whether One ROM is in standby.
pub(crate) fn read_live_line(length: u32, offset: u32, standby: bool) -> String {
    format!(
        "Read {length} byte(s) from live ROM offset 0x{offset:08x}{}",
        standby_suffix(standby)
    )
}

pub async fn cmd_peek_memory(options: &Options, args: &InspectPeekMemoryArgs) -> Result<(), Error> {
    check_device(options, args, false)?;
    let device = options.device.as_ref().unwrap();
    read_and_output(device, args.address, args.length, 0, args.output.as_ref()).await
}

/// What One ROM is doing with a GPIO, as the device reports it.
///
/// The device's categories are deliberately coarse - they say what taking a pin
/// over would cost, not what the pin is - so this is the one column of the table
/// that does not come from local metadata. A category this build does not
/// recognise is shown raw rather than guessed at.
///
/// The device reports a reserved pin as `free` or `input forced`, and a data
/// pin in standby as serving driven. Every use of a GPIO with more than one is
/// listed.
fn gpio_use_label(entry: &GpioEntry, reserved: bool, standby: bool) -> String {
    let mut labels: Vec<String> = Vec::new();
    for gpio_use in entry.gpio_uses() {
        let label = match gpio_use {
            Ok(GpioUse::Free | GpioUse::InputForced) if reserved => "reserved".to_string(),
            Ok(GpioUse::Free) => "free".to_string(),
            Ok(GpioUse::ServingRead) => "serving (read)".to_string(),
            Ok(GpioUse::ServingDriven) if standby => "standby".to_string(),
            Ok(GpioUse::ServingDriven) => "serving (driven)".to_string(),
            Ok(GpioUse::SystemPin) => "system".to_string(),
            Ok(GpioUse::InputForced) => "input forced".to_string(),
            Ok(GpioUse::Plugin) => "plugin".to_string(),
            Err(raw) => format!("unknown ({raw})"),
        };
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    labels.join(", ")
}

/// What the table shows when a column has nothing to say.
const GPIO_NONE: &str = "-";

/// The `Function` column: everything this GPIO is, in ROM or board terms.
///
/// One column rather than two, because splitting the ROM socket signal from the
/// header pin splits on *provenance* rather than on anything a reader needs: on
/// a 32-pin board the `A17` header pin and the socket's `A17` line are the same
/// net, and everywhere else exactly one of the two is populated. An X pin or an
/// image-select pin is as much a function of the pin as `A11` is.
///
/// Every name that applies is listed, in a fixed order - the ROM socket signal
/// for the chip being served, then the board peripheral, then the header pin -
/// rather than first-match-wins, deduplicated so the shared `A17` net is not
/// named twice. A GPIO can genuinely be two things: `fire-24-f` drives its
/// status LED and its NeoPixel from GPIO 29, and both belong here.
///
/// Falls back to the bare socket pin number when the served chip type could not
/// be resolved, so a socket pin is never shown as unused.
fn gpio_function_label(board: Option<&Board>, chip: Option<ChipType>, gpio: u8) -> String {
    let Some(board) = board else {
        return GPIO_NONE.to_string();
    };

    // Deduplication is by name, not by source: a 32-pin board's high address
    // lines are broken out on header pins, so the socket signal and the pin are
    // one net and must not be listed twice.
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: String| {
        if !names.contains(&name) {
            names.push(name);
        }
    };

    // 1. The ROM socket signal under the chip being served. With no resolvable
    //    chip type the socket position is still worth stating.
    match chip.and_then(|chip| gpio::rom_function(board, chip, gpio)) {
        Some(function) => add(function),
        None => {
            if let Some(socket_pin) = board.socket_pin_for_gpio(gpio) {
                add(format!("socket pin {socket_pin}"));
            }
        }
    }

    // 2. The board peripheral(s).
    for system in gpio::system_functions(board, gpio) {
        add(system.to_string());
    }

    // 3. The header pin. Named last because it is where the signal surfaces
    //    rather than what it carries - but named, because "which GPIO is X1" is
    //    the main thing this table is read to answer before wiring a reset line.
    if let Some(role) = gpio::header_role(board, gpio) {
        add(role);
    }

    if names.is_empty() {
        GPIO_NONE.to_string()
    } else {
        names.join(", ")
    }
}

/// The `5V` column, from static board metadata. Ice (STM32) boards are not
/// characterised pin by pin and report `?`.
fn gpio_tolerance_label(board: Option<&Board>, gpio: u8) -> String {
    match board.and_then(|b| b.gpio_tolerance(gpio)) {
        Some(PinTolerance::FiveVolt) => "5V".to_string(),
        Some(PinTolerance::ThreeVolt3) => "3V3".to_string(),
        None => "?".to_string(),
    }
}

/// Column headings for the `inspect gpio` table.
const GPIO_HEADINGS: [&str; 6] = ["GPIO", "Function", "Dir", "Level", "Max V", "Current use"];

/// The `Function` column's index in a row, which the "is this GPIO connected to
/// anything?" filter reads.
const GPIO_FUNCTION_COLUMN: usize = 1;

/// Render the `inspect gpio` table for `entries`, which describe the run of
/// GPIOs starting at `first_gpio`.
///
/// Pure so the layout can be tested without a device: everything about the pins
/// comes from `entries`, and everything about their names from `board` and
/// `chip`. Both are optional, because a board revision or ROM type this build
/// does not recognise must cost names rather than the listing.
///
/// `show_unconnected` includes the GPIOs with no function at all - thirteen of a
/// fire-28-c's forty-eight, which bury the rows a reader came for. `verbose`
/// adds the legend explaining where each column comes from. `standby` is
/// whether One ROM is in standby.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_gpio_table(
    board: Option<&Board>,
    chip: Option<ChipType>,
    first_gpio: u8,
    entries: &[GpioEntry],
    show_unconnected: bool,
    verbose: bool,
    reserved: u64,
    standby: bool,
) -> String {
    // Rows are built first so every column can be sized to its own content.
    // Filtering happens here rather than at the caller so the columns are sized
    // to what is actually shown.
    let all_rows: Vec<[String; GPIO_HEADINGS.len()]> = entries
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let gpio = first_gpio.saturating_add(i as u8);
            [
                gpio.to_string(),
                gpio_function_label(board, chip, gpio),
                if entry.is_output != 0 { "out" } else { "in" }.to_string(),
                entry.level.to_string(),
                gpio_tolerance_label(board, gpio),
                gpio_use_label(entry, gpio < 64 && reserved & (1 << gpio) != 0, standby),
            ]
        })
        .collect();

    // "Connected to something" is a question about the board, not about what
    // the device reports: X1, X2 and the image-select pins are `free`, and they
    // are precisely the pins someone reads this table to find. Without a board
    // nothing can be ruled out, so nothing is.
    let connected = |row: &[String; GPIO_HEADINGS.len()]| {
        row[GPIO_FUNCTION_COLUMN] != GPIO_NONE || board.is_none()
    };
    let rows: Vec<&[String; GPIO_HEADINGS.len()]> = all_rows
        .iter()
        .filter(|row| show_unconnected || connected(row))
        .collect();
    let hidden = all_rows.len() - rows.len();

    let widths: Vec<usize> = (0..GPIO_HEADINGS.len())
        .map(|c| {
            rows.iter()
                .map(|r| r[c].chars().count())
                .chain(std::iter::once(GPIO_HEADINGS[c].chars().count()))
                .max()
                .unwrap_or(0)
        })
        .collect();

    let line = |cells: &[String]| {
        let mut out = String::from("  ");
        for (c, cell) in cells.iter().enumerate() {
            if c > 0 {
                out.push_str("  ");
            }
            out.push_str(&format!("{cell:<width$}", width = widths[c]));
        }
        format!("{}\n", out.trim_end())
    };

    let mut out = String::new();
    out.push_str(&line(&GPIO_HEADINGS.map(String::from)));
    out.push_str(&line(
        &widths.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>(),
    ));
    for row in &rows {
        out.push_str(&line(*row));
    }

    // Rows dropped by the filter are always accounted for: a listing that
    // silently omits GPIOs is worse than a noisy one.
    if hidden > 0 {
        out.push('\n');
        out.push_str(&format!(
            "  {hidden} GPIO{} with no function {} hidden - use --all to show {}.\n",
            if hidden == 1 { "" } else { "s" },
            if hidden == 1 { "is" } else { "are" },
            if hidden == 1 { "it" } else { "them" },
        ));
    }

    // The legend explains where each column comes from, which is worth saying
    // once and tiresome on every run - so it is behind --verbose. Nothing safety
    // -critical lives here: the cost of taking a serving pin over is stated at
    // the point of action, by 'control pin' itself.
    if verbose {
        out.push('\n');
        out.push_str(
            "  Function is the socket signal, board peripheral and header pin connected\n",
        );
        out.push_str(
            "  to each GPIO. Dir, Level and Current use are reported by the device. A pin\n",
        );
        out.push_str("  you reserved when building the image is marked reserved.\n");
        out.push('\n');
        out.push_str("  Dir is the pin's output driver - 'out' if enabled, 'in' if not.\n");
        out.push('\n');
        out.push_str(
            "  Level is the output level of an 'out' pin and the input level of an 'in'\n",
        );
        out.push_str("  pin.\n");
        out.push('\n');
        out.push_str(
            "  Current use is the pin's role in One ROM when queried. Image select pins\n",
        );
        out.push_str("  are only read at boot, so they are free while serving.\n");
        out.push('\n');
        out.push_str(
            "  serving (read) pins can be driven and released. serving (driven) and standby\n",
        );
        out.push_str(
            "  pins cannot be released without a reboot. input forced pins can be driven\n",
        );
        out.push_str("  without affecting serving. See 'onerom control pin'.\n");
        out.push('\n');
        out.push_str(
            "  A header pin may also be SWCLK or SWDIO. Use 'onerom inspect header' to see\n",
        );
        out.push_str("  the header pins.\n");
        out.push('\n');
        if board.is_some_and(|b| b.rp_variant().is_some()) {
            out.push_str("  3V3 = 3.3V-only (ADC pin, keep ≤3.3V)    5V = 5V-tolerant\n");
        } else {
            out.push_str("  5V tolerance is not characterised pin by pin on this board.\n");
        }
        if board.is_some_and(|b| b.jumper_header().is_none()) {
            out.push_str(
                "  This board's header layout is not characterised, so its header pins come from\n",
            );
            out.push_str(
                "  its pin assignments alone - use 'onerom inspect header' for what is known.\n",
            );
        }
    }

    out
}

/// The RP2350 variant a device's GPIO count implies.
///
/// The device reports its GPIO count, not its variant, but the two are one to
/// one: the RP235xA (QFN-60) has 30 and the RP235xB (QFN-80) has 48. Anything
/// else is a device this build does not understand, and is better left unnamed
/// than guessed at.
fn rp_variant_from_gpio_count(num_gpios: u8) -> Option<&'static str> {
    match num_gpios {
        30 => Some("RP235xA"),
        48 => Some("RP235xB"),
        _ => None,
    }
}

pub async fn cmd_gpio(options: &Options, args: &InspectGpioArgs) -> Result<(), Error> {
    check_device_running(options, args)?;
    let device = options.device.as_ref().unwrap();

    // Naming is entirely local: the board pin map plus the chip type of the ROM
    // being served. The board also resolves a --pin header pin to its GPIO,
    // so it has to be settled before the device is queried.
    let board = resolve_board_optional(options, &args.board)?;
    // The GPIOs being named belong to the connected Fire, so an Ice --board
    // would relabel them against hardware that is not there.
    check_fire_board_optional(&board)?;
    let chip = active_chip_type(device);
    let reserved = match device.firmware.as_ref() {
        Some(Firmware::OneRom(parsed)) => onerom_cli::pin::reserved_gpios(parsed),
        _ => 0,
    };
    let pin = args
        .pin
        .map(|pin| pin.resolve(board.as_ref()))
        .transpose()?;

    // The capability probe carries num_gpios, which is what a whole-device query
    // is sized from - 30 on an RP2350A, 48 on an RP2350B, never a constant.
    let caps = get_caps(device).await?;
    let (first_gpio, entries) = match pin {
        Some(pin) => (pin.gpio(), gpio_query(device, &caps, pin.gpio(), 1).await?),
        None => (0, gpio_query_all(device, &caps).await?),
    };

    println!("{device}");
    println!();

    let standby = device.in_standby();
    println!(
        "{}",
        gpio_title(
            board.as_ref(),
            caps.num_gpios,
            device.get_active_rom_type().as_deref(),
            standby,
        )
    );
    println!();

    print!(
        "{}",
        render_gpio_table(
            board.as_ref(),
            chip,
            first_gpio,
            &entries,
            // --pin already narrows to one GPIO; filtering it out again would
            // answer a direct question with an empty table.
            args.all || args.pin.is_some(),
            options.verbose,
            reserved,
            standby,
        )
    );

    Ok(())
}

/// The title line above the `inspect gpio` table. `num_gpios` is the count
/// the device reports, `rom_type` the type of the ROM selected at boot and
/// `standby` whether One ROM is in standby.
pub(crate) fn gpio_title(
    board: Option<&Board>,
    num_gpios: u8,
    rom_type: Option<&str>,
    standby: bool,
) -> String {
    let mut title = "GPIO state".to_string();
    if let Some(board) = board {
        title.push_str(&format!("  ·  {}", board.description()));
    }
    // The silicon variant the device itself reports, not what the board
    // revision implies: it sets how many GPIOs there are (30 or 48) and
    // which of them are 3.3V-only, so the table's length and its Max V column
    // both only make sense once it is stated.
    if let Some(variant) = rp_variant_from_gpio_count(num_gpios) {
        title.push_str(&format!("  ·  {variant}"));
    }
    if let Some(rom_type) = rom_type {
        title.push_str(&format!(
            "  ·  serving {rom_type}{}",
            standby_suffix(standby)
        ));
    }
    title
}

pub async fn cmd_header(options: &Options, args: &InspectHeaderArgs) -> Result<(), Error> {
    let board = resolve_device_board(options, args, "header", &args.board)?;
    crate::board::show_pin_header(&board);
    Ok(())
}

pub async fn cmd_socket(options: &Options, args: &InspectSocketArgs) -> Result<(), Error> {
    let board = resolve_device_board(options, args, "socket", &args.board)?;
    crate::board::show_rom_socket(&board, &args.chip_type, args.gpio)
}

/// The board a device-side view draws, with `--board` overriding what the
/// connected One ROM reports.
///
/// These views describe the hardware of a *connected* One ROM, so the device is
/// required even when `--board` is given: `--board` names the board this build
/// failed to recognise the device as, it does not stand in for the device.
/// `onerom board <view> --board <board>` is what draws a board by name with
/// nothing plugged in.
///
/// The device check therefore comes first, which is what makes
/// [`Error::NoDeviceForBoardView`] mean "connected, but its board type is
/// unknown and you did not say" - and why that error's advice is `--board`
/// rather than to connect something.
///
/// The board being named belongs to the connected Fire, so an Ice `--board`
/// would draw hardware that is not there - the same reasoning as
/// `inspect gpio`.
fn resolve_device_board(
    options: &Options,
    args: &impl crate::args::CommandTrait,
    view: &str,
    board_arg: &Option<String>,
) -> Result<Board, Error> {
    check_device(options, args, false)?;
    let board = resolve_board(options, board_arg)?
        .ok_or_else(|| Error::NoDeviceForBoardView(view.to_string()))?;
    check_fire_board(&board)?;
    Ok(board)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `inspect otp` checks for a device before it opens anything.
    #[tokio::test]
    async fn inspect_otp_needs_a_device() {
        let options = Options {
            verbose: false,
            log_level: onerom_cli::LogLevel::Warn,
            yes: false,
            unrecognised: false,
            device: None,
            vid_pid: Vec::new(),
            #[cfg(feature = "airfrog")]
            airfrog: None,
        };
        for json in [false, true] {
            let error = cmd_otp(&options, &InspectOtpArgs { json })
                .await
                .unwrap_err();
            assert!(matches!(error, Error::NoDevice), "{error}");
        }
    }

    /// Each of the parser's reasons takes a line, the first beside the label
    /// and the rest lined up beneath it, without the parser's field. An empty
    /// list still takes a line.
    #[test]
    fn unrecognised_firmware_lines_line_up_each_reason() {
        let reasons = [
            ParseError::new("field_a", "reason a"),
            ParseError::new("field_b", "reason b"),
        ];
        let lines = unrecognised_firmware_lines(&reasons);
        assert_eq!(lines.len(), 2);
        let column = lines[0].find("reason a").unwrap();
        assert_eq!(lines[1].find("reason b"), Some(column));
        assert!(lines[1][..column].trim().is_empty());
        assert!(lines.iter().all(|line| !line.contains("field_")));
        assert_eq!(unrecognised_firmware_lines(&[]).len(), 1);
    }

    /// The keys `parser_notes` puts in its block, and what a consumer reading
    /// the dump beside it still sees.
    ///
    /// The image is a v0.8.0 info header claiming a generation past this
    /// build's and naming no runtime info, so both notes appear at once.
    #[tokio::test]
    async fn parser_notes_sit_beside_an_untouched_dump() {
        use onerom_fw_parser::{Parser, SDRR_INFO_FW_OFFSET, readers::MemoryReader};

        use onerom_cli::usb::FLASH_BASE;
        const RAM_BASE: u32 = 0x2008_0000;
        let generation = onerom_metadata::ONEROM_INFO_VERSION + 1;

        let mut image = vec![0u8; 0x400];
        let base = SDRR_INFO_FW_OFFSET as usize;
        image[base..base + 4].copy_from_slice(onerom_metadata::ONEROM_FAMILY_MAGIC.as_bytes());
        image[base + 6..base + 8].copy_from_slice(&8u16.to_le_bytes());
        // build_date, into the zeroed tail of the image
        image[base + 12..base + 16].copy_from_slice(&(FLASH_BASE + 0x300).to_le_bytes());
        const VERSION_OFF: usize = onerom_metadata::ONEROM_INFO_VERSION_OFFSET;
        image[base + VERSION_OFF..base + VERSION_OFF + 4]
            .copy_from_slice(&generation.to_le_bytes());
        // firmware_type, as One ROM writes it
        const TYPE_OFF: usize = onerom_metadata::ONEROM_INFO_FIRMWARE_TYPE_OFFSET;
        image[base + TYPE_OFF..base + TYPE_OFF + 2].copy_from_slice(
            &(onerom_metadata::FirmwareType::FirmwareTypeOneRom as u16).to_le_bytes(),
        );

        let mut reader = MemoryReader::new(image, FLASH_BASE);
        let mut parser = Parser::with_base_flash_address(&mut reader, FLASH_BASE, RAM_BASE);
        let onerom = parser
            .parse_format_schema()
            .await
            .expect("image should parse");

        // The dump itself is the info structure, and still says what it said.
        let dump: serde_json::Value =
            serde_json::to_value(onerom.info().expect("info should be present")).unwrap();
        assert_eq!(dump["runtime"], serde_json::Value::Null);

        let notes: serde_json::Value = serde_json::from_str(
            &parser_notes(onerom.runtime_absence(), &onerom.newer_generations())
                .unwrap()
                .expect("notes expected"),
        )
        .unwrap();
        assert_eq!(notes["runtime_absent"]["reason"], "no_pointer");
        assert!(
            notes["runtime_absent"]["detail"]
                .as_str()
                .is_some_and(|d| !d.is_empty())
        );
        assert_eq!(notes["newer_generations"][0]["structure"], "onerom_info_t");
        assert_eq!(
            notes["newer_generations"][0]["device_generation"],
            generation
        );
        assert_eq!(
            notes["newer_generations"][0]["known_generation"],
            onerom_metadata::ONEROM_INFO_VERSION
        );
    }

    /// A Lab image, parsed, with a baked board and without a runtime structure.
    async fn lab_image() -> Lab {
        use onerom_fw_parser::readers::MemoryReader;
        use onerom_lab_metadata::{
            LAB_METADATA_MAGIC, LAB_METADATA_SIZE, LAB_METADATA_VERSION, OneromLabHardwareInfo,
            OneromLabMetadataHeader, SerializeContext,
        };
        use onerom_metadata::{
            FirmwareType, ONEROM_FAMILY_MAGIC, ONEROM_INFO_BUILD_DATE_OFFSET as DATE_OFF,
            ONEROM_INFO_FIRMWARE_TYPE_OFFSET as TYPE_OFF, ONEROM_INFO_METADATA_OFFSET as META_OFF,
            ONEROM_INFO_MINOR_VERSION_OFFSET as MINOR_OFF, ONEROM_INFO_OFFSET, ONEROM_INFO_VERSION,
            ONEROM_INFO_VERSION_OFFSET as VERSION_OFF,
        };

        use onerom_cli::usb::FLASH_BASE;
        const BLOCK: u32 = FLASH_BASE + ONEROM_INFO_OFFSET + 0x40;
        const DATE: u32 = FLASH_BASE + 0x1800;
        let mut image = vec![0u8; 0x2000];
        let mut put = |addr: u32, bytes: &[u8]| {
            let at = (addr - FLASH_BASE) as usize;
            image[at..at + bytes.len()].copy_from_slice(bytes);
        };
        let header = FLASH_BASE + ONEROM_INFO_OFFSET;
        put(header, ONEROM_FAMILY_MAGIC.as_bytes());
        put(header + MINOR_OFF as u32, &4u16.to_le_bytes());
        put(header + DATE_OFF as u32, &DATE.to_le_bytes());
        put(
            header + VERSION_OFF as u32,
            &ONEROM_INFO_VERSION.to_le_bytes(),
        );
        put(header + META_OFF as u32, &BLOCK.to_le_bytes());
        put(
            header + TYPE_OFF as u32,
            &(FirmwareType::FirmwareTypeLab as u16).to_le_bytes(),
        );
        put(DATE, b"Sep 25 2026 12:00:00Z\0");

        let mut magic = [0u8; 16];
        magic[..LAB_METADATA_MAGIC.len()].copy_from_slice(LAB_METADATA_MAGIC.as_bytes());
        let mut hw = OneromLabHardwareInfo::default();
        hw.hw_rev = Some("fire-24-e".into());
        let mut metadata = OneromLabMetadataHeader::default();
        metadata.magic = magic;
        metadata.version = LAB_METADATA_VERSION;
        metadata.hw = hw;
        let mut block = vec![0u8; LAB_METADATA_SIZE as usize];
        let mut ctx = SerializeContext::new(BLOCK, metadata.version, &mut block);
        metadata.layout(&mut ctx).unwrap();
        metadata.write(&mut ctx, BLOCK);
        put(BLOCK, &block);

        let mut reader = MemoryReader::new(image, FLASH_BASE);
        onerom_lab_parser::LabParser::new(&mut reader)
            .parse()
            .await
            .expect("a Lab should parse")
    }

    /// Lab's own structures replace the `None`s One ROM's parser leaves at
    /// `onerom_info_t`'s pointers, so the dump holds all of them.
    #[tokio::test]
    async fn a_lab_dumps_its_structures_under_its_pointers() {
        let tree = lab_tree(&lab_image().await).unwrap();
        assert_eq!(tree["firmware_type"], "FirmwareTypeLab");
        assert_eq!(tree["minor_version"], 4);
        assert_eq!(tree["metadata"]["hw"]["hw_rev"], "fire-24-e");
        assert_eq!(tree["runtime"], serde_json::Value::Null);
    }

    /// A Lab gets the same notes block as a One ROM.  This image doesn't point
    /// at a runtime structure, so the note says why it's missing.
    #[tokio::test]
    async fn a_lab_gets_parser_notes() {
        let lab = lab_image().await;
        let notes: serde_json::Value = serde_json::from_str(
            &parser_notes(
                lab.runtime.as_ref().err().copied(),
                &lab.newer_generations(),
            )
            .unwrap()
            .expect("notes expected"),
        )
        .unwrap();
        assert_eq!(notes["runtime_absent"]["reason"], "no_pointer");
    }

    /// A device's worth of entries, using the same `use` category throughout so
    /// a test can pick out the column it cares about. They have no uses, like
    /// entries from a device without `ONEROM_FEAT_GPIO_USES`.
    fn entries(count: u8, gpio_use: u8) -> Vec<GpioEntry> {
        (0..count)
            .map(|gpio| GpioEntry {
                gpio_use_raw: gpio_use,
                level: u8::from(gpio.is_multiple_of(2)),
                is_output: u8::from(gpio.is_multiple_of(3)),
                uses: None,
            })
            .collect()
    }

    /// The number of GPIO rows in a rendered table. The body ends at the blank
    /// line before whatever follows it.
    fn row_count(table: &str) -> usize {
        table
            .lines()
            .skip(2) // headings and rule
            .take_while(|l| !l.is_empty())
            .count()
    }

    /// The `Function` cell for `gpio`, read out of a rendered table rather than
    /// from the labelling helper, so the assertions are about what a user sees.
    fn function_cell(table: &str, gpio: u8) -> String {
        let widths: Vec<usize> = table
            .lines()
            .nth(1)
            .expect("rule row")
            .split_whitespace()
            .map(str::len)
            .collect();
        let row = table
            .lines()
            .skip(2)
            .take_while(|l| !l.is_empty())
            .find(|l| l.split_whitespace().next() == Some(&gpio.to_string()))
            .unwrap_or_else(|| panic!("no row for GPIO{gpio}\n{table}"));
        // Two leading spaces, then the GPIO column and its two-space gutter.
        let start = 2 + widths[0] + 2;
        row[start..]
            .chars()
            .take(widths[GPIO_FUNCTION_COLUMN])
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn table_names_every_function_of_a_gpio_in_one_column() {
        let board = Board::try_from_str("fire-24-f").unwrap();
        let table = render_gpio_table(
            Some(&board),
            Some(ChipType::Chip2364),
            0,
            &entries(30, GpioUse::ServingRead as u8),
            true,
            true,
            0,
            false,
        );

        // One column, holding socket signals, board peripherals and header pins
        // alike - all of them things the GPIO is.
        assert!(!table.contains("Pad"), "{table}");
        assert_eq!(function_cell(&table, 16), "A7");
        assert_eq!(function_cell(&table, 10), "CS1");
        assert_eq!(function_cell(&table, 26), "SEL_A");
        assert_eq!(function_cell(&table, 9), "X1");
        assert_eq!(function_cell(&table, 8), "X2");

        // The device's own column, and the ADC pins' tolerance.
        assert!(table.contains("serving (read)"), "{table}");
        assert!(table.contains("3V3"), "{table}");
        assert!(table.contains("5V = 5V-tolerant"), "{table}");

        // One row per GPIO, with --all.
        assert_eq!(row_count(&table), 30, "{table}");
    }

    #[test]
    fn table_function_column_names_only_gpios() {
        // GPIO24/25 are the SEL_D/SEL_C pins, which share their nets with the
        // SWDIO/SWCLK debug pins. Those are dedicated RP2350 pins, not GPIOs, so
        // a GPIO-indexed table must not claim GPIO24 is SWDIO. (Not verbose:
        // the legend mentions both names, to explain their absence.)
        let board = Board::try_from_str("fire-24-f").unwrap();
        let table = render_gpio_table(
            Some(&board),
            Some(ChipType::Chip2364),
            0,
            &entries(30, GpioUse::Free as u8),
            true,
            false,
            0,
            false,
        );
        assert!(!table.contains("SWDIO"), "{table}");
        assert!(!table.contains("SWCLK"), "{table}");
        assert_eq!(function_cell(&table, 24), "SEL_D");
        assert_eq!(function_cell(&table, 25), "SEL_C");
    }

    #[test]
    fn table_names_both_functions_of_a_shared_system_gpio() {
        // fire-24-f drives the status LED and the NeoPixel from GPIO 29.
        let board = Board::try_from_str("fire-24-f").unwrap();
        assert_eq!(board.pin_status(), 29);
        assert_eq!(board.pin_neo(), Some(29));
        let table = render_gpio_table(
            Some(&board),
            Some(ChipType::Chip2364),
            0,
            &entries(30, GpioUse::SystemPin as u8),
            true,
            false,
            0,
            false,
        );
        assert_eq!(function_cell(&table, 29), "Status LED, RGB LED");

        // fire-28-c has them on distinct GPIOs, which must name one each.
        let b28 = Board::try_from_str("fire-28-c").unwrap();
        assert_eq!(b28.pin_status(), 45);
        assert_eq!(b28.pin_neo(), Some(44));
        let table = render_gpio_table(
            Some(&b28),
            Some(ChipType::Chip2364),
            0,
            &entries(48, GpioUse::SystemPin as u8),
            true,
            false,
            0,
            false,
        );
        assert_eq!(function_cell(&table, 45), "Status LED");
        assert_eq!(function_cell(&table, 44), "RGB LED");
    }

    #[test]
    fn table_does_not_name_one_net_twice() {
        // A 32-pin board breaks its high address lines out onto header pins, so
        // the socket signal and the pin are the same net under the same name.
        let board = Board::try_from_str("fire-32-b").unwrap();
        let table = render_gpio_table(
            Some(&board),
            Some(ChipType::Chip27C040),
            0,
            &entries(48, GpioUse::ServingRead as u8),
            true,
            false,
            0,
            false,
        );
        for line in table.lines().skip(2).take_while(|l| !l.is_empty()) {
            let cell = line
                .split_whitespace()
                .nth(1)
                .expect("a function cell")
                .to_string();
            assert!(!line.contains(&format!("{cell}, {cell}")), "{line}");
        }
        // The shared pin/socket case is present in this board at all, so the
        // assertion above is not vacuous.
        let a_header_pin_gpio = board
            .addr_pins()
            .iter()
            .copied()
            .find(|&g| gpio::header_role(&board, g).is_some_and(|r| r.starts_with('A')))
            .expect("fire-32-b breaks out address lines");
        assert!(
            !function_cell(&table, a_header_pin_gpio).contains(','),
            "{}",
            function_cell(&table, a_header_pin_gpio)
        );
    }

    #[test]
    fn table_hides_unconnected_gpios_by_default() {
        let board = Board::try_from_str("fire-28-c").unwrap();
        let all = render_gpio_table(
            Some(&board),
            Some(ChipType::Chip2364),
            0,
            &entries(48, GpioUse::Free as u8),
            true,
            false,
            0,
            false,
        );
        let default = render_gpio_table(
            Some(&board),
            Some(ChipType::Chip2364),
            0,
            &entries(48, GpioUse::Free as u8),
            false,
            false,
            0,
            false,
        );

        assert_eq!(row_count(&all), 48, "{all}");
        assert!(row_count(&default) < row_count(&all), "{default}");

        // Every hidden row is accounted for, and the count is right.
        let hidden = row_count(&all) - row_count(&default);
        assert!(
            default.contains(&format!("{hidden} GPIOs with no function are hidden")),
            "{default}"
        );
        assert!(!all.contains("hidden"), "{all}");

        // The drivable pins report `free`, so a filter on the device's `use`
        // would drop exactly the rows this table exists to show. They must
        // survive the default view.
        for pin in ["X1", "X2", "SEL_A", "SEL_B", "SEL_C", "SEL_D"] {
            assert!(default.contains(pin), "{pin} missing\n{default}");
        }
    }

    #[test]
    fn table_legend_is_verbose_only() {
        let board = Board::try_from_str("fire-24-f").unwrap();
        let quiet = render_gpio_table(
            Some(&board),
            Some(ChipType::Chip2364),
            0,
            &entries(30, GpioUse::Free as u8),
            true,
            false,
            0,
            false,
        );
        let loud = render_gpio_table(
            Some(&board),
            Some(ChipType::Chip2364),
            0,
            &entries(30, GpioUse::Free as u8),
            true,
            true,
            0,
            false,
        );
        assert!(
            !quiet.contains("board peripheral and header pin connected"),
            "{quiet}"
        );
        assert!(!quiet.contains("5V-tolerant"), "{quiet}");
        assert!(
            loud.contains("board peripheral and header pin connected"),
            "{loud}"
        );
        assert!(loud.contains("onerom control pin"), "{loud}");
        // The table itself is identical either way.
        assert_eq!(row_count(&quiet), row_count(&loud));
    }

    #[test]
    fn table_columns_line_up() {
        let board = Board::try_from_str("fire-32-b").unwrap();
        let table = render_gpio_table(
            Some(&board),
            Some(ChipType::Chip27512),
            0,
            &entries(48, GpioUse::Free as u8),
            true,
            true,
            0,
            false,
        );

        // Every table line - headings, rule and rows - starts each column at the
        // same offset. The rule row is the reference.
        let lines: Vec<&str> = table.lines().collect();
        let rule = lines.iter().find(|l| l.contains("----")).expect("rule row");
        let starts: Vec<usize> = rule
            .char_indices()
            .filter(|(i, c)| *c == '-' && (*i == 0 || !rule.starts_with('-')))
            .map(|(i, _)| i)
            .filter(|i| rule.as_bytes().get(i.wrapping_sub(1)) != Some(&b'-'))
            .collect();
        assert_eq!(starts.len(), GPIO_HEADINGS.len(), "{table}");

        let heading_line = lines[0];
        for (col, start) in starts.iter().enumerate() {
            assert_eq!(
                heading_line[*start..].split_whitespace().next(),
                Some(GPIO_HEADINGS[col].split(' ').next().unwrap()),
                "column {col} at {start}\n{table}"
            );
        }
    }

    #[test]
    fn table_degrades_without_a_board() {
        // An unrecognised board loses the names, not the listing - including
        // under the default filter, which cannot rule anything out without a
        // board to ask.
        let table = render_gpio_table(
            None,
            None,
            0,
            &entries(30, GpioUse::Free as u8),
            false,
            true,
            0,
            false,
        );
        assert!(table.contains("Current use"), "{table}");
        assert!(table.contains("free"), "{table}");
        assert_eq!(row_count(&table), 30, "{table}");
        assert!(!table.contains("hidden"), "{table}");
        // Tolerance is unknown, and says so rather than claiming 5V.
        assert!(table.contains('?'), "{table}");
        assert!(table.contains("not characterised pin by pin"), "{table}");
    }

    #[test]
    fn table_degrades_without_a_chip_type() {
        // A ROM type this build cannot resolve still names socket pins by their
        // socket position, rather than showing them as nothing.
        let board = Board::try_from_str("fire-24-f").unwrap();
        let table = render_gpio_table(
            Some(&board),
            None,
            0,
            &entries(30, GpioUse::Free as u8),
            true,
            true,
            0,
            false,
        );
        assert!(table.contains("socket pin "), "{table}");
        assert!(table.contains("SEL_A"), "{table}");
    }

    #[test]
    fn table_notes_an_uncharacterised_header() {
        let board = Board::try_from_str("ice-24-d").unwrap();
        assert!(board.jumper_header().is_none());
        let table = render_gpio_table(
            Some(&board),
            None,
            0,
            &entries(16, GpioUse::Free as u8),
            true,
            true,
            0,
            false,
        );
        assert!(
            table.contains("header layout is not characterised"),
            "{table}"
        );
        // The pins it can still name are named.
        assert!(table.contains("SEL_A"), "{table}");
    }

    #[test]
    fn table_shows_a_single_gpio_at_its_own_number() {
        let board = Board::try_from_str("fire-24-f").unwrap();
        let table = render_gpio_table(
            Some(&board),
            Some(ChipType::Chip2364),
            9,
            &entries(1, GpioUse::Free as u8),
            true,
            false,
            0,
            false,
        );
        // --pin gpio9 shows GPIO 9, not GPIO 0.
        assert!(table.contains("\n  9 "), "{table}");
        assert_eq!(function_cell(&table, 9), "X1");
    }

    #[test]
    fn table_shows_an_unrecognised_use_raw() {
        // A category from a device newer than this build must not be guessed at.
        let board = Board::try_from_str("fire-24-f").unwrap();
        let table = render_gpio_table(Some(&board), None, 0, &entries(4, 9), true, false, 0, false);
        assert!(table.contains("unknown (9)"), "{table}");
    }

    #[test]
    fn table_marks_a_free_reserved_gpio_reserved() {
        let board = Board::try_from_str("fire-24-f").unwrap();
        let use_of = |gpio_use: GpioUse, reserved: bool| {
            let table = render_gpio_table(
                Some(&board),
                None,
                25,
                &entries(1, gpio_use as u8),
                true,
                false,
                if reserved { 1 << 25 } else { 0 },
                false,
            );
            let row = table.lines().nth(2).expect("one row").to_string();
            row.split("  ").last().unwrap().trim().to_string()
        };
        assert_eq!(use_of(GpioUse::Free, true), "reserved");
        assert_eq!(use_of(GpioUse::InputForced, true), "reserved");
        assert_eq!(use_of(GpioUse::ServingRead, true), "serving (read)");
        assert_eq!(use_of(GpioUse::Plugin, true), "plugin");
        assert_eq!(use_of(GpioUse::InputForced, false), "input forced");
    }

    #[test]
    fn a_data_pin_in_standby_is_labelled_standby() {
        let board = Board::try_from_str("fire-24-f").unwrap();
        let use_of = |gpio_use: GpioUse, standby: bool| {
            let table = render_gpio_table(
                Some(&board),
                None,
                0,
                &entries(1, gpio_use as u8),
                true,
                false,
                0,
                standby,
            );
            let row = table.lines().nth(2).expect("one row").to_string();
            row.split("  ").last().unwrap().trim().to_string()
        };
        assert_eq!(use_of(GpioUse::ServingDriven, true), "standby");
        assert_eq!(use_of(GpioUse::ServingDriven, false), "serving (driven)");
        assert_eq!(use_of(GpioUse::ServingRead, true), "serving (read)");
    }

    #[test]
    fn the_selected_slot_is_active_or_in_standby() {
        assert!(slot_count_line(3, Some(1), false).ends_with("Slot 1 is selected (active)"));
        assert!(slot_count_line(3, Some(1), true).ends_with("Slot 1 is selected (standby)"));
        assert!(!slot_count_line(3, None, true).contains("selected"));
        assert_eq!(slot_heading(1, true, false), "Slot 1 (selected, active):");
        assert_eq!(slot_heading(1, true, true), "Slot 1 (selected, standby):");
        assert_eq!(slot_heading(2, false, true), "Slot 2:");
    }

    /// The global and per-slot values are displayed rounded up to the
    /// metadata's units.
    #[tokio::test]
    async fn addr_mon_min_cs_act_ns_is_displayed_where_set() {
        use crate::test_board::{holds, image_addr_mon, shows};
        use onerom_cli::image::parse_firmware;

        let parsed = parse_firmware(&image_addr_mon(Some(141), &[Some(300), None]).await).await;
        let line = addr_mon_min_cs_act_line(&parsed).unwrap();
        assert!(holds(&line, &["150ns"]), "{line}");
        let slots = &parsed.as_schema().unwrap().metadata().unwrap().rom_slots;
        let lines = |slot: usize| slot_override_lines(&slots[slot]);
        assert!(shows(lines(0), &["300ns"]), "{:?}", lines(0));
        assert!(lines(1).is_empty(), "{:?}", lines(1));

        let unset = parse_firmware(&image_addr_mon(None, &[None]).await).await;
        assert_eq!(addr_mon_min_cs_act_line(&unset), None);
    }

    /// Each value is displayed where it's set, globally and for its slot.
    #[tokio::test]
    async fn data_slew_and_drive_are_displayed_where_set() {
        use crate::test_board::{image_data_slew_drive, shows};
        use onerom_cli::image::parse_firmware;
        use serde_json::json;

        let slots = [json!({ "data_drive": "12mA" }), json!({})];
        let global = json!({ "data_slew": "slow", "data_drive": "2mA" });
        let parsed = parse_firmware(&image_data_slew_drive(global, &slots).await).await;
        let global = global_data_pin_lines(&parsed);
        assert_eq!(global.len(), 2, "{global:?}");
        assert!(shows(&global, &["slow"]), "{global:?}");
        assert!(shows(&global, &["2mA"]), "{global:?}");
        let slots = &parsed.as_schema().unwrap().metadata().unwrap().rom_slots;
        let lines = |slot: usize| slot_override_lines(&slots[slot]);
        assert_eq!(lines(0).len(), 2, "{:?}", lines(0));
        assert!(shows(lines(0), &["12mA"]), "{:?}", lines(0));
        assert!(lines(1).is_empty(), "{:?}", lines(1));

        let unset = parse_firmware(&image_data_slew_drive(json!({}), &[json!({})]).await).await;
        assert!(global_data_pin_lines(&unset).is_empty());
    }

    /// A 27C400 slot built with force-16-bit is detected and one built without
    /// it isn't.
    #[tokio::test]
    async fn force_16_bit_is_detected_where_set() {
        use crate::test_board::image_overrides;
        use onerom_cli::image::parse_firmware;

        let overrides = serde_json::json!({ "fire": { "force_16_bit": true } });
        let parsed = parse_firmware(&image_overrides(overrides).await).await;
        let slots = &parsed.as_schema().unwrap().metadata().unwrap().rom_slots;
        assert!(forces_16_bit(&slots[0]));
        assert!(!forces_16_bit(&slots[1]));
    }

    /// Print every shape the table takes, for eyeballing:
    /// `cargo test -p onerom --bin onerom show_gpio_table -- --nocapture`.
    #[test]
    fn show_gpio_table() {
        // Mixed categories, so every rendering of the use column appears.
        let mixed =
            |count: u8, driven: std::ops::RangeInclusive<u8>, system: u8| -> Vec<GpioEntry> {
                (0..count)
                    .map(|gpio| GpioEntry {
                        gpio_use_raw: if driven.contains(&gpio) {
                            GpioUse::ServingDriven as u8
                        } else if gpio == system {
                            GpioUse::SystemPin as u8
                        } else if gpio > *driven.end() && gpio < system {
                            GpioUse::ServingRead as u8
                        } else {
                            GpioUse::Free as u8
                        },
                        level: u8::from(gpio.is_multiple_of(2)),
                        is_output: u8::from(driven.contains(&gpio)),
                        uses: None,
                    })
                    .collect()
            };

        for (label, board, chip, count) in [
            (
                "RP2350A, 30 GPIOs, shared status LED / NeoPixel",
                Some("fire-24-f"),
                Some(ChipType::Chip2364),
                30u8,
            ),
            (
                "RP2350B, 48 GPIOs, status LED and NeoPixel distinct",
                Some("fire-28-c"),
                Some(ChipType::Chip2364),
                48,
            ),
            (
                "RP2350B, address lines broken out onto header pins",
                Some("fire-32-b"),
                Some(ChipType::Chip27C040),
                48,
            ),
            (
                "RP2350B, 48 GPIOs, 16-bit ROM with a /BYTE pin",
                Some("fire-40-b"),
                Some(ChipType::Chip27C400),
                48,
            ),
            (
                "no header descriptor, no per-pin tolerance",
                Some("ice-24-d"),
                Some(ChipType::Chip2364),
                16,
            ),
            ("board known, ROM type not", Some("fire-24-f"), None, 30),
            ("board unrecognised", None, None, 30),
        ] {
            let board = board.map(|b| Board::try_from_str(b).unwrap());
            let entries = mixed(count, 0..=7, count.saturating_sub(1));
            // Both the default view and --all, and both with and without the
            // legend, so every shape the command can print is eyeballable.
            for (view, show_unconnected, verbose) in
                [("default", false, false), ("--all --verbose", true, true)]
            {
                println!("\n=== {label} ({view}) ===");
                println!(
                    "{}",
                    render_gpio_table(
                        board.as_ref(),
                        chip,
                        0,
                        &entries,
                        show_unconnected,
                        verbose,
                        0,
                        false
                    )
                );
            }
        }
    }
}
