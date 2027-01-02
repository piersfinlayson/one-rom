// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Implementation of `onerom update` and `onerom clone`.
//!
//! Each reads a One ROM or an image file back into its config, changes the
//! config and programs it with `program`'s build and flash steps.

use onerom_app::{
    FlashPlan, PluginType, ReadBack, ReadBackError, SECTOR_SIZE, validate_resolved_plugin_types,
};
use onerom_cli::byte_order::{
    Finding, Intent, Message, SlotCheck, finding_message, print, reporter,
};
use onerom_cli::device::{DeviceState, matches_serial, select_device};
use onerom_cli::plugin::{LocalFetch, ResolvedPlugin, parse_plugin, resolve_plugin};
use onerom_cli::read_back::{
    check_clone_destination, device_read_back_error, inline_files, read_back, read_back_error,
    require_onerom,
};
use onerom_cli::slot::{
    SlotSpec, check_confirmations, check_slot_chip_types, parse_slots, slot_to_chip_set_config,
};
use onerom_cli::update::{SlotImage, build_slot, inline_slots, program, read_device, rebuild};
use onerom_cli::usb::{FLASH_BASE, RebootArgs, enumerate_devices, flash_program, flash_read};
use onerom_cli::{Error, Options};
use onerom_config::chip::ChipType;
use onerom_config::fw::FirmwareVersion;
use onerom_config::hw::Board;
use onerom_config::mcu::{Rp235xChipId, Variant};
use onerom_fw_parser::ParsedDevice;
use onerom_gen::{ChipSetConfig, Config, MIN_BOOT_SLOT_VERSION};
use onerom_metadata::{
    BOOT_SLOT_OVERRIDE_NOT_SET, FlashRegions, ONEROM_METADATA_HEADER_BOOT_SLOT_OVERRIDE_OFFSET,
    metadata_generation_for,
};

use crate::args::update::{
    CloneArgs, UpdateAddSlotArgs, UpdateBootSlotArgs, UpdateCommitArgs, UpdateFirmwareArgs,
    UpdatePluginArgs, UpdateSlotArgs,
};
use crate::firmware::{acquire_firmware, confirm_slot_overrides, plugin_error};
use crate::program::{plan_lines, reboot_and_rescan, reboot_to_stopped, restart};
use crate::utils::{check_device, resolve_board};

pub(crate) use onerom_cli::update::{Command, check_recovered, reused_firmware};

pub async fn cmd_firmware(options: &mut Options, args: &UpdateFirmwareArgs) -> Result<(), Error> {
    check_device(options, args, false)?;
    let read_back = read_device(
        options.device.as_ref().ok_or(Error::NoDevice)?,
        args.rebuild.force,
    )
    .await?;
    let firmware = firmware(options, &args.base_firmware, &args.version, read_back.board).await?;
    let version = firmware.1;
    let (config, provided) =
        firmware_config(&read_back, &args.plugin, &version, &onerom_cli::CliFetch).await?;
    rebuild(
        options,
        Command::Update,
        &read_back,
        config,
        read_back.board,
        firmware,
        args.rebuild.force,
        reporter(options.verbose),
    )
    .await
    .map_err(|e| firmware_error(e, &read_back, version, &provided))
}

/// Converts a build error to the one `update firmware` displays. `provided` is the
/// types of the plugins from `--plugin`.
#[allow(clippy::wildcard_enum_match_arm)]
fn firmware_error(
    error: Error,
    read_back: &ReadBack,
    version: FirmwareVersion,
    provided: &[PluginType],
) -> Error {
    match error {
        Error::SlotDoesNotFit { slot, .. } => Error::RomSlotDoesNotFit {
            slot,
            installed: read_back.version,
            version,
        },
        Error::Build(onerom_fw::Error::Build {
            error: error @ onerom_gen::Error::PluginForOtherFirmware { plugin_type, .. },
        }) if plugin_type_of(plugin_type).is_some_and(|t| !provided.contains(&t)) => {
            Error::InstalledPluginForOtherFirmware(onerom_fw::Error::build(error))
        }
        error => error,
    }
}

pub async fn cmd_slot(options: &mut Options, args: &UpdateSlotArgs) -> Result<(), Error> {
    check_device(options, args, false)?;
    let verbose = options.verbose;
    let rebuilt = build_slot(
        options,
        args.slot,
        args.chip,
        SlotImage::File(&args.image),
        args.transform.as_deref().unwrap_or_default(),
        args.size_handling.clone(),
        args.rebuild.force,
        |own| {
            if let Some(check) = own {
                print(slot_byte_order_message(check, verbose));
            }
        },
    )
    .await?;
    program(options, rebuilt).await
}

/// The byte-order message for the image `update slot` supplies. It refers to
/// `--transform` where `onerom program` refers to the `transform=` slot key.
fn slot_byte_order_message(check: &SlotCheck, verbose: bool) -> Option<Message> {
    let name = &check.name;
    let warn = |text: String| {
        Some(Message {
            text,
            warning: true,
        })
    };
    match (check.intent, check.finding) {
        (Intent::ServeAsIs | Intent::ServeSwapped, Finding::Unidentified) => {
            verbose.then(|| Message {
                text: format!(
                    "Unable to tell which way around the byte pairs are in {name}.  If the slot\n  \
                     does not work, try --transform swap_bytes."
                ),
                warning: false,
            })
        }
        (Intent::ServeAsIs, Finding::Wrong(saw)) => warn(format!(
            "Warning: {name} starts with {saw}, high byte of each pair first.\n  \
             One ROM needs the low byte of each pair first.  Add --transform swap_bytes."
        )),
        (Intent::ServeSwapped, Finding::Wrong(saw)) => warn(format!(
            "Warning: {name} starts with {saw} and was already the way One\n  \
             ROM needs it.  --transform swap_bytes has swapped it the wrong way round.\n  \
             Remove --transform swap_bytes."
        )),
        (intent, finding) => finding_message(name, intent, finding, verbose),
    }
}

pub async fn cmd_add_slot(options: &mut Options, args: &UpdateAddSlotArgs) -> Result<(), Error> {
    check_device(options, args, false)?;
    let read_back = read_device(
        options.device.as_ref().ok_or(Error::NoDevice)?,
        args.rebuild.force,
    )
    .await?;
    let slots = parse_slots(&args.slot, &read_back.board)?;
    check_slot_chip_types(&slots, &read_back.board, &read_back.version)?;
    confirm_slot_overrides(options, &check_confirmations(&slots)).await?;
    let config = add_slots(&read_back, &slots)?;
    rebuild(
        options,
        Command::Update,
        &read_back,
        config,
        read_back.board,
        reused_firmware(&read_back),
        args.rebuild.force,
        reporter(options.verbose),
    )
    .await
}

pub async fn cmd_plugin(options: &mut Options, args: &UpdatePluginArgs) -> Result<(), Error> {
    check_device(options, args, false)?;
    let read_back = read_device(
        options.device.as_ref().ok_or(Error::NoDevice)?,
        args.rebuild.force,
    )
    .await?;
    let config = plugin_config(
        &read_back,
        &args.plugin,
        &read_back.version,
        &onerom_cli::CliFetch,
    )
    .await?;
    rebuild(
        options,
        Command::Update,
        &read_back,
        config,
        read_back.board,
        reused_firmware(&read_back),
        args.rebuild.force,
        reporter(options.verbose),
    )
    .await
}

pub async fn cmd_boot_slot(options: &mut Options, args: &UpdateBootSlotArgs) -> Result<(), Error> {
    check_device(options, args, false)?;
    let device = options.device.as_ref().ok_or(Error::NoDevice)?;
    let parsed = require_onerom(device).await?;
    let boot_slot = boot_slot_value(parsed, args.slot)?;
    let metadata = metadata_address(parsed)?;

    let stopped = reboot_to_stopped(options, &[DeviceState::Running, DeviceState::Limp]).await?;
    let device = options.device.as_ref().ok_or(Error::NoDevice)?;
    let sector = match flash_read(device, metadata, SECTOR_SIZE).await {
        Ok(sector) => with_boot_slot(&sector, boot_slot),
        Err(e) => return restart(options, stopped, Err(e)).await,
    };
    let plan = FlashPlan::sector(metadata, &sector);
    println!("Programming device - DO NOT DISCONNECT");
    if options.verbose {
        for line in plan_lines(&plan) {
            println!("{line}");
        }
    }
    flash_program(device, &plan).await?;
    reboot_and_rescan(options, &RebootArgs::running(false, false)).await?;
    println!("{}", boot_slot_line(args.slot));
    Ok(())
}

/// The line `update boot-slot` displays once the boot slot is `slot`.
pub(crate) fn boot_slot_line(slot: Option<u8>) -> String {
    match slot {
        Some(slot) => format!("Boot slot set to {slot}"),
        None => "Boot slot cleared".to_string(),
    }
}

fn metadata_address(parsed: &ParsedDevice) -> Result<u32, Error> {
    let version = parsed
        .version()
        .ok_or_else(|| device_read_back_error::<String>(ReadBackError::FlashNotOneRom))?;
    Ok(FLASH_BASE + FlashRegions::new(version).metadata.start)
}

/// The metadata value for ROM slot `slot` of `parsed`, numbered from 0 without
/// plugins. Without `slot`, the value for no boot slot.
pub(crate) fn boot_slot_value(parsed: &ParsedDevice, slot: Option<u8>) -> Result<u8, Error> {
    let read_back_error = device_read_back_error::<String>;
    let version = parsed
        .version()
        .ok_or_else(|| read_back_error(ReadBackError::FlashNotOneRom))?;
    if version < MIN_BOOT_SLOT_VERSION {
        return Err(Error::FirmwareTooOldFor {
            feature: "a boot slot".to_string(),
            version,
            minimum: MIN_BOOT_SLOT_VERSION,
        });
    }
    let generation = parsed
        .as_schema()
        .and_then(|onerom| onerom.metadata())
        .map(|metadata| metadata.version);
    if generation < metadata_generation_for(MIN_BOOT_SLOT_VERSION) {
        return Err(read_back_error(ReadBackError::Unparsed));
    }
    let Some(slot) = slot else {
        return Ok(BOOT_SLOT_OVERRIDE_NOT_SET);
    };
    let rom_slots: Vec<usize> = parsed
        .slots()
        .filter(|view| view.user_index.is_some())
        .map(|view| view.slot_index)
        .collect();
    rom_slots
        .get(usize::from(slot))
        .and_then(|&index| u8::try_from(index).ok())
        .ok_or(Error::NoSlot {
            slot: slot.into(),
            slots: rom_slots.len(),
        })
}

/// `sector`, the metadata's first, with its boot slot set to `boot_slot`.
pub(crate) fn with_boot_slot(sector: &[u8], boot_slot: u8) -> [u8; SECTOR_SIZE as usize] {
    let mut sector: [u8; SECTOR_SIZE as usize] = sector
        .try_into()
        .expect("flash_read returns the length it's passed");
    sector[ONEROM_METADATA_HEADER_BOOT_SLOT_OVERRIDE_OFFSET] = boot_slot;
    sector
}

