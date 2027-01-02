// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Rebuilding a One ROM from its read-back config, as `onerom update` and
//! `onerom clone` do.

use std::ops::Range;

use onerom_app::{
    BoardSize, CheckedImage, ReadBack, RecordedPlugin, RecoveryProblem, assemble_image,
    published_plugins,
};
use onerom_config::fw::FirmwareVersion;
use onerom_config::hw::Board;
use onerom_config::mcu::Variant;
use onerom_fw_parser::ParsedDevice;
use onerom_gen::{Config, INLINE_BASE64, SizeHandling, Transform};
use onerom_metadata::FlashRegions;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;

use crate::byte_order::SlotCheck;
use crate::program::{
    STOP_BEFORE_ERASE, accept_image, build_rom_image, flash_device, image_size, reboot_and_rescan,
    reboot_to_stopped, restart,
};
use crate::read_back::{
    inline_files, is_newer, newer_text, problem_error, problem_warnings, read_back,
};
use crate::usb::{FLASH_BASE, RebootArgs, flash_read};
use crate::{Device, Error, Options};

/// `boot_slot_index` where runtime info doesn't record the boot slot.
const SLOT_NONE: u8 = 0xFF;

/// The command a rebuild is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Update,
    Clone,
}

impl Command {
    /// The One ROM or firmware file the command reads, as the subject of a
    /// sentence.
    pub fn source(self) -> &'static str {
        match self {
            Command::Update => "The One ROM",
            Command::Clone => "The source",
        }
    }
}

/// Reads `device` back and checks it with [`check_recovered`].
pub async fn read_device(device: &Device, force: bool) -> Result<ReadBack, Error> {
    let read_back = read_back(device).await?;
    check_recovered(&read_back, Command::Update, force)?;
    Ok(read_back)
}

/// Fails where part of `read_back`'s config couldn't be recovered, as
/// `command`'s rebuild would lose it. With `force` it's displayed as a warning
/// instead. Metadata newer than this build is always a warning, as it may not
/// have a setting to lose.
pub fn check_recovered(read_back: &ReadBack, command: Command, force: bool) -> Result<(), Error> {
    let source = format!("{}'s firmware", command.source());
    let lost = |problem: &&RecoveryProblem| !matches!(problem, RecoveryProblem::NewerMetadata);
    if !force && let Some(problem) = read_back.problems.iter().find(lost) {
        return Err(if is_newer(problem) {
            Error::NewerSetting(newer_text(read_back, &source, "onerom", "would be lost"))
        } else {
            problem_error(read_back, problem)
        });
    }
    for warning in problem_warnings(read_back, &source, "onerom", "will be lost") {
        eprintln!("{warning}");
    }
    Ok(())
}

/// A ROM image for [`build_slot`] and [`replace_rom`].
#[derive(Debug, Clone, Copy)]
pub enum SlotImage<'a> {
    /// A file or http(s) URL.
    File(&'a str),
    /// The image's bytes, and the file name One ROM records for it.
    Data { data: &'a [u8], name: &'a str },
}

/// [`inline_slots`]'s config with chip `chip` of ROM slot `slot` replaced by
/// `image`. Without `chip`, the slot's only chip. `transform` and
/// `size_handling` are those of the `transform=` and `size-handling=` slot
/// keys.
///
/// A file with the name of one of `read_back`'s files is that file as `save
/// --path` saved it, possibly edited. Its label is copied from that file's chip
/// so the next save writes the same name and label. Any other file is labelled
/// with its path.
pub fn replace_rom(
    read_back: &ReadBack,
    slot: u8,
    chip: Option<u8>,
    image: SlotImage<'_>,
    transform: &[Transform],
    size_handling: SizeHandling,
) -> Result<Config, Error> {
    let (set, index) = chip_position(read_back, slot, chip)?;
    let (file, label) = match image {
        SlotImage::File(file) => {
            let name = std::path::Path::new(file)
                .file_name()
                .and_then(|name| name.to_str());
            let label = read_back
                .config
                .chip_sets
                .iter()
                .flat_map(|set| &set.chips)
                .find(|chip| {
                    Some(chip.file.as_str()) == name && read_back.file(&chip.file).is_some()
                })
                .and_then(|chip| chip.label.clone());
            (file.to_string(), label)
        }
        SlotImage::Data { data, name } => (
            format!("{INLINE_BASE64}{}", BASE64.encode(data)),
            Some(name.to_string()),
        ),
    };
    let mut config = inline_slots(read_back);
    let chip = &mut config.chip_sets[set].chips[index];
    chip.file = file;
    chip.label = label;
    chip.transform = transform.to_vec();
    chip.size_handling = size_handling;
    Ok(config)
}

