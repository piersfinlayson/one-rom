// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Building a One ROM's image and programming it onto the One ROM, as
//! `onerom program`, `onerom update` and `onerom clone` do.

use std::io::Write;

use onerom_app::{
    CheckedImage, FlashPlan, FlashStep, ImageProblem, LocalFetch, read_commissioning,
};
use onerom_config::fw::{FirmwareProperties, FirmwareVersion, ServeAlg};
use onerom_config::hw::{Board, BoardSize};
use onerom_config::mcu::Variant;
use onerom_config::pin::ReservedPins;
use onerom_fw::get_rom_files_async;
use onerom_fw::net::fetch_license_async;
use onerom_fw_parser::ParsedDevice;
use onerom_gen::{
    Builder, ChipSetConfig, Config, ConfigOverrides, Error as GenError, License,
    supports_board_size,
};

use crate::byte_order::{SlotCheck, check_slots};
use crate::device::select_device_by_chip_id;
use crate::error::image_problem_warning;
use crate::flash::plan_write;
use crate::otp::PicobootOtp;
use crate::plugin::{PluginNote, ResolvedPlugin, check_config_plugins, resolve_config_plugins};
use crate::usb::{FLASH_BASE, RebootArgs, flash_program, flash_read, reboot};
use crate::{Device, DeviceState, Error, Options};

/// Returns the image and its parse, or fails on the first problem `checked`
/// found. With `force` each problem prints as a warning instead. `board` is the
/// board the image was checked for.
pub fn accept_image(
    options: &Options,
    checked: CheckedImage,
    force: bool,
    board: Option<Board>,
) -> Result<(Vec<u8>, ParsedDevice), Error> {
    let CheckedImage {
        image,
        device,
        problems,
        ..
    } = checked;
    if options.verbose
        && let (Some(expected), Some(actual)) = (board, device.get_board())
        && actual == expected
    {
        println!("Board match confirmed: {}", expected.name());
    }

    // A clean parse is reported between the board check and the image file
    // check, the order check_image runs them in.
    let mut parsed = options.verbose && device.parse_errors().is_empty();
    for problem in problems {
        if parsed && !matches!(problem, ImageProblem::BoardMismatch { .. }) {
            print_parsed(&device);
            parsed = false;
        }
        if !force {
            return Err(problem.into());
        }
        eprintln!("{}", image_problem_warning(&problem));
    }
    if parsed {
        print_parsed(&device);
    }
    Ok((image, device))
}

fn print_parsed(device: &ParsedDevice) {
    if let Some(version) = device.version() {
        println!("Assembled firmware version {version} parsed successfully with no errors");
    }
}