pub async fn cmd_commit(options: &Options, args: &UpdateCommitArgs) -> Result<(), Error> {
    check_device(options, args, true)?;
    let _device = options.device.as_ref().unwrap();
    Err(Error::Unimplemented("update commit".to_string()))
}

pub async fn cmd_clone(options: &mut Options, args: &CloneArgs) -> Result<(), Error> {
    let connected = async || {
        enumerate_devices(options)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|device| device.serial)
            .collect()
    };
    let (read_back, source_chip_id) = read_source(options, &args.from, connected).await?;
    check_recovered(&read_back, Command::Clone, args.rebuild.force)?;

    let target = select_device(Some(&args.to), options).await?;
    if source_chip_id.is_some() && source_chip_id == target.chip_id {
        return Err(Error::CloneOntoItself);
    }
    check_clone_destination(&target, args.rebuild.force).await?;
    let config = clone_config(&read_back, target.onerom());
    options.device = Some(target);
    let board_arg = args.board.map(|board| board.name().to_string());
    let board = resolve_board(options, &board_arg)?.ok_or(Error::NoDevice)?;
    rebuild(
        options,
        Command::Clone,
        &read_back,
        config,
        board,
        reused_firmware(&read_back),
        args.rebuild.force,
        reporter(options.verbose),
    )
    .await
}

/// Whether `clone --from` value `from` is a serial number rather than a file.
/// `connected` returns the connected One ROMs' serial numbers.
pub(crate) async fn is_serial(from: &str, connected: impl AsyncFnOnce() -> Vec<String>) -> bool {
    if std::path::Path::new(from).exists() {
        return false;
    }
    let chip_id = from.len() == 16 && from.chars().all(|c| c.is_ascii_hexdigit());
    if chip_id || from.contains(['*', '?']) {
        return true;
    }
    connected()
        .await
        .iter()
        .any(|serial| matches_serial(Some(serial), from))
}

/// Reads back `clone --from` value `from`, a One ROM's serial number or a
/// firmware file. Returns the read-back and, for a One ROM, its chip ID.
pub(crate) async fn read_source(
    options: &Options,
    from: &str,
    connected: impl AsyncFnOnce() -> Vec<String>,
) -> Result<(ReadBack, Option<Rp235xChipId>), Error> {
    if is_serial(from, connected).await {
        let device = select_device(Some(from), options).await?;
        let read_back = read_back(&device).await.map_err(source_error)?;
        Ok((read_back, device.chip_id))
    } else {
        let image = std::fs::read(from).map_err(|e| Error::io(from, e))?;
        let read_back = onerom_app::read_back_file(&image)
            .await
            .map_err(|e| read_back_error(from, e))?;
        Ok((read_back, None))
    }
}

/// `error`, from reading `clone`'s source One ROM back, with the source as
/// its subject.
#[allow(clippy::wildcard_enum_match_arm)]
pub(crate) fn source_error(error: Error) -> Error {
    match error {
        Error::FirmwareTooNew { version, .. } => Error::FirmwareTooNew {
            what: Command::Clone.source().to_string(),
            version,
        },
        error => error,
    }
}

/// [`inline_slots`]'s config with `slots` added after the last ROM slot.
pub(crate) fn add_slots(read_back: &ReadBack, slots: &[SlotSpec]) -> Result<Config, Error> {
    if slots
        .iter()
        .any(|slot| slot.chip_type.resolved().is_plugin())
    {
        return Err(Error::InvalidArgument(
            "--slot".to_string(),
            "A plugin can't be added as a ROM slot. Use 'onerom update plugin'.".to_string(),
        ));
    }
    let mut config = inline_slots(read_back);
    config
        .chip_sets
        .extend(slots.iter().map(slot_to_chip_set_config));
    Ok(config)
}

/// Puts `plugin` in `config`, replacing any plugin of the same type.
pub(crate) fn place_plugin(config: &mut Config, plugin: &ResolvedPlugin) -> Result<(), Error> {
    let chip_set = plugin.to_chip_set_config()?;
    let slot = plugin.plugin_type.slot_index();
    if config
        .chip_sets
        .get(slot)
        .is_some_and(|set| set_plugin_type(set) == Some(plugin.plugin_type))
    {
        config.chip_sets[slot] = chip_set;
    } else {
        config.insert_chip_set(slot.min(plugin_count(config)), chip_set);
    }
    let types: Vec<_> = config
        .chip_sets
        .iter()
        .filter_map(set_plugin_type)
        .collect();
    validate_resolved_plugin_types(&types)?;
    Ok(())
}

/// Resolves a `--plugin` value for firmware `fw`.
async fn resolve_spec<F: LocalFetch<Error = onerom_fw::Error>>(
    spec: &str,
    fw: &FirmwareVersion,
    fetch: &F,
) -> Result<ResolvedPlugin, Error> {
    let spec = parse_plugin(spec)?;
    resolve_plugin(&spec, fw, fetch)
        .await
        .map_err(|e| plugin_error(std::slice::from_ref(&spec), e))
}

/// Resolves `spec` for firmware `fw` and adds the plugin to `config`.
pub(crate) async fn add_plugin<F: LocalFetch<Error = onerom_fw::Error>>(
    config: &mut Config,
    spec: &str,
    fw: &FirmwareVersion,
    fetch: &F,
) -> Result<(), Error> {
    let plugin = resolve_spec(spec, fw, fetch).await?;
    place_plugin(config, &plugin)
}

/// The config `update firmware` builds, with the plugins in `specs` added or
/// replaced. Also returns the types of those plugins.
pub(crate) async fn firmware_config<F: LocalFetch<Error = onerom_fw::Error>>(
    read_back: &ReadBack,
    specs: &[String],
    fw: &FirmwareVersion,
    fetch: &F,
) -> Result<(Config, Vec<PluginType>), Error> {
    let mut plugins = Vec::with_capacity(specs.len());
    for spec in specs {
        plugins.push(resolve_spec(spec, fw, fetch).await?);
    }
    // System plugin first, as a user plugin requires one
    plugins.sort_by_key(|plugin| plugin.plugin_type.slot_index());
    if let Some(pair) = plugins
        .windows(2)
        .find(|pair| pair[0].plugin_type == pair[1].plugin_type)
    {
        return Err(Error::DuplicatePlugin(pair[0].plugin_type));
    }
    let mut config = inline_files(read_back);
    for plugin in &plugins {
        place_plugin(&mut config, plugin)?;
    }
    let types = plugins.iter().map(|plugin| plugin.plugin_type).collect();
    Ok((config, types))
}

/// [`inline_slots`]'s config with the plugin `spec` identifies added.
pub(crate) async fn plugin_config<F: LocalFetch<Error = onerom_fw::Error>>(
    read_back: &ReadBack,
    spec: &str,
    fw: &FirmwareVersion,
    fetch: &F,
) -> Result<Config, Error> {
    let mut config = inline_slots(read_back);
    add_plugin(&mut config, spec, fw, fetch).await?;
    Ok(config)
}

/// [`inline_slots`]'s config with the instance name and USB serial override
/// of the One ROM `target` was parsed from.
pub(crate) fn clone_config(read_back: &ReadBack, target: Option<&ParsedDevice>) -> Config {
    let fw = target
        .and_then(|onerom| onerom.as_schema())
        .and_then(|onerom| onerom.metadata())
        .map(|metadata| &metadata.fw);
    let mut config = inline_slots(read_back);
    config.instance_name = fw.and_then(|fw| fw.name.clone());
    config.serial_override = fw.and_then(|fw| fw.serial_number.clone());
    config
}

fn set_plugin_type(set: &ChipSetConfig) -> Option<PluginType> {
    plugin_type_of(set.chips.first()?.chip_type.resolved())
}

fn plugin_type_of(chip_type: ChipType) -> Option<PluginType> {
    if chip_type == ChipType::SystemPlugin {
        Some(PluginType::System)
    } else if chip_type == ChipType::UserPlugin {
        Some(PluginType::User)
    } else {
        None
    }
}

fn plugin_count(config: &Config) -> usize {
    config
        .chip_sets
        .iter()
        .take_while(|set| set_plugin_type(set).is_some())
        .count()
}

/// The base firmware for `board` and its version.
async fn firmware(
    options: &Options,
    base_firmware: &Option<String>,
    version: &Option<String>,
    board: Board,
) -> Result<(Vec<u8>, FirmwareVersion), Error> {
    let (firmware, version, _) =
        acquire_firmware(options, base_firmware, version, &board, &Variant::RP2350).await?;
    Ok((firmware, version))
}

/// The error `rebuild` returns for `config`.
#[cfg(test)]
pub(crate) async fn build_failure(
    command: Command,
    config: &Config,
    version: FirmwareVersion,
    board: Board,
) -> Error {
    build_with(command, config, version, board, &onerom_cli::CliFetch)
        .await
        .err()
        .unwrap()
}

/// The error from `update firmware`.
#[cfg(test)]
pub(crate) async fn firmware_failure(
    read_back: &ReadBack,
    specs: &[String],
    version: FirmwareVersion,
) -> Error {
    let (config, provided) = firmware_config(read_back, specs, &version, &onerom_cli::CliFetch)
        .await
        .unwrap();
    let error = build_failure(Command::Update, &config, version, read_back.board).await;
    firmware_error(error, read_back, version, &provided)
}

/// Builds `config` as `rebuild` does.
#[cfg(test)]
pub(crate) async fn build_with<F: LocalFetch<Error = onerom_fw::Error>>(
    command: Command,
    config: &Config,
    version: FirmwareVersion,
    board: Board,
    fetch: &F,
) -> Result<
    (
        onerom_config::fw::FirmwareProperties,
        Vec<u8>,
        Vec<u8>,
        String,
    ),
    Error,