/// The chip set of ROM slot `slot` in `read_back`'s config, and the index in it
/// of chip `chip`, or of the slot's only chip.
fn chip_position(
    read_back: &ReadBack,
    slot: u8,
    chip: Option<u8>,
) -> Result<(usize, usize), Error> {
    let set = read_back
        .chip_set_of_slot(slot.into())
        .ok_or_else(|| no_slot(read_back, slot.into()))?;
    let index = chip_index(slot, read_back.config.chip_sets[set].chips.len(), chip)?;
    Ok((set, index))
}

/// [`inline_files`]'s config with every plugin slot inlined as read,
/// published or not, so the data each plugin stores in its slot is kept.
/// `update firmware` builds from [`inline_files`]'s instead so a published
/// plugin comes from its release for the new firmware.
pub fn inline_slots(read_back: &ReadBack) -> Config {
    let mut read_back = read_back.clone();
    read_back.reuse_plugin_slots();
    inline_files(&read_back)
}

fn no_slot(read_back: &ReadBack, slot: usize) -> Error {
    let slots = (0..read_back.config.chip_sets.len())
        .take_while(|&slot| read_back.chip_set_of_slot(slot).is_some())
        .count();
    Error::NoSlot { slot, slots }
}

pub fn reused_firmware(read_back: &ReadBack) -> (Vec<u8>, FirmwareVersion) {
    (read_back.base_firmware.clone(), read_back.version)
}

/// `error`, from building the config `command` read for `board`, as `update`
/// and `clone` report it.
#[allow(clippy::wildcard_enum_match_arm)]
pub fn build_error(command: Command, board: Board, error: Error) -> Error {
    use onerom_fw::Error as FwError;
    use onerom_gen::Error as GenError;

    let Error::Build(error) = error else {
        return error;
    };
    match error {
        FwError::Parse {
            error:
                GenError::FirmwareTooOld {
                    feat,
                    version,
                    minimum,
                },
        }
        | FwError::Build {
            error:
                GenError::FirmwareTooOld {
                    feat,
                    version,
                    minimum,
                },
        } => Error::FirmwareTooOldFor {
            feature: feat.to_string(),
            version,
            minimum,
        },
        // onerom-fw's parse error message is about a supplied config, and
        // this config was read.
        FwError::Parse { error } => Error::Build(FwError::build(error)),
        FwError::Build {
            error:
                GenError::ImageTooSmall {
                    chip_type,
                    filename,
                    expected,
                    actual,
                },
        } => Error::ImageTooSmall {
            file: filename,
            chip_type: chip_type.name().to_string(),
            expected,
            actual,
        },
        FwError::Build {
            error:
                GenError::SlotUnsupported {
                    slot,
                    chip_type,
                    reason,
                    ..
                },
        } if command == Command::Clone => Error::DestinationUnsupported {
            board: board.name().to_string(),
            slot,
            chip_type: chip_type.name().to_string(),
            reason,
        },
        error => Error::Build(error),
    }
}

/// An image built from a One ROM's read-back config, checked and not yet
/// programmed.
pub struct Rebuilt {
    data: Vec<u8>,
    board: Option<Board>,
    force: bool,
    /// The reserved region an update keeps, in One ROM's flash and in `data`.
    reserved: Option<(Range<u32>, Range<u32>)>,
}