/// Build a ROM image from a JSON configuration string.
///
/// Takes the config as an already-resolved JSON string (not a file path).
/// The CLI's `resolve_config_json` obtains the JSON from any config source.
///
/// `size` is the size of board the image is for.
///
/// `force` accepts the config checks that are refused by default, reporting
/// each one that fires as a warning instead.
///
/// The config's plugins are fetched through `fetch`.
///
/// `byte_order` receives the byte-order checks of the config's 16-bit ROM
/// images once they are loaded, before the image is assembled.
#[allow(clippy::too_many_arguments)]
pub async fn build_rom_image<F: LocalFetch<Error = onerom_fw::Error>>(
    options: &Options,
    config_json: &str,
    version: FirmwareVersion,
    board: Board,
    mcu: Variant,
    size: BoardSize,
    force: bool,
    fetch: &F,
    before_fetch: impl FnOnce(&Config) -> Result<(), Error>,
    byte_order: impl FnOnce(&[SlotCheck]),
) -> Result<(FirmwareProperties, Vec<u8>, Vec<u8>, String), Error> {
    let overrides = ConfigOverrides::default().allow_turbo_boot_multi_slot(force);

    let (mut builder, warnings) =
        Builder::from_json_with_overrides(version, mcu.family(), config_json, &overrides).map_err(
            |e| {
                // Give the one check --force covers a message naming it;
                // onerom-gen knows nothing about the CLI's flags.
                if matches!(e, GenError::TurboBootMultiSlot { .. }) {
                    Error::TurboBootMultiSlot(e)
                } else {
                    Error::Build(onerom_fw::Error::parse(e))
                }
            },
        )?;

    for warning in warnings {
        eprintln!("Warning: {warning}\n  Continuing due to --force.");
    }

    // Checked before anything is fetched.
    let reserved = builder
        .config()
        .reserved_pins_on(board)
        .map_err(|e| Error::Build(onerom_fw::Error::parse(e)))?;
    if let Some(warning) = unselectable_slots(builder.config(), board, reserved) {
        eprintln!("Warning: {warning}");
    }

    for license in builder.licenses() {
        accept_license(options, &license).await?;
        builder
            .accept_license(&license)
            .map_err(onerom_fw::Error::license)?;
    }

    // Before any ROM image or plugin referred to by name is downloaded.
    before_fetch(builder.config())?;

    let plugins = resolve_config_plugins(&mut builder, &version, fetch).await?;
    if options.verbose {
        print_resolved_plugins(&plugins);
    }

    get_rom_files_async(&mut builder).await?;

    // Before the image is assembled, so a 16-bit ROM supplied the wrong way
    // round is reported before the user waits for a build.
    byte_order(&check_slots(&builder));

    // A plugin referred to by URL hasn't been checked against the manifest.
    // The others have, and checking them again is harmless.
    report_plugin_checks(
        options,
        check_config_plugins(&builder, &version, fetch).await?,
    );

    let fw_props = FirmwareProperties::new(version, board, mcu, ServeAlg::default(), true)?
        .with_board_size(size);
    #[allow(clippy::wildcard_enum_match_arm)]
    let (metadata, roms) = builder.build(fw_props).map_err(|e| match e {
        // `firmware build` adds advice to this one.
        GenError::SlotDoesNotFit { slot } => Error::SlotDoesNotFit {
            slot: rom_slot_number(builder.config(), slot),
            advise_second_chip: false,
        },
        e => Error::Build(onerom_fw::Error::build(e)),
    })?;

    let desc = builder
        .description_for_board(board)
        .map_err(onerom_fw::Error::build)?;

    Ok((fw_props, metadata, roms, desc))
}

/// Converts a chip set number, as in [`onerom_gen::Error::SlotDoesNotFit`], to a
/// ROM slot number. ROM slots start at 0 and don't include plugins.
pub fn rom_slot_number(config: &Config, set: usize) -> usize {
    config.chip_sets[..set]
        .iter()
        .filter(|set| is_rom_slot(set))
        .count()
}

fn is_rom_slot(set: &ChipSetConfig) -> bool {
    !set.chips.iter().any(|c| c.chip_type.resolved().is_plugin())
}

/// The warning for ROM slots that can't be selected with the image select
/// jumpers.
///
/// Slots are numbered from 0 excluding plugins, as in `inspect slots`. Turbo
/// boot and a boot slot don't use the jumpers.
pub fn unselectable_slots(config: &Config, board: Board, reserved: ReservedPins) -> Option<String> {
    if config.turbo_boot || config.boot_slot.is_some() {
        return None;
    }
    let slots = config
        .chip_sets
        .iter()
        .filter(|set| is_rom_slot(set))
        .count();
    let pins: Vec<String> = reserved
        .select_pins_read(&board)
        .map(|pin| pin.silkscreen().to_string())
        .collect();
    let combinations = 1usize << pins.len();
    if slots <= combinations {
        return None;
    }

    let (first, last) = (combinations, slots - 1);
    let which = match last - first {
        0 => format!("slot {first} cannot"),
        1 => format!("slots {first} and {last} cannot"),
        _ => format!("slots {first} to {last} cannot"),
    };
    // Every Fire board has image select pins so an empty list means all are
    // reserved.
    let why = match pins.as_slice() {
        [] => "Every image select pin is reserved.".to_string(),
        [only] => format!("{only} provides 2 combinations for {slots} slots."),
        [rest @ .., last] => format!(
            "{} and {last} provide {combinations} combinations for {slots} slots.",
            rest.join(", ")
        ),
    };
    Some(format!("{which} be selected by jumpers. {why}"))
}

pub fn print_resolved_plugins(plugins: &[ResolvedPlugin]) {
    for plugin in plugins {
        println!(
            "Resolved plugin: {}/{} v{} ({})",
            plugin.plugin_type.short(),
            plugin.name,
            plugin.version,
            plugin.file(),
        );
    }
}