> {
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
    let json = onerom_cli::update::config_json(config).unwrap();
    crate::firmware::build_rom_image(
        &options,
        &json,
        version,
        board,
        Variant::RP2350,
        onerom_app::BoardSize::M,
        false,
        fetch,
        |_| Ok(()),
        onerom_cli::byte_order::reporter(false),
    )
    .await
    .map_err(|e| onerom_cli::update::build_error(command, board, e))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use onerom_app::{BoardSize, RecoveryProblem, read_back_file};
    use onerom_cli::LogLevel;
    use onerom_cli::image::parse_firmware;
    use onerom_cli::plugin::{PluginNote, PluginVersion, ResolvedSource, check_config_plugins};
    use onerom_config::fw::{FirmwareProperties, ServeAlg};
    use onerom_config::mcu::Family;
    use onerom_gen::{Builder, FileData, INLINE_BASE64, SizeHandling, Transform};

    use super::*;
    use crate::args::save::SaveArgs;
    use crate::firmware::build_rom_image;
    use crate::save::save;
    use crate::test_board::{
        Files, HOST_CONTROL_URL, IMAGE_2364, NoFetch, USB_URL, base_firmware, base_firmware_patch,
        config_2364, holds, holds_in_order, image_2364, image_2364_sets, image_2364_version,
        image_file, image_with_plugins, image_with_plugins_version, image_with_usb, inline_plugin,
        inline_plugin_of, plugin_catalogue, published_plugin, published_plugin_for, slot_range,
        stub_plugin,
    };
    use onerom_app::{assemble_image, published_plugins};
    #[cfg(feature = "airfrog")]
    use onerom_cli::update::build;
    use onerom_cli::update::{
        boot_slot, build_image, config_json, firmware_change, plugin_changes, replace_rom,
        served_slot,
    };

    const VERSION: FirmwareVersion = FirmwareVersion::new(0, 8, 0, 0);

    /// Firmware before and after the flash layout and plugin API version changed
    const VERSIONS: [FirmwareVersion; 2] = [
        FirmwareVersion::new(0, 8, 2, 0),
        FirmwareVersion::new(0, 9, 0, 0),
    ];

    fn options() -> Options {
        Options {
            verbose: false,
            log_level: LogLevel::Warn,
            yes: false,
            unrecognised: false,
            device: None,
            vid_pid: Vec::new(),
            #[cfg(feature = "airfrog")]
            airfrog: None,
        }
    }

    async fn read_back() -> ReadBack {
        let image = image_2364_sets(Board::Fire24F, &["single", "single", "banked"], &[]).await;
        read_back_file(&image).await.unwrap()
    }

    /// The bytes of chip `chip` of ROM slot `slot`.
    fn rom(read_back: &ReadBack, slot: usize, chip: usize) -> &[u8] {
        let file = read_back
            .files
            .iter()
            .find(|file| file.slot == Some(slot) && file.chip == chip)
            .unwrap();
        &file.data
    }

    /// The read-back of the image `rebuild` builds from `config` for a
    /// fire-24-f.
    async fn rebuilt(config: Config) -> ReadBack {
        read_back_file(&rebuilt_image(config).await).await.unwrap()
    }

    /// The image `rebuild` builds from `config` for a fire-24-f.
    async fn rebuilt_image(config: Config) -> Vec<u8> {
        let json = config_json(&config).unwrap();
        let (props, metadata, roms, _) = build_rom_image(
            &options(),
            &json,
            VERSION,
            Board::Fire24F,
            Variant::RP2350,
            BoardSize::M,
            false,
            &NoFetch,
            |_| Ok(()),
            onerom_cli::byte_order::reporter(false),
        )
        .await
        .unwrap();
        assemble_image(&props, base_firmware(8), metadata, roms)
            .await
            .unwrap()
            .image
    }

    async fn standby_read_back() -> ReadBack {
        let mut read_back = read_back().await;
        read_back.config.chip_sets[0].firmware_overrides =
            serde_json::from_str(r#"{ "fire": { "standby": true } }"#).unwrap();
        read_back
    }

    #[tokio::test]
    async fn a_rom_slot_that_doesnt_fit_the_new_firmware_is_numbered_without_plugins() {
        let [v0_8_2, v0_9_0] = VERSIONS;
        let v0_7_3 = FirmwareVersion::new(0, 7, 3, 0);
        let fire_24_a = async |sets: usize| {
            image_2364_version(v0_8_2, Board::Fire24A, &vec!["single"; sets], &[]).await
        };
        // v0.7.3 only supports M, which holds three 27C400s.
        let l_fire_40_a = image_file(BoardSize::L, 4).await;
        for (image, plugin, version, expected, less) in [
            (fire_24_a(31).await, false, v0_9_0, 30, Some("64KB")),
            (fire_24_a(30).await, true, v0_9_0, 29, Some("64KB")),
            (l_fire_40_a.clone(), false, v0_7_3, 3, None),
            (l_fire_40_a, true, v0_7_3, 3, None),
        ] {
            let mut read_back = read_back_file(&image).await.unwrap();
            if plugin {
                read_back.config.insert_chip_set(0, inline_plugin(version));
            }
            let installed = read_back.version;
            let e = firmware_failure(&read_back, &[], version).await;
            assert!(
                matches!(
                    e,
                    Error::RomSlotDoesNotFit { slot, installed: from, version: to }
                        if (slot, from, to) == (expected, installed, version)
                ),
                "{e:?}"
            );
            let text = e.to_string();
            assert!(holds(&text, &[&expected.to_string()]), "{text}");
            match less {
                Some(less) => {
                    let values = [&version.to_string(), less, &installed.to_string()];
                    assert!(holds_in_order(&text, &values), "{text}");
                }
                None => assert!(!holds(&text, &[&installed.to_string()]), "{text}"),
            }
        }
    }

    #[tokio::test]
    async fn an_error_other_than_a_slot_that_doesnt_fit_is_unchanged() {
        let read_back = standby_read_back().await;
        let version = FirmwareVersion::new(0, 7, 3, 0);
        let e = firmware_failure(&read_back, &[], version).await;
        assert!(matches!(e, Error::FirmwareTooOldFor { .. }), "{e:?}");
    }

    #[tokio::test]
    async fn a_setting_older_firmware_doesnt_support_is_named() {
        let config = inline_files(&standby_read_back().await);
        let old = FirmwareVersion::new(0, 7, 3, 0);
        let e = build_failure(Command::Update, &config, old, Board::Fire24F).await;
        assert!(
            matches!(
                &e,
                Error::FirmwareTooOldFor { feature, version, minimum }
                    if feature == "standby" && *version == old && *minimum == VERSION
            ),
            "{e:?}"
        );
    }

    /// An image smaller than the chip it replaces fails with its size and the
    /// chip's.
    #[tokio::test]
    async fn an_undersized_image_fails_with_its_size() {
        let dir = tempfile::tempdir().unwrap();
        let kernal = dir.path().join("kernal.bin");
        std::fs::write(&kernal, [0xa5; IMAGE_2364 / 2]).unwrap();
        let kernal = kernal.to_string_lossy();
        let config = replace_rom(
            &read_back().await,
            1,
            None,
            SlotImage::File(&kernal),
            &[],
            SizeHandling::None,
        )
        .unwrap();

        let e = build_failure(Command::Update, &config, VERSION, Board::Fire24F).await;
        assert!(
            matches!(
                &e,
                Error::ImageTooSmall { file, chip_type, expected, actual }
                    if *file == kernal && chip_type == "2364" && *expected == IMAGE_2364 && *actual == IMAGE_2364 / 2
            ),
            "{e:?}"
        );
    }

    /// A fire-32-b doesn't support a 2364. A clone onto one fails identifying
    /// the first slot.
    #[tokio::test]
    async fn a_slot_the_destination_doesnt_support_is_named() {
        let config = inline_files(&read_back().await);
        let e = build_failure(Command::Clone, &config, VERSION, Board::Fire32B).await;
        assert!(
            matches!(
                &e,
                Error::DestinationUnsupported { board, slot: 0, chip_type, reason: None }
                    if board == "fire-32-b" && chip_type == "2364"
            ),
            "{e:?}"
        );
    }

    /// An existing path is a file. A chip ID, a pattern or a connected One
    /// ROM's serial number is a serial number. Anything else is a file.
    #[tokio::test]
    async fn a_source_is_a_file_or_a_serial_number() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("E126C9F97C10ADAC");
        std::fs::write(&existing, "").unwrap();
        let existing = existing.to_string_lossy().into_owned();
        let connected = || async || vec!["ACME0001".to_string()];
        for (from, serial) in [
            (existing.as_str(), false),
            ("E126C9F97C10ADAC", true),
            ("e126c9f97c10adac", true),
            ("E126*", true),
            ("ACME000?", true),
            ("acme0001", true),
            ("nofile.bin", false),
            ("ACME0002", false),
            ("E126C9F97C10ADA", false),
        ] {
            assert_eq!(is_serial(from, connected()).await, serial, "{from}");
        }
    }

    /// A source file that doesn't exist fails with the input/output error, and
    /// one with newer firmware than this build supports fails with its name
    /// and version.
    #[tokio::test]
    async fn a_source_file_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let nofile = dir.path().join("nofile.bin").to_string_lossy().into_owned();
        let e = read_source(&options(), &nofile, async || Vec::new())
            .await
            .unwrap_err();
        assert!(
            matches!(&e, Error::Io(text) if text.starts_with(&nofile)),
            "{e:?}"
        );

        let new = dir.path().join("new.bin");
        std::fs::write(&new, base_firmware(10)).unwrap();
        let new = new.to_string_lossy().into_owned();
        let e = read_source(&options(), &new, async || Vec::new())
            .await
            .unwrap_err();
        let newer = FirmwareVersion::new(0, 10, 0, 0);
        assert!(
            matches!(&e, Error::FirmwareTooNew { what, version } if *what == new && *version == newer),
            "{e:?}"
        );
    }

    /// A clone's source with firmware newer than this build supports is the
    /// subject of the error.
    #[test]
    fn a_newer_source_is_the_subject() {
        let version = FirmwareVersion::new(0, 8, 2, 0);
        let e = source_error(Error::FirmwareTooNew {
            what: "The One ROM".to_string(),
            version,
        });
        assert!(
            matches!(&e, Error::FirmwareTooNew { what, version: v } if what == "The source" && *v == version),
            "{e:?}"
        );
        let e = source_error(Error::NoDevice);
        assert!(matches!(e, Error::NoDevice), "{e:?}");
    }

    /// A setting that isn't recognised fails, identifying the setting. With
    /// `--force` it doesn't.
    #[tokio::test]
    async fn a_setting_that_isnt_recognised_fails() {
        let read_back = read_back().await;
        assert!(check_recovered(&read_back, Command::Update, false).is_ok());
        for (problem, shown) in [
            (RecoveryProblem::ChipSelect { set: 2 }, "Slot 2"),
            (
                RecoveryProblem::Newer {
                    set: Some(2),
                    name: None,
                },
                "slot 2",
            ),
            (
                RecoveryProblem::Newer {
                    set: None,
                    name: Some("data_slew"),
                },
                "data_slew",
            ),
        ] {
            let mut read_back = read_back.clone();
            read_back
                .problems
                .extend([RecoveryProblem::NewerMetadata, problem]);
            let e = check_recovered(&read_back, Command::Update, false).unwrap_err();
            assert!(
                matches!(&e, Error::NotRecognised(text) | Error::NewerSetting(text) if text.contains(shown)),
                "{e:?}"
            );
            assert!(check_recovered(&read_back, Command::Update, true).is_ok());
        }
    }

    /// Metadata newer than this build doesn't fail, as it may not have a
    /// setting a rebuild would lose.
    #[tokio::test]
    async fn newer_metadata_doesnt_fail() {
        let mut read_back = read_back().await;
        read_back.problems.push(RecoveryProblem::NewerMetadata);
        assert!(check_recovered(&read_back, Command::Update, false).is_ok());
    }

    #[tokio::test]
    async fn a_typed_plugin_that_isnt_published_is_reported() {
        let mut config = config_of(&["system", "rom"]);
        let e = add_plugin(&mut config, "user/usb", &VERSION, &Files(Vec::new()))
            .await
            .unwrap_err();
        assert!(
            matches!(
                &e,
                Error::PluginNotPublished { plugin_type: PluginType::User, name } if name == "usb"
            ),
            "{e:?}"
        );
    }

    #[tokio::test]
    async fn a_rom_is_replaced_and_the_others_kept() {
        let read_back = read_back().await;
        let dir = tempfile::tempdir().unwrap();
        let kernal = dir.path().join("kernal.bin");
        std::fs::write(&kernal, [0xa5; IMAGE_2364]).unwrap();
        let kernal = kernal.to_string_lossy();

        let config = replace_rom(
            &read_back,
            1,
            None,
            SlotImage::File(&kernal),
            &[],
            SizeHandling::None,
        )
        .unwrap();
        let after = rebuilt(config).await;

        assert_eq!(rom(&after, 1, 0), [0xa5; IMAGE_2364]);
        for (slot, chip, byte) in [(0, 0, 0), (2, 0, 2), (2, 1, 3)] {
            assert_eq!(rom(&after, slot, chip), [byte; IMAGE_2364], "{slot} {chip}");
        }
        let (old, new) = (
            &read_back.config.chip_sets[1].chips[0],
            &after.config.chip_sets[1].chips[0],
        );
        assert_eq!(new.chip_type.resolved(), old.chip_type.resolved());
        assert_eq!(new.cs1, old.cs1);
        assert_eq!(new.label.as_deref(), Some(&*kernal));
    }

    /// A saved ROM edited and passed back under its saved name replaces its
    /// slot. That name is also a read-back file's name.
    #[tokio::test]
    async fn an_edited_saved_rom_replaces_its_slot() {
        let image = image_2364_sets(Board::Fire24F, &["single", "single", "banked"], &[]).await;
        let dir = tempfile::tempdir().unwrap();
        let firmware = dir.path().join("image.bin");
        std::fs::write(&firmware, &image).unwrap();
        let path = dir.path().join("c64");
        let args = SaveArgs {
            slot: None,
            chip: None,
            output: None,
            path: Some(path.to_string_lossy().into_owned()),
            firmware: Some(firmware.to_string_lossy().into_owned()),
            force: false,
        };
        save(&options(), &args).await.unwrap();
        let read_back = read_back_file(&image).await.unwrap();
        let name = read_back.files[0].name.clone();
        std::fs::write(path.join(&name), [0xa5; IMAGE_2364]).unwrap();

        // `onerom update slot --slot 0 --image <name>` run in c64. The build
        // reads a relative path from the directory it runs in.
        let mut config = replace_rom(
            &read_back,
            0,
            None,
            SlotImage::File(&name),
            &[],
            SizeHandling::None,
        )
        .unwrap();
        for chip in config
            .chip_sets
            .iter_mut()
            .flat_map(|set| set.chips.iter_mut())
        {
            if chip.file == name {
                chip.file = path.join(&name).to_string_lossy().into_owned();
            }
        }
        let after = rebuilt(config).await;

        assert_eq!(rom(&after, 0, 0), [0xa5; IMAGE_2364]);
        assert_eq!(rom(&after, 1, 0), [1; IMAGE_2364]);
    }

    /// A save, an update with an edited saved file and another save write the
    /// same file names and labels.
    #[tokio::test]
    async fn a_saved_rom_keeps_its_name_and_label() {
        let before = read_back().await;
        let names = |read_back: &ReadBack| -> Vec<String> {
            read_back
                .files
                .iter()
                .map(|file| file.name.clone())
                .collect()
        };
        let labels = |read_back: &ReadBack| -> Vec<Option<String>> {
            read_back
                .config
                .chip_sets
                .iter()
                .flat_map(|set| &set.chips)
                .map(|chip| chip.label.clone())
                .collect()
        };
        let dir = tempfile::tempdir().unwrap();
        for (slot, chip, index) in [(1, None, 0), (2, Some(1), 1)] {
            let file = before
                .files
                .iter()
                .find(|file| file.slot == Some(slot.into()) && file.chip == index)
                .unwrap();
            let saved = dir.path().join(&file.name);
            std::fs::write(&saved, [0xa5; IMAGE_2364]).unwrap();

            let config = replace_rom(
                &before,
                slot,
                chip,
                SlotImage::File(&saved.to_string_lossy()),
                &[],
                SizeHandling::None,
            )
            .unwrap();
            let after = rebuilt(config).await;

            assert_eq!(rom(&after, slot.into(), index), [0xa5; IMAGE_2364]);
            assert_eq!(names(&after), names(&before));
            assert_eq!(labels(&after), labels(&before));
        }
    }

    fn parsed(slots: &[String]) -> Vec<SlotSpec> {
        parse_slots(slots, &Board::Fire24F).unwrap()
    }

    #[tokio::test]
    async fn slots_are_added_after_the_others() {
        let mut read_back = read_back().await;
        read_back.config.boot_slot = Some(1);
        let dir = tempfile::tempdir().unwrap();
        let mut specs = Vec::new();
        for (name, byte, settings) in [("basic.bin", 0xa5, ",led=off"), ("char.bin", 0x5a, "")] {
            let file = dir.path().join(name);
            std::fs::write(&file, [byte; IMAGE_2364]).unwrap();
            specs.push(format!(
                "file={},type=2364,cs1=active-high{settings}",
                file.to_string_lossy()
            ));
        }

        let mut config = add_slots(&read_back, &parsed(&specs)).unwrap();
        assert_eq!(config.boot_slot, Some(1));
        config.boot_slot = None;
        let after = rebuilt(config).await;

        for (slot, chip, byte) in [
            (0, 0, 0),
            (1, 0, 1),
            (2, 0, 2),
            (2, 1, 3),
            (3, 0, 0xa5),
            (4, 0, 0x5a),
        ] {
            assert_eq!(rom(&after, slot, chip), [byte; IMAGE_2364], "{slot} {chip}");
        }
        let sets = &after.config.chip_sets;
        assert_eq!(sets.len(), 5);
        for set in &sets[3..] {
            assert_eq!(set.chips[0].cs1, Some(onerom_gen::CsLogic::ActiveHigh));
        }
        let led = |set: &ChipSetConfig| {
            let overrides = set.firmware_overrides.as_ref()?;
            Some(overrides.led.as_ref()?.enabled)
        };
        assert_eq!(led(&sets[3]), Some(false));
        assert_eq!(led(&sets[4]), None);
    }

    #[tokio::test]
    async fn adding_a_slot_keeps_each_plugin_slot() {
        let image = image_with_plugins(&[USB_URL, HOST_CONTROL_URL]).await;
        let read_back = read_back_file(&image).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let basic = dir.path().join("basic.bin");
        std::fs::write(&basic, [0x5a; IMAGE_2364]).unwrap();
        let spec = format!("file={},type=2364,cs1=active-low", basic.to_string_lossy());

        let after = rebuilt_image(add_slots(&read_back, &parsed(&[spec])).unwrap()).await;

        for slot in [0, 1] {
            assert!(same_slot(&image, &after, slot).await, "{slot}");
        }
        let after = read_back_file(&after).await.unwrap();
        assert_eq!(after.plugins, read_back.plugins);
        assert_eq!(rom(&after, 0, 0), rom(&read_back, 0, 0));
        assert_eq!(rom(&after, 1, 0), [0x5a; IMAGE_2364]);
    }

    #[tokio::test]
    async fn a_plugin_isnt_added_as_a_slot() {
        let spec = "file=usb.bin,type=SystemPlugin".to_string();
        let e = add_slots(&read_back().await, &parsed(&[spec])).unwrap_err();
        assert!(
            matches!(&e, Error::InvalidArgument(option, _) if option == "--slot"),
            "{e:?}"
        );
    }

    #[tokio::test]
    async fn a_second_slot_fails_with_turbo_boot() {
        let image = image_2364(1, &[]).await;
        let mut read_back = read_back_file(&image).await.unwrap();
        read_back.config.turbo_boot = true;
        let spec = "file=basic.bin,type=2364,cs1=active-low".to_string();
        let config = add_slots(&read_back, &parsed(&[spec])).unwrap();
        let e = build_failure(Command::Update, &config, VERSION, read_back.board).await;
        assert!(matches!(&e, Error::TurboBootMultiSlot(_)), "{e:?}");
    }

    #[tokio::test]
    async fn a_chip_of_a_slot_holding_several_is_replaced() {
        let read_back = read_back().await;
        let config = replace_rom(
            &read_back,
            2,
            Some(1),
            SlotImage::File("char.bin"),
            &[],
            SizeHandling::None,
        )
        .unwrap();

        let inlined = inline_slots(&read_back);
        let (old, new) = (&inlined.chip_sets[2].chips, &config.chip_sets[2].chips);
        assert_eq!(new[1].file, "char.bin");
        assert_eq!(new[1].label, None);
        assert_eq!(new[0].file, old[0].file);
        assert_eq!(new[0].label, old[0].label);
    }

    #[tokio::test]
    async fn a_slot_or_chip_it_doesnt_have_isnt_replaced() {
        let read_back = read_back().await;
        let error = |slot, chip| {
            replace_rom(
                &read_back,
                slot,
                chip,
                SlotImage::File("a.bin"),
                &[],
                SizeHandling::None,
            )
            .unwrap_err()
        };

        let e = error(3, None);
        assert!(matches!(e, Error::NoSlot { slot: 3, slots: 3 }), "{e:?}");
        let e = error(2, None);
        assert!(
            matches!(e, Error::ChipNeeded { slot: 2, chips: 2 }),
            "{e:?}"
        );
        let e = error(0, Some(1));
        assert!(
            matches!(
                e,
                Error::NoChip {
                    slot: 0,
                    chip: 1,
                    chips: 1
                }
            ),
            "{e:?}"
        );
        let e = error(2, Some(2));
        assert!(
            matches!(
                e,
                Error::NoChip {
                    slot: 2,
                    chip: 2,
                    chips: 2
                }
            ),
            "{e:?}"
        );
    }

    /// A config of a chip set for each of `sets`. `system` and `user` are
    /// plugins from the file of that name and `rom` is a 2364.
    fn config_of(sets: &[&str]) -> Config {
        let sets: Vec<String> = sets
            .iter()
            .map(|&set| {
                let chip = match set {
                    "rom" => {
                        r#"{ "file": "rom.bin", "type": "2364", "cs1": "active_low" }"#.to_string()
                    }
                    plugin => format!(r#"{{ "file": "{plugin}.bin", "type": "{plugin}_plugin" }}"#),
                };
                format!(r#"{{ "type": "single", "chips": [{chip}] }}"#)
            })
            .collect();
        let json = format!(
            r#"{{ "version": 1, "description": "Test", "chip_sets": [{}] }}"#,
            sets.join(", ")
        );
        serde_json::from_str(&json).unwrap()
    }

    /// A plugin of `plugin_type` from the file `file`.
    fn plugin(plugin_type: PluginType, file: &str) -> ResolvedPlugin {
        ResolvedPlugin {
            plugin_type,
            name: file.to_string(),
            version: PluginVersion::new(0, 1, 0, 0),
            size: 1024,
            source: ResolvedSource::File {
                path: file.to_string(),
            },
        }
    }

    /// Each chip set's file.
    fn files(config: &Config) -> Vec<&str> {
        config
            .chip_sets
            .iter()
            .map(|set| set.chips[0].file.as_str())
            .collect()
    }

    #[test]
    fn a_plugin_is_added_ahead_of_the_roms() {
        let mut config = config_of(&["rom", "rom"]);
        place_plugin(&mut config, &plugin(PluginType::System, "usb.bin")).unwrap();
        assert_eq!(files(&config), ["usb.bin", "rom.bin", "rom.bin"]);
        assert_eq!(
            set_plugin_type(&config.chip_sets[0]),
            Some(PluginType::System)
        );

        let mut config = config_of(&["system", "rom"]);
        place_plugin(&mut config, &plugin(PluginType::User, "blink.bin")).unwrap();
        assert_eq!(files(&config), ["system.bin", "blink.bin", "rom.bin"]);
        assert_eq!(
            set_plugin_type(&config.chip_sets[1]),
            Some(PluginType::User)
        );
    }

    /// The config's boot slot is an index that includes plugins.
    #[test]
    fn the_boot_slot_stays_on_its_rom_when_a_plugin_is_added() {
        let mut config = config_of(&["rom", "rom"]);
        config.boot_slot = Some(1);
        place_plugin(&mut config, &plugin(PluginType::System, "usb.bin")).unwrap();
        assert_eq!(config.boot_slot, Some(2));
        place_plugin(&mut config, &plugin(PluginType::User, "blink.bin")).unwrap();
        assert_eq!(config.boot_slot, Some(3));
        place_plugin(&mut config, &plugin(PluginType::System, "usb2.bin")).unwrap();
        assert_eq!(config.boot_slot, Some(3));
    }

    /// `update boot-slot` sets the metadata's index, which includes plugins,
    /// and the image still reads back.
    #[tokio::test]
    async fn the_boot_slot_is_set_in_the_metadata_sector() {
        for version in VERSIONS {
            let sets = ["single"; 3];
            let image = image_2364_version(version, Board::Fire24F, &sets, &[]).await;
            let parsed = parse_firmware(&image).await;
            let at = (metadata_address(&parsed).unwrap() - FLASH_BASE) as usize;
            for (slot, expected) in [(Some(2), Some(2)), (Some(0), Some(0)), (None, None)] {
                let value = boot_slot_value(&parsed, slot).unwrap();
                let mut changed = image.clone();
                let sector = at..at + SECTOR_SIZE as usize;
                let replaced = with_boot_slot(&image[sector.clone()], value);
                changed[sector].copy_from_slice(&replaced);
                let read_back = read_back_file(&changed).await.unwrap();
                assert_eq!(read_back.config.boot_slot, expected, "{version}");
            }
            let e = boot_slot_value(&parsed, Some(3)).unwrap_err();
            assert!(matches!(e, Error::NoSlot { slot: 3, slots: 3 }), "{e:?}");
        }
    }

    /// Plugins come ahead of the ROM slots in the metadata.
    #[tokio::test]
    async fn a_boot_slot_is_numbered_without_plugins() {
        for version in VERSIONS {
            let image = image_with_plugins_version(version, &[USB_URL, HOST_CONTROL_URL]).await;
            let parsed = parse_firmware(&image).await;
            assert_eq!(boot_slot_value(&parsed, Some(0)).unwrap(), 2, "{version}");
            let e = boot_slot_value(&parsed, Some(1)).unwrap_err();
            assert!(matches!(e, Error::NoSlot { slot: 1, slots: 1 }), "{e:?}");
        }
    }

    #[tokio::test]
    async fn a_boot_slot_needs_firmware_that_supports_it() {
        let version = FirmwareVersion::new(0, 8, 1, 0);
        for slot in [Some(0), None] {
            let image = image_2364_version(version, Board::Fire24F, &["single"], &[]).await;
            let e = boot_slot_value(&parse_firmware(&image).await, slot).unwrap_err();
            assert!(
                matches!(&e, Error::FirmwareTooOldFor { minimum, .. } if *minimum == MIN_BOOT_SLOT_VERSION),
                "{e:?}"
            );
        }
    }

    #[test]
    fn a_plugin_replaces_the_plugin_of_its_type() {
        let mut config = config_of(&["system", "user", "rom"]);
        place_plugin(&mut config, &plugin(PluginType::System, "usb.bin")).unwrap();
        assert_eq!(files(&config), ["usb.bin", "user.bin", "rom.bin"]);
        place_plugin(&mut config, &plugin(PluginType::User, "blink.bin")).unwrap();
        assert_eq!(files(&config), ["usb.bin", "blink.bin", "rom.bin"]);
    }

    #[test]
    fn a_user_plugin_requires_a_system_plugin() {
        let mut config = config_of(&["rom"]);
        let e = place_plugin(&mut config, &plugin(PluginType::User, "blink.bin")).unwrap_err();
        assert!(matches!(e, Error::UserPluginWithoutSystem), "{e:?}");
    }

    #[tokio::test]
    async fn a_typed_user_plugin_is_added_after_the_system_plugin() {
        let (url, served) = published_plugin(PluginType::User, "host-control");
        let mut config = config_of(&["system", "rom"]);
        add_plugin(&mut config, "user/host-control", &VERSION, &served)
            .await
            .unwrap();
        assert_eq!(files(&config), ["system.bin", url.as_str(), "rom.bin"]);
    }

    /// `update plugin`'s help example. The plugin's type is read from
    /// `plugins.json`.
    #[tokio::test]
    async fn an_untyped_user_plugin_is_added_after_the_system_plugin() {
        let (url, Files(mut served)) = published_plugin(PluginType::User, "host-control");
        served.push(plugin_catalogue());
        let mut config = config_of(&["system", "rom"]);
        add_plugin(&mut config, "host-control", &VERSION, &Files(served))
            .await
            .unwrap();
        assert_eq!(files(&config), ["system.bin", url.as_str(), "rom.bin"]);
    }

    /// The `--plugin` help's example of a type.
    #[tokio::test]
    async fn a_typed_system_plugin_replaces_the_system_plugin() {
        let (url, served) = published_plugin(PluginType::System, "usb");
        let mut config = config_of(&["system", "user", "rom"]);
        add_plugin(&mut config, "system/usb", &VERSION, &served)
            .await
            .unwrap();
        assert_eq!(files(&config), [url.as_str(), "user.bin", "rom.bin"]);
    }

    /// A fire-24-f image of one 2364 with `name` as its instance name and
    /// `serial` as its USB serial override.
    async fn named_image(name: &str, serial: Option<&str>) -> Vec<u8> {
        let json = config_2364(&["single"], Path::new("rom"), &[]);
        let mut config: Config = serde_json::from_str(&json).unwrap();
        config.instance_name = Some(name.to_string());
        config.serial_override = serial.map(str::to_string);
        let json = serde_json::to_string(&config).unwrap();
        let mut builder = Builder::from_json(VERSION, Family::Rp2350, &json).unwrap();
        builder
            .add_file(FileData::new(0, vec![0; IMAGE_2364]))
            .unwrap();
        let props = FirmwareProperties::new(
            VERSION,
            Board::Fire24F,
            Variant::RP2350,
            ServeAlg::Default,
            false,
        )
        .unwrap();
        let (metadata, roms) = builder.build(props).unwrap();
        assemble_image(&props, base_firmware(8), metadata, roms)
            .await
            .unwrap()
            .image
    }

    #[tokio::test]
    async fn a_copy_keeps_the_targets_name_and_serial() {
        let source = read_back_file(&named_image("Acme 64", Some("ACME0001")).await)
            .await
            .unwrap();
        assert_eq!(source.config.instance_name.as_deref(), Some("Acme 64"));
        assert_eq!(source.config.serial_override.as_deref(), Some("ACME0001"));
        let target = parse_firmware(&named_image("Spare", None).await).await;

        let config = clone_config(&source, Some(&target));
        assert_eq!(config.instance_name.as_deref(), Some("Spare"));
        assert_eq!(config.serial_override, None);
        let mut expected = inline_slots(&source);
        expected.instance_name = Some("Spare".to_string());
        expected.serial_override = None;
        assert_eq!(
            serde_json::to_value(&config).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );

        // Neither base firmware nor a board without firmware has a name or
        // serial.
        let base = parse_firmware(&base_firmware(8)).await;
        for target in [Some(&base), None] {
            let config = clone_config(&source, target);
            assert_eq!(config.instance_name, None);
            assert_eq!(config.serial_override, None);
        }
    }

    #[test]
    fn a_firmware_change_is_reported() {
        let release = |patch| FirmwareVersion::new(0, 8, patch, 0);
        let line = firmware_change(Some(release(1)), release(0)).unwrap();
        assert!(holds_in_order(&line, &["v0.8.1", "v0.8.0"]), "{line}");
        // Nothing where the release stays the same or the One ROM doesn't
        // have firmware.
        assert_eq!(firmware_change(Some(release(0)), release(0)), None);
        let build = FirmwareVersion::new(0, 8, 0, 3);
        assert_eq!(firmware_change(Some(build), release(0)), None);
        assert_eq!(firmware_change(None, release(0)), None);
    }

    #[tokio::test]
    async fn a_plugin_moving_to_another_release_is_reported() {
        let plugins = async |image: Vec<u8>| published_plugins(&parse_firmware(&image).await);
        let old = plugins(image_with_usb("0.3.1").await).await;
        let new = plugins(image_with_usb("0.3.2").await).await;
        let none = plugins(image_2364(1, &[]).await).await;
        assert_eq!(old.len(), 1);

        let lines = plugin_changes(&old, &new);
        assert_eq!(lines.len(), 1);
        assert!(
            holds_in_order(&lines[0], &["usb", "v0.3.1", "v0.3.2"]),
            "{}",
            lines[0]
        );
        // Nothing for a plugin that stays on its release or is added.
        assert!(plugin_changes(&new, &new).is_empty());
        assert!(plugin_changes(&none, &new).is_empty());
    }

    /// Base firmware that fills its region and isn't a release.
    fn unreleased_base_firmware(version: FirmwareVersion) -> Vec<u8> {
        let mut firmware = base_firmware_patch(version.minor(), version.patch());
        let end = firmware.len();
        firmware[end - 0x100..].fill(0xa5);
        firmware
    }

    /// A fire-24-f image of two single 2364 sets built with
    /// [`unreleased_base_firmware`].
    async fn unreleased_image(version: FirmwareVersion) -> Vec<u8> {
        let json = config_2364(&["single", "single"], Path::new("rom"), &[]);
        let mut builder = Builder::from_json(version, Family::Rp2350, &json).unwrap();
        for n in 0..2 {
            builder
                .add_file(FileData::new(n, vec![n as u8; IMAGE_2364]))
                .unwrap();
        }
        let props = FirmwareProperties::new(
            version,
            Board::Fire24F,
            Variant::RP2350,
            ServeAlg::Default,
            false,
        )
        .unwrap();
        let (metadata, roms) = builder.build(props).unwrap();
        assemble_image(&props, unreleased_base_firmware(version), metadata, roms)
            .await
            .unwrap()
            .image
    }

    /// `update slot` builds with the One ROM's own base firmware, which isn't
    /// a release.
    #[tokio::test]
    async fn a_slot_is_updated_with_the_one_roms_base_firmware() {
        for version in VERSIONS {
            slot_is_updated_with_the_base_firmware(version).await;
        }
    }

    async fn slot_is_updated_with_the_base_firmware(version: FirmwareVersion) {
        let image = unreleased_image(version).await;
        let read_back = read_back_file(&image).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let kernal = dir.path().join("kernal.bin");
        std::fs::write(&kernal, [0x5a; IMAGE_2364]).unwrap();
        let config = replace_rom(
            &read_back,
            1,
            None,
            SlotImage::File(&kernal.to_string_lossy()),
            &[],
            SizeHandling::None,
        )
        .unwrap();

        let (checked, _) = build_image(
            &options(),
            Command::Update,
            &config,
            read_back.board,
            reused_firmware(&read_back),
            BoardSize::M,
            false,
            reporter(false),
        )
        .await
        .unwrap();
        assert!(checked.problems.is_empty(), "{:?}", checked.problems);
        assert!(same_firmware(&checked.image, &image, version));
        let after = read_back_file(&checked.image).await.unwrap();
        assert_eq!(rom(&after, 0, 0), [0; IMAGE_2364]);
        assert_eq!(rom(&after, 1, 0), [0x5a; IMAGE_2364]);
    }

    /// `clone` from a file builds with the file's base firmware, onto another
    /// board.
    #[tokio::test]
    async fn a_clone_from_a_file_uses_its_base_firmware() {
        for version in VERSIONS {
            clone_uses_the_files_base_firmware(version).await;
        }
    }

    async fn clone_uses_the_files_base_firmware(version: FirmwareVersion) {
        let image = unreleased_image(version).await;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.bin");
        std::fs::write(&source, &image).unwrap();
        let (read_back, chip_id) =
            read_source(&options(), &source.to_string_lossy(), async || Vec::new())
                .await
                .unwrap();
        assert_eq!(chip_id, None);

        let (checked, _) = build_image(
            &options(),
            Command::Clone,
            &clone_config(&read_back, None),
            Board::Fire24E,
            reused_firmware(&read_back),
            BoardSize::M,
            false,
            reporter(false),
        )
        .await
        .unwrap();
        assert!(checked.problems.is_empty(), "{:?}", checked.problems);
        assert!(same_firmware(&checked.image, &image, version));
        let after = read_back_file(&checked.image).await.unwrap();
        assert_eq!(after.board, Board::Fire24E);
        assert_eq!(rom(&after, 1, 0), [1; IMAGE_2364]);
    }

    fn same_firmware(a: &[u8], b: &[u8], version: FirmwareVersion) -> bool {
        let region = 0..FlashRegions::new(version).firmware.len();
        a[region.clone()] == b[region]
    }

    async fn same_slot(before: &[u8], after: &[u8], slot: usize) -> bool {
        before[slot_range(before, slot).await] == after[slot_range(after, slot).await]
    }

    /// `update slot` leaves each published plugin's slot as read, its stored
    /// data included, without fetching anything. The rebuilt image records the
    /// plugins as the same releases.
    #[tokio::test]
    async fn a_slot_update_keeps_each_plugin_slot() {
        let image = image_with_plugins(&[USB_URL, HOST_CONTROL_URL]).await;
        let read_back = read_back_file(&image).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let kernal = dir.path().join("kernal.bin");
        std::fs::write(&kernal, [0x5a; IMAGE_2364]).unwrap();

        let config = replace_rom(
            &read_back,
            0,
            None,
            SlotImage::File(&kernal.to_string_lossy()),
            &[],
            SizeHandling::None,
        )
        .unwrap();
        let after = rebuilt_image(config).await;

        for slot in [0, 1] {
            assert!(same_slot(&image, &after, slot).await, "{slot}");
        }
        let after = read_back_file(&after).await.unwrap();
        assert_eq!(after.plugins, read_back.plugins);
        assert_eq!(rom(&after, 0, 0), [0x5a; IMAGE_2364]);
    }

    /// `update plugin` replaces one plugin and leaves the other's slot as
    /// read.
    #[tokio::test]
    async fn a_plugin_update_keeps_the_other_plugins_slot() {
        let image = image_with_plugins(&[USB_URL, HOST_CONTROL_URL]).await;
        let read_back = read_back_file(&image).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        for (replaced, kept, plugin_type) in [(0, 1, PluginType::System), (1, 0, PluginType::User)]
        {
            let bin = stub_plugin(plugin_type, VERSION);
            let stub = dir.path().join(format!("{plugin_type}.bin"));
            std::fs::write(&stub, &bin).unwrap();

            let spec = format!("file={}", stub.display());
            let config = plugin_config(&read_back, &spec, &VERSION, &onerom_cli::CliFetch)
                .await
                .unwrap();
            let after = rebuilt_image(config).await;

            assert!(same_slot(&image, &after, kept).await, "{plugin_type}");
            assert!(!same_slot(&image, &after, replaced).await, "{plugin_type}");
            assert!(after[slot_range(&after, replaced).await].starts_with(&bin));
        }
    }

    /// `update firmware` fetches a published plugin from its release for the
    /// new firmware and leaves an unpublished plugin's slot as read.
    #[tokio::test]
    async fn a_firmware_update_takes_a_published_plugin_from_its_release() {
        use base64::Engine;
        use base64::engine::general_purpose::STANDARD as BASE64;

        let image = image_with_plugins(&[USB_URL, "blink.bin"]).await;
        let read_back = read_back_file(&image).await.unwrap();
        for new in VERSIONS {
            let (url, Files(mut served)) = published_plugin_for(PluginType::System, "usb", new);
            served.push(plugin_catalogue());

            let json = config_json(&inline_files(&read_back)).unwrap();
            let mut builder = Builder::from_json(new, Family::Rp2350, &json).unwrap();
            onerom_cli::plugin::resolve_config_plugins(&mut builder, &new, &Files(served))
                .await
                .unwrap();

            let file = |set: usize| builder.config().chip_sets[set].chips[0].file.clone();
            assert_eq!(file(0), url, "{new}");
            let blink = BASE64
                .decode(file(1).strip_prefix("base64:").unwrap())
                .unwrap();
            assert!(blink == image[slot_range(&image, 1).await], "{new}");
        }
    }

    /// Updates a One ROM with the plugins `sources` to v0.9.0. usb has a release
    /// for v0.9.0 and host-control doesn't.
    async fn update_to_0_9_0(sources: &[&str]) -> Result<(), Error> {
        let [old, new] = VERSIONS;
        let image = image_with_plugins_version(old, sources).await;
        let read_back = read_back_file(&image).await.unwrap();
        let (_, Files(mut served)) = published_plugin_for(PluginType::System, "usb", new);
        served.extend(published_plugin(PluginType::User, "host-control").1.0);
        served.push(plugin_catalogue());
        // `cmd_firmware` builds from `inline_files`'s config.
        let config = inline_files(&read_back);
        build_with(
            Command::Update,
            &config,
            new,
            read_back.board,
            &Files(served),
        )
        .await
        .map(|_| ())
    }

    #[tokio::test]
    async fn a_firmware_update_needs_every_plugin_to_support_the_firmware() {
        let e = update_to_0_9_0(&[USB_URL, HOST_CONTROL_URL])
            .await
            .unwrap_err();
        assert!(
            matches!(
                &e,
                Error::PluginIncompatibleNewer { name, from, newest_compatible: None, .. }
                    if name == "host-control" && *from == VERSIONS[1]
            ),
            "{e:?}"
        );

        // An unpublished plugin
        let e = update_to_0_9_0(&["blink.bin"]).await.unwrap_err();
        assert!(
            matches!(
                &e,
                Error::Build(onerom_fw::Error::Build {
                    error: onerom_gen::Error::PluginForOtherFirmware { image_file, .. }
                }) if image_file == "blink.bin"
            ),
            "{e:?}"
        );
    }

    /// Quotes the line as it's all that the error adds.
    #[tokio::test]
    async fn a_one_rom_plugin_for_other_firmware_suggests_plugin() {
        const LINE: &str = "\n  Use --plugin to provide a version built for this firmware.";
        let [old, new] = VERSIONS;
        let dir = tempfile::tempdir().unwrap();
        let failure = async |bin: &[u8], specs: &[String]| {
            let mut read_back = read_back().await;
            read_back
                .config
                .insert_chip_set(0, inline_plugin_of(PluginType::System, bin));
            firmware_failure(&read_back, specs, new).await
        };
        let old_api = stub_plugin(PluginType::System, old);
        let mut later = stub_plugin(PluginType::System, new);
        // Minimum firmware version 0.9.1
        later[24..30].copy_from_slice(&[0, 0, 9, 0, 1, 0]);
        let user = plugin_file(dir.path(), "user.bin", PluginType::User, new).0;

        for (bin, specs) in [
            (&old_api, &[][..]),
            (&later, &[][..]),
            (&old_api, std::slice::from_ref(&user)),
        ] {
            let e = failure(bin, specs).await;
            assert!(
                matches!(e, Error::InstalledPluginForOtherFirmware(_)),
                "{e:?}"
            );
            assert!(e.to_string().ends_with(LINE), "{e}");
        }

        // The plugin from `--plugin` fails
        let mine = plugin_file(dir.path(), "mine.bin", PluginType::System, old).0;
        let e = failure(&old_api, &[mine]).await;
        assert!(!e.to_string().contains(LINE), "{e}");

        // An invalid image
        let mut magic = stub_plugin(PluginType::System, new);
        magic[0] = 0;
        for bin in [&magic[..], &magic[..128]] {
            let e = failure(bin, &[]).await;
            assert!(
                matches!(
                    e,
                    Error::Build(onerom_fw::Error::Build {
                        error: onerom_gen::Error::InvalidPluginImage { .. }
                    })
                ),
                "{e:?}"
            );
        }

        // A published plugin
        let e = update_to_0_9_0(&[USB_URL, HOST_CONTROL_URL])
            .await
            .unwrap_err();
        let e = firmware_error(e, &read_back().await, new, &[]);
        assert!(matches!(e, Error::PluginIncompatibleNewer { .. }), "{e:?}");

        // Other commands don't add the line
        let mut config = inline_files(&read_back().await);
        config.insert_chip_set(0, inline_plugin_of(PluginType::System, &old_api));
        let e = build_failure(Command::Update, &config, new, Board::Fire24F).await;
        assert!(!e.to_string().contains(LINE), "{e}");
    }

    /// Writes a stub plugin for firmware `version` to a file. Returns its
    /// `--plugin` value and contents.
    fn plugin_file(
        dir: &Path,
        name: &str,
        plugin_type: PluginType,
        version: FirmwareVersion,
    ) -> (String, Vec<u8>) {
        let bin = stub_plugin(plugin_type, version);
        let path = dir.join(name);
        std::fs::write(&path, &bin).unwrap();
        (format!("file={}", path.display()), bin)
    }

    /// Builds `config` for a fire-24-f with firmware v0.9.0.
    async fn built_for_0_9_0<F: LocalFetch<Error = onerom_fw::Error>>(
        config: &Config,
        fetch: &F,
    ) -> Vec<u8> {
        use base64::Engine;
        use base64::engine::general_purpose::STANDARD as BASE64;

        let [_, new] = VERSIONS;
        let json = config_json(config).unwrap();
        let mut builder = Builder::from_json(new, Family::Rp2350, &json).unwrap();
        onerom_cli::plugin::resolve_config_plugins(&mut builder, &new, fetch)
            .await
            .unwrap();
        for spec in builder.file_specs() {
            let data = match spec.source.strip_prefix(INLINE_BASE64) {
                Some(data) => BASE64.decode(data).unwrap(),
                None => fetch.fetch(&spec.source).await.unwrap(),
            };
            builder.add_file(FileData::new(spec.id, data)).unwrap();
        }
        let props = FirmwareProperties::new(
            new,
            Board::Fire24F,
            Variant::RP2350,
            ServeAlg::Default,
            false,
        )
        .unwrap();
        let (metadata, roms) = builder.build(props).unwrap();
        assemble_image(&props, base_firmware(9), metadata, roms)
            .await
            .unwrap()
            .image
    }

    #[tokio::test]
    async fn a_plugin_option_replaces_the_one_of_its_type() {
        let [old, new] = VERSIONS;
        let image = image_with_plugins_version(old, &[USB_URL, "blink.bin"]).await;
        let read_back = read_back_file(&image).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (spec, mine) = plugin_file(dir.path(), "mine.bin", PluginType::User, new);
        let (url, Files(mut served)) = published_plugin_for(PluginType::System, "usb", new);
        let usb = served.iter().find(|(at, _)| *at == url).unwrap().1.clone();
        served.push(plugin_catalogue());
        served.push((spec["file=".len()..].to_string(), mine.clone()));
        let served = Files(served);

        let (config, _) = firmware_config(&read_back, &[spec], &new, &served)
            .await
            .unwrap();
        assert_eq!(plugin_count(&config), 2);
        let after = built_for_0_9_0(&config, &served).await;

        for (slot, bin) in [(0, usb), (1, mine)] {
            assert!(
                after[slot_range(&after, slot).await].starts_with(&bin),
                "{slot}"
            );
        }
        let after = read_back_file(&after).await.unwrap();
        assert_eq!(rom(&after, 0, 0), rom(&read_back, 0, 0));
    }

    #[tokio::test]
    async fn a_firmware_update_adds_both_plugins_and_keeps_the_rom_slots() {
        let [old, new] = VERSIONS;
        let sets = ["single", "single", "banked"];
        let image = image_2364_version(old, Board::Fire24F, &sets, &[]).await;
        let mut read_back = read_back_file(&image).await.unwrap();
        // The second ROM slot
        read_back.config.boot_slot = Some(1);
        let dir = tempfile::tempdir().unwrap();
        let (system, system_bin) = plugin_file(dir.path(), "system.bin", PluginType::System, new);
        let (user, user_bin) = plugin_file(dir.path(), "user.bin", PluginType::User, new);

        for specs in [[system.clone(), user.clone()], [user, system]] {
            let (config, _) = firmware_config(&read_back, &specs, &new, &onerom_cli::CliFetch)
                .await
                .unwrap();
            let after = built_for_0_9_0(&config, &onerom_cli::CliFetch).await;

            for (slot, bin) in [(0, &system_bin), (1, &user_bin)] {
                assert!(
                    after[slot_range(&after, slot).await].starts_with(bin),
                    "{slot}"
                );
            }
            let after = read_back_file(&after).await.unwrap();
            for (slot, chip) in [(0, 0), (1, 0), (2, 0), (2, 1)] {
                assert_eq!(rom(&after, slot, chip), rom(&read_back, slot, chip));
            }
            // Includes the two plugins
            assert_eq!(after.config.boot_slot, Some(3));
        }
    }

    #[tokio::test]
    async fn a_firmware_update_takes_one_plugin_of_each_type() {
        let [_, new] = VERSIONS;
        let read_back = read_back().await;
        let dir = tempfile::tempdir().unwrap();
        for plugin_type in [PluginType::System, PluginType::User] {
            let specs =
                ["a.bin", "b.bin"].map(|name| plugin_file(dir.path(), name, plugin_type, new).0);
            let e = firmware_config(&read_back, &specs, &new, &onerom_cli::CliFetch)
                .await
                .unwrap_err();
            assert!(
                matches!(e, Error::DuplicatePlugin(t) if t == plugin_type),
                "{e:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_rom_slot_that_doesnt_fit_is_numbered_without_added_plugins() {
        let [old, new] = VERSIONS;
        // A fire-24-a has space for 28 2364s and two plugins with v0.9.0
        let image = image_2364_version(old, Board::Fire24A, &["single"; 29], &[]).await;
        let read_back = read_back_file(&image).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (system, _) = plugin_file(dir.path(), "system.bin", PluginType::System, new);
        let (user, _) = plugin_file(dir.path(), "user.bin", PluginType::User, new);

        let specs = [system, user];
        let (config, _) = firmware_config(&read_back, &specs, &new, &onerom_cli::CliFetch)
            .await
            .unwrap();
        let e = build_failure(Command::Update, &config, new, read_back.board).await;
        assert!(matches!(e, Error::SlotDoesNotFit { slot: 28, .. }), "{e:?}");
        let provided = [PluginType::System, PluginType::User];
        let e = firmware_error(e, &read_back, new, &provided);
        assert!(
            matches!(e, Error::RomSlotDoesNotFit { slot: 28, .. }),
            "{e:?}"
        );
    }

    /// A reused published plugin's slot is official, so it doesn't produce a
    /// note, and nothing is fetched. A reused unpublished plugin's slot is
    /// reported by its label rather than by its inlined bytes.
    #[tokio::test]
    async fn a_reused_plugin_slot_is_reported_by_its_label() {
        let image = image_with_plugins(&[USB_URL, "activity.bin"]).await;
        let read_back = read_back_file(&image).await.unwrap();
        let json = config_json(&inline_slots(&read_back)).unwrap();
        let builder = Builder::from_json(VERSION, Family::Rp2350, &json).unwrap();

        let notes = check_config_plugins(&builder, &VERSION, &NoFetch)
            .await
            .unwrap();
        assert!(
            matches!(&notes[..], [PluginNote::Unofficial { source }] if source == "activity.bin"),
            "{notes:?}"
        );
    }

    /// A clone's ROM configuration contains each reused slot's label, never
    /// its inlined bytes.
    #[tokio::test]
    async fn a_reused_slot_is_described_by_its_label() {
        let image = image_with_plugins(&[USB_URL, "activity.bin"]).await;
        let read_back = read_back_file(&image).await.unwrap();
        let config = clone_config(&read_back, None);
        let json = config_json(&config).unwrap();
        let (_, _, _, desc) = build_rom_image(
            &options(),
            &json,
            VERSION,
            Board::Fire24F,
            Variant::RP2350,
            BoardSize::M,
            false,
            &NoFetch,
            |_| Ok(()),
            onerom_cli::byte_order::reporter(false),
        )
        .await
        .unwrap();

        for chip in config.chip_sets.iter().flat_map(|set| &set.chips) {
            let data = chip.file.strip_prefix(INLINE_BASE64).unwrap();
            assert!(!desc.contains(&data[..64]), "{desc}");
            assert!(desc.contains(chip.label.as_deref().unwrap()), "{desc}");
        }
    }

    /// `clone` from a file copies every plugin slot as read, published or
    /// not.
    #[tokio::test]
    async fn a_clone_copies_every_plugin_slot() {
        let image = image_with_plugins(&[USB_URL, "blink.bin"]).await;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.bin");
        std::fs::write(&source, &image).unwrap();
        let (read_back, _) =
            read_source(&options(), &source.to_string_lossy(), async || Vec::new())
                .await
                .unwrap();

        let after = rebuilt_image(clone_config(&read_back, None)).await;

        for slot in [0, 1] {
            assert!(same_slot(&image, &after, slot).await, "{slot}");
        }
    }

    /// `image` parsed as a running One ROM's, with runtime info recording
    /// slot `served` as served and slot `boot` as booted. Both count plugins.
    async fn running(mut image: Vec<u8>, served: u8, boot: u8) -> ParsedDevice {
        use onerom_cli::usb::FLASH_BASE;
        use onerom_fw_parser::Parser;
        use onerom_fw_parser::readers::{MemoryReader, RegionKind};
        use onerom_metadata::{
            ONEROM_INFO_OFFSET, ONEROM_INFO_RUNTIME_OFFSET,
            ONEROM_RUNTIME_INFO_BOOT_SLOT_INDEX_OFFSET, ONEROM_RUNTIME_INFO_SIZE,
            RUNTIME_INFO_MAGIC, RUNTIME_INFO_VERSION,
        };
        const RAM: u32 = 0x2008_0000;
        // onerom_runtime_info_t's rom_slot_index. The schema doesn't fix its
        // offset, so it has no constant.
        const ROM_SLOT_INDEX_OFFSET: usize = 11;

        let at = ONEROM_INFO_OFFSET as usize + ONEROM_INFO_RUNTIME_OFFSET;
        image[at..at + 4].copy_from_slice(&RAM.to_le_bytes());
        let mut ram = vec![0u8; ONEROM_RUNTIME_INFO_SIZE];
        ram[0..4].copy_from_slice(RUNTIME_INFO_MAGIC.as_bytes());
        ram[4..8].copy_from_slice(&RUNTIME_INFO_VERSION.to_le_bytes());
        ram[ROM_SLOT_INDEX_OFFSET] = served;
        ram[ONEROM_RUNTIME_INFO_BOOT_SLOT_INDEX_OFFSET] = boot;
        let mut reader = MemoryReader::new(image, FLASH_BASE);
        reader.add_region(RegionKind::Ram, ram, RAM);
        Parser::with_base_flash_address(&mut reader, FLASH_BASE, RAM)
            .parse_device()
            .await
    }

    /// The boot and served slots are numbered without plugins.
    #[tokio::test]
    async fn slots_are_numbered_without_plugins() {
        let image = image_with_plugins(&[USB_URL, HOST_CONTROL_URL]).await;
        let onerom = running(image, 2, 2).await;
        assert_eq!(boot_slot(&onerom), Some(0));
        assert_eq!(served_slot(&onerom), Some(0));
    }

    /// One ROM serves the slot it booted with after a reboot, whatever it
    /// serves now.
    #[tokio::test]
    async fn the_boot_slot_isnt_the_served_slot() {
        let image = image_2364_sets(Board::Fire24F, &["single", "single", "single"], &[]).await;
        let onerom = running(image, 2, 0).await;
        assert_eq!(boot_slot(&onerom), Some(0));
        assert_eq!(served_slot(&onerom), Some(2));
    }

    /// Firmware before 0.8.2 doesn't record the boot slot, and the slot it
    /// serves is the one it booted with.
    #[tokio::test]
    async fn without_a_boot_slot_the_served_slot_is_used() {
        let image = image_2364_sets(Board::Fire24F, &["single", "single", "single"], &[]).await;
        let onerom = running(image, 1, 0xFF).await;
        assert_eq!(boot_slot(&onerom), Some(1));
    }

    /// A served image that isn't a slot's, and a plugin slot, aren't ROM
    /// slots.
    #[tokio::test]
    async fn an_image_that_isnt_a_rom_slot_has_no_number() {
        let image = image_with_plugins(&[USB_URL]).await;
        let onerom = running(image, 0xFF, 0).await;
        assert_eq!(served_slot(&onerom), None);
        assert_eq!(boot_slot(&onerom), None);
    }

    /// Flash alone, without runtime info, has neither slot.
    #[tokio::test]
    async fn a_one_rom_that_isnt_running_has_no_slots() {
        let image = image_2364_sets(Board::Fire24F, &["single"], &[]).await;
        let parsed = parse_firmware(&image).await;
        assert_eq!(boot_slot(&parsed), None);
        assert_eq!(served_slot(&parsed), None);
    }

    /// An image supplied as bytes is recorded under the name supplied with it,
    /// and served with the transform supplied.
    #[tokio::test]
    async fn a_slot_is_updated_with_bytes_and_a_transform() {
        let read_back = read_back().await;
        let data: Vec<u8> = (0..IMAGE_2364).map(|n| n as u8).collect();
        let image = SlotImage::Data {
            data: &data,
            name: "kernal.bin",
        };
        let config = replace_rom(
            &read_back,
            1,
            None,
            image,
            &[Transform::SwapBytes],
            SizeHandling::None,
        )
        .unwrap();
        let after = rebuilt(config).await;
        let swapped: Vec<u8> = data.chunks(2).flat_map(|w| [w[1], w[0]]).collect();
        assert_eq!(rom(&after, 1, 0), swapped);
        let set = after.chip_set_of_slot(1).unwrap();
        let chip = &after.config.chip_sets[set].chips[0];
        assert_eq!(chip.label.as_deref(), Some("kernal.bin"));
    }

    #[tokio::test]
    async fn a_slot_is_updated_with_size_handling() {
        let read_back = read_back().await;
        let dir = tempfile::tempdir().unwrap();
        let half = dir.path().join("half.bin");
        let data: Vec<u8> = (0..IMAGE_2364 / 2).map(|n| n as u8).collect();
        std::fs::write(&half, &data).unwrap();
        let image = half.to_string_lossy();
        let config = replace_rom(
            &read_back,
            1,
            None,
            SlotImage::File(&image),
            &[],
            SizeHandling::Duplicate,
        )
        .unwrap();
        let after = rebuilt(config).await;
        assert_eq!(rom(&after, 1, 0), [data.clone(), data].concat());
    }

    /// `words`, which start `onerom update slot`, parsed.
    fn slot_args(words: &str) -> UpdateSlotArgs {
        use clap::Parser;
        let cli = crate::args::Cli::try_parse_from(words.split_whitespace()).unwrap();
        let crate::args::Commands::Update(update) = cli.command else {
            panic!("not update");
        };
        let crate::args::update::UpdateCommands::Slot(args) = update.command else {
            panic!("not update slot");
        };
        args
    }

    #[test]
    fn update_slot_takes_a_transform_and_size_handling() {
        let args = slot_args("onerom update slot --slot 0 --image k.rom");
        assert_eq!(args.transform, None);
        assert!(matches!(args.size_handling, SizeHandling::None));
        let args = slot_args(
            "onerom update slot --slot 0 --image k.rom --transform deinterleave:1/2+swap_bytes \
             --size-handling dup",
        );
        assert_eq!(
            args.transform.unwrap(),
            [
                Transform::Deinterleave {
                    offset: 1,
                    stride: 2,
                    bytes: 1
                },
                Transform::SwapBytes
            ]
        );
        assert!(matches!(args.size_handling, SizeHandling::Duplicate));
        use clap::Parser;
        for bad in ["--transform reverse", "--size-handling double"] {
            let words = format!("onerom update slot --slot 0 --image k.rom {bad}");
            assert!(
                crate::args::Cli::try_parse_from(words.split_whitespace()).is_err(),
                "{bad}"
            );
        }
    }

    fn slot_check(intent: Intent, finding: Finding) -> SlotCheck {
        SlotCheck {
            index: 0,
            name: "kick.rom".to_string(),
            intent,
            finding,
        }
    }

    /// The image `update slot` supplies gets advice about `--transform`.
    #[test]
    fn update_slot_byte_order_advice_refers_to_its_option() {
        use onerom_cli::byte_order::Evidence;
        let header = Finding::Wrong(Evidence::AmigaRomHeader);
        let text = |intent, finding, verbose| {
            slot_byte_order_message(&slot_check(intent, finding), verbose)
        };

        let m = text(Intent::ServeAsIs, header, false).unwrap();
        assert!(m.warning);
        assert_eq!(
            m.text,
            "Warning: kick.rom starts with an Amiga ROM header, high byte of each pair first.\n  \
             One ROM needs the low byte of each pair first.  Add --transform swap_bytes."
        );
        let m = text(Intent::ServeSwapped, header, false).unwrap();
        assert!(m.warning);
        assert_eq!(
            m.text,
            "Warning: kick.rom starts with an Amiga ROM header and was already the way One\n  \
             ROM needs it.  --transform swap_bytes has swapped it the wrong way round.\n  \
             Remove --transform swap_bytes."
        );
        assert_eq!(text(Intent::ServeAsIs, Finding::Unidentified, false), None);
        let m = text(Intent::ServeAsIs, Finding::Unidentified, true).unwrap();
        assert!(!m.warning);
        assert!(
            m.text.ends_with("try --transform swap_bytes."),
            "{}",
            m.text
        );
        let right = Finding::Right(Evidence::AmigaRomHeader);
        assert_eq!(text(Intent::ServeAsIs, right, false), None);
        assert_eq!(
            text(Intent::ServeAsIs, right, true),
            finding_message("kick.rom", Intent::ServeAsIs, right, true)
        );
    }

    #[cfg(feature = "airfrog")]
    const SAVED: [u8; SECTOR_SIZE as usize] = [0x42; SECTOR_SIZE as usize];

    /// Rebuilds a fake One ROM running `from` with v0.9.0, as `command` does.
    /// [`SAVED`] is written to v0.9.0's reserved region after the One ROM has
    /// been read back. The fake fails the PICOBOOT commands in `faults`. Also
    /// returns the region's address.
    #[cfg(feature = "airfrog")]
    async fn rebuild_after_a_save(
        command: Command,
        from: FirmwareVersion,
        faults: Vec<(usize, airfrog_fake::Fault)>,
    ) -> (Result<(), Error>, airfrog_fake::Record, u32) {
        let [_, new] = VERSIONS;
        let image = image_2364_version(from, Board::Fire24F, &["single"], &[]).await;
        let reserved = FLASH_BASE + FlashRegions::new(new).reserved.unwrap().start;
        let fake = airfrog_fake::Fake::start(airfrog_fake::Config {
            target: airfrog_fake::Target::one_rom_running(),
            faults,
            ..airfrog_fake::Config::default()
        });
        let airfrog = airfrog_client::Airfrog::connect(fake.host(), None)
            .await
            .unwrap();
        let mut options = Options {
            unrecognised: true,
            airfrog: Some(airfrog),
            ..options()
        };
        let connected =
            async |options: &Options| enumerate_devices(options).await.unwrap().remove(0);

        // Dropped afterwards, as the fake finishes once every connection closes.
        {
            let blank = connected(&options).await;
            let plan = FlashPlan::new(&image, &blank.flash_chips()).unwrap();
            flash_program(&blank, &plan).await.unwrap();
        }
        let mut device = connected(&options).await;
        // The fake has no runtime info in RAM, so its One ROM reads as stopped.
        device.state = DeviceState::Running;
        options.device = Some(device);

        let device = options.device.as_ref().unwrap();
        let read_back = read_device(device, false).await.unwrap();
        let rebuilt = build(
            &options,
            command,
            &read_back,
            inline_slots(&read_back),
            read_back.board,
            (base_firmware(9), new),
            false,
            |_| {},
        )
        .await
        .unwrap();

        let device = options.device.as_ref().unwrap();
        for addr in [reserved, reserved + SECTOR_SIZE] {
            let plan = FlashPlan::sector(addr, &SAVED);
            flash_program(device, &plan).await.unwrap();
        }
        let result = program(&mut options, rebuilt).await;
        drop(options);
        (result, fake.finish(), reserved)
    }

    /// Older firmware uses these addresses for something else, so an update
    /// from it leaves them erased.
    #[cfg(feature = "airfrog")]
    #[tokio::test]
    async fn only_an_update_keeps_the_reserved_region() {
        let [old, new] = VERSIONS;
        for (command, from, value) in [
            (Command::Update, new, SAVED[0]),
            (Command::Update, old, 0xFF),
            (Command::Clone, new, 0xFF),
        ] {
            let (result, record, reserved) = rebuild_after_a_save(command, from, Vec::new()).await;
            result.unwrap();
            let region = record.flash(reserved, 2 * SECTOR_SIZE);
            assert!(
                region.iter().all(|&b| b == value),
                "{command:?} from {from}"
            );
        }
    }

    #[cfg(feature = "airfrog")]
    #[tokio::test]
    async fn a_failed_reserved_read_erases_nothing_and_restarts_one_rom() {
        use picoboot::cmd::PicobootCmdId;

        const FLASH_ERASE: u8 = PicobootCmdId::FlashErase as u8;
        const READ: u8 = PicobootCmdId::Read as u8;
        const REBOOT2: u8 = PicobootCmdId::Reboot2 as u8;
        let commands = |record: &airfrog_fake::Record| -> Vec<u8> {
            let sent = record.received.iter().filter_map(|r| r.picoboot);
            sent.map(|(command, _)| command).collect()
        };

        // The reserved region's read is the last one before the first erase
        // after the reboot that stops One ROM.
        let [_, new] = VERSIONS;
        let (_, record, _) = rebuild_after_a_save(Command::Update, new, Vec::new()).await;
        let sent = commands(&record);
        let stop = sent.iter().position(|&c| c == REBOOT2).unwrap();
        let erase = stop + sent[stop..].iter().position(|&c| c == FLASH_ERASE).unwrap();
        let read = sent[..erase].iter().rposition(|&c| c == READ).unwrap();

        let status = picoboot::cmd::PicobootStatus::NotPermitted as u32;
        let faults = vec![(read, airfrog_fake::Fault::Status(status))];
        let (result, record, reserved) = rebuild_after_a_save(Command::Update, new, faults).await;
        assert!(result.is_err());
        let sent = commands(&record);
        let stop = sent.iter().position(|&c| c == REBOOT2).unwrap();
        assert!(!sent[stop..].contains(&FLASH_ERASE));
        assert!(sent[stop + 1..].contains(&REBOOT2));
        assert_eq!(record.flash(reserved, SECTOR_SIZE), SAVED);
        assert_eq!(record.target, Some(airfrog_fake::Target::one_rom_running()));
    }
}