/// Builds `config` for `board` with `firmware` for the selected One ROM and
/// checks it. `config` has `read_back`'s files inlined. With `force` a problem
/// the check finds is displayed as a warning. `byte_order` receives the
/// byte-order checks of the config's 16-bit ROM images.
#[allow(clippy::too_many_arguments)]
pub async fn build(
    options: &Options,
    command: Command,
    read_back: &ReadBack,
    config: Config,
    board: Board,
    (firmware, version): (Vec<u8>, FirmwareVersion),
    force: bool,
    byte_order: impl FnOnce(&[SlotCheck]),
) -> Result<Rebuilt, Error> {
    let device = options.device.as_ref().ok_or(Error::NoDevice)?;
    let size = device.flash_chips().size();
    let installed = device.onerom().and_then(ParsedDevice::version);
    let (checked, desc) = build_image(
        options,
        command,
        &config,
        board,
        (firmware, version),
        size,
        force,
        byte_order,
    )
    .await?;
    if options.verbose && !desc.is_empty() {
        println!("ROM configuration:\n---\n{desc}\n---");
    }
    if let Some(line) = firmware_change(installed, version) {
        println!("{line}");
    }
    for line in plugin_changes(&read_back.plugins, &published_plugins(&checked.device)) {
        println!("{line}");
    }

    let (data, image) = accept_image(options, checked, force, Some(board))?;
    let reserved = match command {
        Command::Update => FlashRegions::new(read_back.version)
            .reserved
            .zip(FlashRegions::new(version).reserved),
        Command::Clone => None,
    };
    Ok(Rebuilt {
        data,
        board: image.get_board(),
        force,
        reserved,
    })
}

/// Programs `rebuilt` onto the selected One ROM and reboots it into running
/// mode. The selected One ROM is then the rebooted One ROM.
pub async fn program(options: &mut Options, mut rebuilt: Rebuilt) -> Result<(), Error> {
    let stopped = reboot_to_stopped(options, &STOP_BEFORE_ERASE).await?;
    // Read with One ROM stopped, as running firmware may save to the reserved
    // region.
    if let Some((installed, built)) = rebuilt.reserved {
        let device = options.device.as_ref().ok_or(Error::NoDevice)?;
        let len = installed.end - installed.start;
        let contents = match flash_read(device, FLASH_BASE + installed.start, len).await {
            Ok(contents) => contents,
            Err(e) => return restart(options, stopped, Err(e)).await,
        };
        let built = built.start as usize..built.end as usize;
        if let Some(region) = rebuilt.data.get_mut(built) {
            region.copy_from_slice(&contents);
        }
    }
    flash_device(
        options,
        &rebuilt.data,
        rebuilt.board,
        rebuilt.force,
        false,
        stopped,
    )
    .await?;
    reboot_and_rescan(options, &RebootArgs::running(false, false)).await?;
    println!("Programming complete");
    Ok(())
}

/// [`build`], then [`program`].
#[allow(clippy::too_many_arguments)]
pub async fn rebuild(
    options: &mut Options,
    command: Command,
    read_back: &ReadBack,
    config: Config,
    board: Board,
    firmware: (Vec<u8>, FirmwareVersion),
    force: bool,
    byte_order: impl FnOnce(&[SlotCheck]),
) -> Result<(), Error> {
    let rebuilt = build(
        options, command, read_back, config, board, firmware, force, byte_order,
    )
    .await?;
    program(options, rebuilt).await
}

/// [`build`] for `onerom update slot`: the selected One ROM's image with chip
/// `chip` of ROM slot `slot` replaced by `image`. Without `chip`, the slot's
/// only chip. `transform` and `size_handling` are those of the `transform=`
/// and `size-handling=` slot keys.
///
/// `byte_order` receives the byte-order check of `image`, if it was checked.
#[allow(clippy::too_many_arguments)]
pub async fn build_slot(
    options: &Options,
    slot: u8,
    chip: Option<u8>,
    image: SlotImage<'_>,
    transform: &[Transform],
    size_handling: SizeHandling,
    force: bool,
    byte_order: impl FnOnce(Option<&SlotCheck>),
) -> Result<Rebuilt, Error> {
    let device = options.device.as_ref().ok_or(Error::NoDevice)?;
    let read_back = read_device(device, force).await?;
    let config = replace_rom(&read_back, slot, chip, image, transform, size_handling)?;
    let (set, within) = chip_position(&read_back, slot, chip)?;
    let index = config.chip_sets[..set]
        .iter()
        .map(|set| set.chips.len())
        .sum::<usize>()
        + within;
    let board = read_back.board;
    let firmware = reused_firmware(&read_back);
    build(
        options,
        Command::Update,
        &read_back,
        config,
        board,
        firmware,
        force,
        |checks| byte_order(checks.iter().find(|check| check.index == index)),
    )
    .await
}