/// Report the non-fatal outcomes of checking the plugins a config named.
///
/// A skipped check is always reported, whatever the verbosity: the published
/// compatibility window is the only thing standing between a stale plugin and a
/// device that hard faults on boot, so a build that could not consult it must
/// say so.  A check that ran, and a plugin there was nothing to check, are
/// detail for --verbose.
fn report_plugin_checks(options: &Options, notes: Vec<PluginNote<onerom_fw::Error>>) {
    for note in notes {
        match note {
            PluginNote::Checked { name, version } => {
                if options.verbose {
                    println!("Plugin '{name}' v{version} is compatible with firmware");
                }
            }
            PluginNote::Unofficial { source } => {
                if options.verbose {
                    println!(
                        "Plugin {source} is not an official One ROM plugin - no published compatibility to check"
                    );
                }
            }
            PluginNote::Unchecked { source, error } => {
                eprintln!(
                    "Warning: could not check plugin {source} for firmware compatibility\n  {error}"
                );
            }
        }
    }
}

pub async fn accept_license(options: &Options, license: &License) -> Result<(), Error> {
    let text = fetch_license_async(&license.url).await?;

    println!("License required:");
    println!("---");
    println!("{text}");
    println!("---");

    if options.yes {
        println!("Auto-accepted (--yes)");
        return Ok(());
    }

    print!("Do you accept this license? (y/N): ");
    std::io::stdout()
        .flush()
        .map_err(|e| Error::Other(e.to_string()))?;

    let mut input = String::new();
    std::io::stdin()
        .read_line(&mut input)
        .map_err(|e| Error::Other(e.to_string()))?;

    match input.trim().to_lowercase().as_str() {
        "y" | "yes" => Ok(()),
        _ => Err(Error::LicenseNotAccepted),
    }
}

/// The size to build an image for a `size` One ROM with firmware `version`.
/// It's M where the firmware doesn't support `size`.
pub fn image_size(version: FirmwareVersion, size: BoardSize) -> BoardSize {
    if supports_board_size(version, size) {
        size
    } else {
        BoardSize::M
    }
}

/// Reads back each chip `plan` writes and compares it with what was written.
async fn verify_flash(options: &Options, plan: &FlashPlan<'_>) -> Result<(), Error> {
    let device = options.device.as_ref().unwrap();
    for step in plan.steps() {
        let FlashStep::Write { addr, data } = *step else {
            continue;
        };
        if options.verbose {
            println!("{}", verify_line(addr, data));
        }
        let readback = flash_read(device, addr, data.len() as u32).await?;
        let offset = (addr - FLASH_BASE) as usize;
        for (i, (expected, actual)) in data.iter().zip(readback.iter()).enumerate() {
            if expected != actual {
                return Err(Error::VerifyFailed(offset + i, *expected, *actual));
            }
        }
    }
    println!("Verification passed");
    Ok(())
}

/// The line `--verbose` shows before reading back `data` from `addr`.
pub fn verify_line(addr: u32, data: &[u8]) -> String {
    format!("Verifying {} bytes at {addr:#010x}...", data.len())
}

/// A device in any of these states is stopped before its flash is erased or a RAM
/// image is run on it. [`DeviceState::Unknown`] may be running newer firmware.
pub const STOP_BEFORE_ERASE: [DeviceState; 3] = [
    DeviceState::Running,
    DeviceState::Limp,
    DeviceState::Unknown,
];

/// Flashes `data` and reads it back where `verify`. `image_board` is the
/// board the image is for. `force` programs a board commissioned as another
/// board. `stopped` is whether the caller stopped the device. A refused image
/// leaves the device as it was.
pub async fn flash_device(
    options: &mut Options,
    data: &[u8],
    image_board: Option<Board>,
    force: bool,
    verify: bool,
    stopped: bool,
) -> Result<(), Error> {
    let stopped = reboot_to_stopped(options, &STOP_BEFORE_ERASE).await? || stopped;

    let device = options.device.as_ref().unwrap();
    // The stopped board's size comes from OTP through the bootloader.
    let plan = plan_write(data, image_board, device.board_size(), force, async || {
        read_commissioned_board(device).await
    })
    .await;
    let plan = match plan {
        Ok(plan) => plan,
        Err(e) => return restart(options, stopped, Err(e)).await,
    };
    // After the board and size checks, since a refused image isn't written.
    println!("Programming device - DO NOT DISCONNECT");
    if options.verbose {
        for line in plan_lines(&plan) {
            println!("{line}");
        }
    }
    flash_program(device, &plan).await?;

    if verify {
        verify_flash(options, &plan).await?;
    }
    Ok(())
}

/// The lines `--verbose` shows for `plan`'s steps, one each.
pub fn plan_lines(plan: &FlashPlan<'_>) -> Vec<String> {
    plan.steps()
        .iter()
        .filter_map(|step| match *step {
            FlashStep::Erase { addr, len } => {
                Some(format!("Erasing {len} bytes at {addr:#010x}..."))
            }
            FlashStep::Write { addr, data } => {
                Some(format!("Flashing {} bytes to {addr:#010x}...", data.len()))
            }
            // flash_program refuses a step it doesn't know.
            _ => None,
        })
        .collect()
}

/// Reboots the device into the bootloader if its state is one of `states` and
/// selects it again by its chip ID. Returns whether it rebooted it.
pub async fn reboot_to_stopped(
    options: &mut Options,
    states: &[DeviceState],
) -> Result<bool, Error> {
    let device = options.device.as_ref().unwrap();
    if !states.contains(&device.state) {
        return Ok(false);
    }

    if options.verbose {
        let state = if device.state == DeviceState::Limp {
            "in limp mode"
        } else {
            "running"
        };
        println!("Device is {state}, rebooting into stopped mode...");
    }
    let chip_id = device.chip_id;
    reboot(device, &RebootArgs::stopped(false, false), options).await?;

    let new_device = select_device_by_chip_id(chip_id, options).await?;
    if states.contains(&new_device.state) {
        return Err(Error::DeviceStillRunning);
    }
    options.device = Some(new_device);
    Ok(true)
}

/// Reboots a device that [`reboot_to_stopped`] stopped back into running
/// mode.
async fn reboot_to_running(options: &Options) -> Result<(), Error> {
    let device = options.device.as_ref().unwrap();
    if options.verbose {
        println!("Rebooting device into running mode...");
    }
    reboot(device, &RebootArgs::running(false, false), options).await
}

/// Reboots a One ROM this command `stopped` back into running mode and
/// returns `result`. A failed reboot is the error where `result` is `Ok`.
pub async fn restart(
    options: &Options,
    stopped: bool,
    result: Result<(), Error>,
) -> Result<(), Error> {
    if !stopped {
        return result;
    }
    match (result, reboot_to_running(options).await) {
        (Ok(()), rebooted) => rebooted,
        (Err(e), Ok(())) => Err(e),
        (Err(e), Err(reboot)) => {
            eprintln!("Warning: couldn't reboot the One ROM into running mode.\n  {reboot}");
            Err(e)
        }
    }
}

/// The board `device` is commissioned as, `None` where it isn't commissioned.
/// Where OTP can't be read it warns that the board isn't checked.
async fn read_commissioned_board(device: &Device) -> Option<String> {
    let area = match PicobootOtp::open(device).await {
        Ok(mut otp) => read_commissioning(&mut otp).await.map_err(Error::from),
        Err(e) => Err(e),
    };
    match area {
        Ok(area) => area.current()?.board().map(str::to_string),
        Err(e) => {
            eprintln!(
                "Warning: Commissioning information couldn't be read so unable to check whether the board type matches version being programmed\n  {e}"
            );
            None
        }
    }
}

pub async fn reboot_and_rescan(
    options: &mut Options,
    reboot_args: &RebootArgs,
) -> Result<(), Error> {
    let device = options.device.as_ref().unwrap();
    if options.verbose {
        println!("Rebooting device...");
    }
    let chip_id = device.chip_id;
    reboot(device, reboot_args, options).await?;

    if !reboot_args.fast {
        let device = select_device_by_chip_id(chip_id, options).await?;
        if options.verbose {
            println!("{device}");
        }
        options.device = Some(device);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_is_stopped_before_erasing_from_every_state_but_stopped() {
        use DeviceState::{Limp, Running, Stopped, Unknown};
        for state in [Unknown, Stopped, Running, Limp] {
            // If this fails to compile, add the new state to the list above
            let stop = match state {
                Stopped => false,
                Unknown | Running | Limp => true,
            };
            assert_eq!(STOP_BEFORE_ERASE.contains(&state), stop, "{state}");
        }
    }
}