/// The ROM slot a running One ROM booted with, numbered from 0 without
/// plugins. One ROM serves this slot after a reboot while its image select
/// jumpers and boot slot stay as they are. `None` where `onerom` doesn't have
/// runtime info.
///
/// Firmware before 0.8.2 doesn't record the boot slot, and doesn't change the
/// slot it records as served after booting, so that slot is the boot slot.
pub fn boot_slot(onerom: &ParsedDevice) -> Option<u8> {
    let runtime = onerom.as_schema()?.runtime()?;
    let index = match runtime.boot_slot_index {
        SLOT_NONE => onerom.active_slot_index()?,
        index => usize::from(index),
    };
    rom_slot(onerom, index)
}

/// The ROM slot a running One ROM records as served, numbered from 0 without
/// plugins. `None` where `onerom` doesn't have runtime info, or serves an
/// image that isn't a ROM slot's.
pub fn served_slot(onerom: &ParsedDevice) -> Option<u8> {
    rom_slot(onerom, onerom.active_slot_index()?)
}

/// The ROM slot number of slot `index`, which counts plugins.
fn rom_slot(onerom: &ParsedDevice, index: usize) -> Option<u8> {
    let view = onerom.slots().find(|view| view.slot_index == index)?;
    u8::try_from(view.user_index?).ok()
}

/// The image built from `config` and the description of its ROMs. The image's
/// reserved region is erased. An update's is copied in by [`program`].
/// `byte_order` receives the byte-order checks of the config's 16-bit ROM
/// images.
#[allow(clippy::too_many_arguments)]
pub async fn build_image(
    options: &Options,
    command: Command,
    config: &Config,
    board: Board,
    (firmware, version): (Vec<u8>, FirmwareVersion),
    size: BoardSize,
    force: bool,
    byte_order: impl FnOnce(&[SlotCheck]),
) -> Result<(CheckedImage, String), Error> {
    let json = config_json(config)?;
    let (fw_props, metadata, roms, desc) = build_rom_image(
        options,
        &json,
        version,
        board,
        Variant::RP2350,
        image_size(version, size),
        force,
        &crate::CliFetch,
        |_| Ok(()),
        byte_order,
    )
    .await
    .map_err(|e| build_error(command, board, e))?;
    let checked = assemble_image(&fw_props, firmware, metadata, roms).await?;
    Ok((checked, desc))
}

pub fn config_json(config: &Config) -> Result<String, Error> {
    serde_json::to_string(config)
        .map_err(|e| Error::Other(format!("Failed to serialize the config: {e}")))
}

/// The line for a rebuild that moves the One ROM from firmware `before` to
/// another release, `after`.
pub fn firmware_change(before: Option<FirmwareVersion>, after: FirmwareVersion) -> Option<String> {
    let release = |version: FirmwareVersion| (version.major(), version.minor(), version.patch());
    let before = before.filter(|&before| release(before) != release(after))?;
    Some(format!("Updating firmware from v{before} to v{after}"))
}

/// A line for each published plugin the rebuild moves to another release.
pub fn plugin_changes(before: &[RecordedPlugin], after: &[RecordedPlugin]) -> Vec<String> {
    after
        .iter()
        .filter_map(|new| {
            let old = before
                .iter()
                .find(|old| old.plugin_type == new.plugin_type && old.name == new.name)?;
            (old.version != new.version).then(|| {
                format!(
                    "Updating plugin {} from v{} to v{}",
                    new.name, old.version, new.version
                )
            })
        })
        .collect()
}

/// The index of chip `chip` of slot `slot`, which holds `chips` chips.
/// Without `chip`, the slot's only chip.
pub fn chip_index(slot: u8, chips: usize, chip: Option<u8>) -> Result<usize, Error> {
    match chip {
        None if chips == 1 => Ok(0),
        None => Err(Error::ChipNeeded { slot, chips }),
        Some(chip) if usize::from(chip) < chips => Ok(usize::from(chip)),
        Some(chip) => Err(Error::NoChip { slot, chip, chips }),
    }
}
