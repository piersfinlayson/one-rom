// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use onerom_config::chip::{ChipFunction, ChipType};
use onerom_config::fw::{FirmwareProperties, FirmwareVersion};
use onerom_config::hw::{Board, HeaderColumn, HeaderRole, HeaderSlot};
use onerom_config::mcu::Family;
use onerom_config::pin::{HeaderPin, ReservedPins};
use onerom_metadata::{
    FLASH_CS0_BASE_ADDR, FlashRegions, MAX_SERIAL_NUMBER_LEN, MAX_UNIT_NAME_LEN,
    MIN_SCHEMA_VERSION, MaybeKnown, ONEROM_METADATA_MAGIC, OVERRIDE1_BOOT_SLOT, OneromAlgConfig,
    OneromMetadataHeader, OneromRomInfo, OneromRomSlot, PLUGIN_HEADER_BOOT_SLOT_ADDR_OFFSET,
    PLUGIN_HEADER_OVERRIDES1_OFFSET, PLUGIN_MAGIC, Pointer, ROM_SLOT_NO_IMAGE, RomSlotType,
    SYSTEM_PLUGIN_SIZE, USER_PLUGIN_SIZE, metadata_generation_for, plugin_api_version, serialize,
};

use crate::flash::{FlashChips, slot_addresses};
use crate::image::requires_half_select_cs1;
use crate::v2::addr_layout::{AddrLayout, LayoutError};
use crate::v2::cs_data_layout::CsDataLayout;
use crate::v2::firmware_config::{
    build_firmware_config, build_firmware_overrides, build_override_states,
};
use crate::v2::gpio_use::used_gpios;
use crate::v2::hardware_info::build_hardware_info;
use crate::v2::rom_image::build_rom_image;
use crate::v2::rom_info::truncate_filename;
use crate::v2::rom_slot::build_rom_slot;
use crate::v2::{addr_mon, boot_slot, data_slew_drive, serialize_error};
use crate::{
    Chip, ChipConfig, ChipSet, ChipSetConfig, ChipSetType, Config, ConfigOverrides, ConfigWarning,
    CsConfig, CsLogic, Error, FileData, FileSpec, FireServeMode, FirmwareConfig, License,
    MetadataWriter, PAD_BLANK_BYTE, Result, SizeHandling, UNWRITTEN_BYTE,
};
use crate::{
    MAX_SUPPORTED_FIRMWARE_VERSION_V1, MAX_SUPPORTED_FIRMWARE_VERSION_V2,
    MIN_RESERVED_PINS_VERSION, MIN_SUPPORTED_FIRMWARE_VERSION_V1,
    MIN_SUPPORTED_FIRMWARE_VERSION_V2, Metadata, SUPPORTED_CHIP_TYPES_V1, SUPPORTED_CHIP_TYPES_V2,
    UNSUPPORTED_FIRMWARE_VERSIONS_V1, UNSUPPORTED_FIRMWARE_VERSIONS_V2, supports_board_size,
};

/// The data pointer of a ROM slot without an image. The firmware skips the
/// boot copy for it.
const NO_IMAGE: Pointer = Pointer::Addr32(ROM_SLOT_NO_IMAGE);

/// Main Builder object
///
/// Model is to create the builder from a JSON config, retrieve the list of
/// files that need to be loaded, call `add_file` for each file once loaded,
/// then call `build` to generate the metadata and ROM images.
///
/// The legacy (firmware < 0.7.0) or v2 (firmware >= 0.7.0) build path is
/// selected automatically based on the firmware version passed to
/// `from_json`.
///
/// # Example
/// ```no_run
/// use onerom_config::fw::{FirmwareProperties, FirmwareVersion, ServeAlg};
/// use onerom_config::hw::Board;
/// use onerom_config::mcu::{Family, Variant as McuVariant};
/// # use onerom_gen::Error;
/// use onerom_gen::{Builder, FileData, License};
///
/// # fn fetch_file(url: &str) -> Result<Vec<u8>, Error> {
/// #     // Dummy implementation for doc test
/// #     Ok(vec![0u8; 8192])
/// # }
/// #
/// # fn accept_license(license: &License) -> Result<(), Error> {
/// #     // Dummy implementation for doc test
/// #     Ok(())
/// # }
/// #
/// let json = r#"{
///     "version": 1,
///     "description": "Example ROM configuration",
///     "chip_sets": [{
///         "type": "single",
///         "chips": [{
///             "file": "http://example.com/kernal.bin",
///             "type": "2764",
///             "cs1": 0
///         }]
///     }]
/// }"#;
///
/// // Create builder from JSON
/// let mut builder = Builder::from_json(FirmwareVersion::new(0, 6, 0, 0), Family::Stm32f4, json)?;
///
/// // Get list of licenses to be validated
/// let licenses = builder.licenses();
///
/// // Accept licenses as required
/// for license in licenses {
///     accept_license(&license)?; // Your implementation
///
///     builder.accept_license(&license)?; // Mark as validated
/// }
///
/// // Get list of files to load
/// let file_specs = builder.file_specs();
///
/// // Load each file (fetch or read from disk)
/// for spec in file_specs {
///     let data = fetch_file(&spec.source)?; // Your implementation
///     
///     builder.add_file(FileData::new(spec.id, data))?;
/// }
///
/// // Get config description (optional)
/// let description = builder.description();
///
/// // Define firmware properties
/// let props = FirmwareProperties::new(
///     FirmwareVersion::new(0, 5, 1, 0),
///     Board::Ice24UsbH,
///     McuVariant::F411RE,
///     ServeAlg::Default,
///     false,
/// ).unwrap();
///
/// // Validate ready to build (optional)
/// builder.build_validation(&props)?;
///
/// // Build metadata and ROM images
/// let (metadata_buf, rom_images_buf) = builder.build(props)?;
/// // Buffers ready to flash at appropriate offsets
/// # Ok::<(), onerom_gen::Error>(())
/// ```
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Builder {
    version: FirmwareVersion,
    config: Config,
    files: BTreeMap<usize, alloc::vec::Vec<u8>>,
    licenses: BTreeMap<usize, License>,
    file_id_map: BTreeMap<usize, usize>,
}

impl Builder {
    /// Create from JSON config
    ///
    /// Every config check is enforced.  Use
    /// [`Builder::from_json_with_overrides`] to accept specific ones.
    ///
    /// Arguments:
    /// - `version`: Firmware version this config is for
    /// - `mcu_family`: MCU family this config is for
    /// - `json`: JSON string
    pub fn from_json(version: FirmwareVersion, mcu_family: Family, json: &str) -> Result<Self> {
        // With no overrides set nothing is downgraded, so no warnings can be
        // produced.
        let (builder, _warnings) =
            Self::from_json_with_overrides(version, mcu_family, json, &ConfigOverrides::default())?;

        Ok(builder)
    }

    /// Create from JSON config, accepting the config checks named in
    /// `overrides`
    ///
    /// Returns the builder, plus a [`ConfigWarning`] for each accepted check
    /// that fired, for the caller to report as it sees fit.
    ///
    /// Arguments:
    /// - `version`: Firmware version this config is for
    /// - `mcu_family`: MCU family this config is for
    /// - `json`: JSON string
    /// - `overrides`: Config checks to accept rather than reject
    pub fn from_json_with_overrides(
        version: FirmwareVersion,
        mcu_family: Family,
        json: &str,
        overrides: &ConfigOverrides,
    ) -> Result<(Self, alloc::vec::Vec<ConfigWarning>)> {
        if version > MAX_SUPPORTED_FIRMWARE_VERSION_V2 {
            return Err(Error::FirmwareTooNew {
                version,
                maximum: MAX_SUPPORTED_FIRMWARE_VERSION_V2,
            });
        }

        // Checked before parsing so a bad reserved_pins entry is reported
        // without a parse error's position.
        let value: serde_json::Value = serde_json::from_str(json)?;
        crate::check_reserved_pin_names(&value)?;
        let config: Config = serde_json::from_value(value)?;

        if !config.reserved_pins.is_empty() && version < MIN_RESERVED_PINS_VERSION {
            return Err(Error::FirmwareTooOld {
                feat: "reserved_pins",
                version,
                minimum: MIN_RESERVED_PINS_VERSION,
            });
        }

        addr_mon::check_config(version, &config)?;
        data_slew_drive::check_config(version, &config)?;
        boot_slot::check_config(version, &config)?;

        for overrides in config
            .chip_sets
            .iter()
            .filter_map(|set| set.firmware_overrides.as_ref())
        {
            if let Some((feat, minimum)) =
                build_override_states(overrides).first_member_newer_than(version)
            {
                return Err(Error::FirmwareTooOld {
                    feat,
                    version,
                    minimum,
                });
            }
        }

        // Only the v2 path has checks that can be accepted; the v1 path
        // produces no warnings.
        let warnings = if version >= MIN_SUPPORTED_FIRMWARE_VERSION_V2 {
            validate_config_v2(&version, &mcu_family, &config, overrides)?
        } else {
            validate_config_v1(&version, &mcu_family, &config)?;
            alloc::vec::Vec::new()
        };

        let mut builder = Self {
            version,
            config,
            files: BTreeMap::new(),
            licenses: BTreeMap::new(),
            file_id_map: BTreeMap::new(),
        };

        build_file_id_map(&builder.config, &mut builder.file_id_map);

        Ok((builder, warnings))
    }

    /// Get reference to config
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Get list of files that need to be loaded
    pub fn file_specs(&self) -> alloc::vec::Vec<FileSpec> {
        file_specs(self.config(), self.file_id_map())
    }

    /// Get description of config for display in UI
    pub fn description(&self) -> String {
        description(self.config(), self.num_chip_sets(), self.num_roms(), None)
    }

    /// [`Builder::description`] plus the reserved pins and the image select
    /// jumpers for each image on `board`.
    ///
    /// Fails as [`Config::reserved_pins_on`] does.
    pub fn description_for_board(&self, board: Board) -> Result<String> {
        let reserved = self.config.reserved_pins_on(board)?;
        let select = ImageSelect::new(&self.config, board, reserved);
        Ok(description(
            self.config(),
            self.num_chip_sets(),
            self.num_roms(),
            Some(&select),
        ))
    }

    /// Each ROM slot that uses a reserved pin on `props`' board, with the
    /// first reserved pin it uses. ROM slots are numbered from 0 without
    /// plugins, as in [`Error::ReservedPinInUse`].
    ///
    /// Works before any file is added.
    ///
    /// Fails as [`Config::reserved_pins_on`] does, and where
    /// [`Builder::build`] fails to lay out a slot.
    pub fn slots_using_reserved_pins(
        &self,
        props: &FirmwareProperties,
    ) -> Result<alloc::vec::Vec<(usize, HeaderPin)>> {
        let board = props.board();
        let reserved = self.config.reserved_pins_on(board)?;
        if reserved.is_empty() {
            return Ok(alloc::vec::Vec::new());
        }

        let chip_sets =
            chip_sets_with(&self.config, props, |chip_id, _, chip_config, cs_config| {
                Ok(Chip::new(
                    chip_id,
                    chip_config.filename(),
                    chip_config.label.clone(),
                    chip_config.chip_type.clone(),
                    cs_config,
                    None,
                    chip_config.location,
                ))
            })?;

        let mut used = alloc::vec::Vec::new();
        let rom_sets = chip_sets
            .iter()
            .filter(|set| !set.chips[0].chip_type().is_plugin());
        for (slot, chip_set) in rom_sets.enumerate() {
            let (rom_slot, _, _) = lay_out_rom_slot(board, chip_set)?;
            if let Some(pin) = rom_slot
                .alg
                .as_ref()
                .and_then(|alg| check_reserved_pins(board, reserved, alg))
            {
                used.push((slot, pin));
            }
        }
        Ok(used)
    }

    /// Get number of chip sets
    pub fn num_chip_sets(&self) -> usize {
        self.config().chip_sets.len()
    }

    /// Get number of ROMs
    pub fn num_roms(&self) -> usize {
        self.config()
            .chip_sets
            .iter()
            .map(|set| set.chips.len())
            .sum()
    }

    /// Get list of categories this config belongs to, for display in UI
    pub fn categories(&self) -> alloc::vec::Vec<String> {
        categories(self.config())
    }

    /// Get total number of unique files that need to be loaded
    pub fn total_file_count(&self) -> usize {
        total_file_count(self.file_id_map())
    }

    /// Mark a license as validated
    pub fn accept_license(&mut self, license: &License) -> Result<()> {
        accept_license(self.licenses_mut(), license)
    }

    /// Set the file of the chip at `chip_index` to `file` and clear its
    /// [`plugin`](ChipConfig::plugin).
    ///
    /// `chip_index` is as in [`Builder::chip_data`]. Fails if that chip doesn't
    /// have a plugin.
    pub fn set_plugin_file(&mut self, chip_index: usize, file: String) -> Result<()> {
        // Files already added keep their ids. The plugin's file id is that of
        // a chip with the same file, or the next unused id.
        let file_id = self
            .config
            .chip_sets
            .iter()
            .flat_map(|set| set.chips.iter())
            .enumerate()
            .find(|(_, chip)| chip.file == file && chip.extract.is_none())
            .and_then(|(index, _)| self.file_id_map.get(&index).copied())
            .unwrap_or_else(|| self.total_file_count());

        let chip = self
            .config
            .chip_sets
            .iter_mut()
            .flat_map(|set| set.chips.iter_mut())
            .nth(chip_index)
            .filter(|chip| chip.plugin.is_some())
            .ok_or_else(|| Error::InvalidConfig {
                error: format!(
                    "Can't set the plugin file for chip {chip_index} because the config \
                     doesn't refer to a plugin by name for it."
                ),
            })?;
        chip.file = file;
        chip.plugin = None;
        self.file_id_map.insert(chip_index, file_id);

        Ok(())
    }

    /// Add a file to be included in the build
    pub fn add_file(&mut self, file: FileData) -> Result<()> {
        add_file(&mut self.files, file, &self.file_id_map)
    }

    /// Get list of licenses that need to be validated
    pub fn licenses(&mut self) -> alloc::vec::Vec<License> {
        licenses(&self.config, &mut self.licenses)
    }

    /// Get mutable reference to licenses map (mapping from license ID to
    /// License)
    pub fn licenses_mut(&mut self) -> &mut BTreeMap<usize, License> {
        &mut self.licenses
    }

    /// Get file ID map (mapping from ROM index to file index)
    pub fn file_id_map(&self) -> &BTreeMap<usize, usize> {
        &self.file_id_map
    }

    /// Get the loaded image data for the chip at `chip_index`
    ///
    /// `chip_index` is the flat index of the chip across all chip sets, in
    /// config order - the same index [`Builder::file_id_map`] is keyed by.
    ///
    /// Returns `None` if `chip_index` names no chip, or if that chip's file
    /// has not been loaded yet, so a `Some` result is always a fully loaded
    /// image.
    pub fn chip_data(&self, chip_index: usize) -> Option<&[u8]> {
        let file_id = self.file_id_map.get(&chip_index)?;
        self.files.get(file_id).map(|data| data.as_slice())
    }

    /// Check that the config can be built
    pub fn build_validation(&self, props: &FirmwareProperties) -> Result<()> {
        // Also checked in from_json, which a deserialized builder skips.
        addr_mon::check_config(self.version, &self.config)?;
        data_slew_drive::check_config(self.version, &self.config)?;
        boot_slot::check_config(self.version, &self.config)?;
        check_plugins_set(&self.config)?;
        check_all_files_loaded(&self.files, self.total_file_count())?;
        check_all_licenses_validated(&self.licenses)?;
        validate_plugins(&self.config, &self.files, &self.file_id_map, props)?;

        Ok(())
    }

    /// Generate metadata and ROM images once all files loaded
    ///
    /// Returns (metadata, Chip images)
    ///
    /// The chip images start at [`FlashRegions::slots_start`].
    /// Where a slot is on the second chip, 0xFF pads them to the end of the
    /// first chip and the second chip's contents follow.
    pub fn build(
        &self,
        props: FirmwareProperties,
    ) -> Result<(alloc::vec::Vec<u8>, alloc::vec::Vec<u8>)> {
        if props.version() > MAX_SUPPORTED_FIRMWARE_VERSION_V2 {
            return Err(Error::FirmwareTooNew {
                version: props.version(),
                maximum: MAX_SUPPORTED_FIRMWARE_VERSION_V2,
            });
        }

        self.build_validation(&props)?;

        if !supports_board_size(self.version, props.board_size()) {
            return Err(Error::FirmwareTooOldForBoardSize {
                version: self.version,
            });
        }

        if self.version > MAX_SUPPORTED_FIRMWARE_VERSION_V1 {
            self.build_v2(props)
        } else {
            self.build_v1(props)
        }
    }

    /// Legacy (pre-0.7.0) metadata/ROM image build
    fn build_v1(
        &self,
        props: FirmwareProperties,
    ) -> Result<(alloc::vec::Vec<u8>, alloc::vec::Vec<u8>)> {
        // Reject chip types the target board does not support. V1 serves a
        // fixed set per board, so this board-level test is the whole answer
        // here - unlike V2, which derives what it can serve from the address
        // and CS/data layouts. The CLI applies the same split to `--slot`,
        // choosing the test by target firmware version. Plugin chip types are
        // gated separately and skipped here.
        let board = props.board();
        for chip_set in self.config.chip_sets.iter() {
            for chip in chip_set.chips.iter() {
                if chip.chip_type.resolved().is_plugin() {
                    continue;
                }
                if !board.allows_chip_type(chip.chip_type.resolved()) {
                    return Err(Error::UnsupportedBoardChipType {
                        board,
                        chip_type: chip.chip_type.resolved(),
                    });
                }
            }
        }

        // Fire-CPU-serve-mode validation (v1-specific - PIO/CPU board
        // distinction doesn't apply to v2).
        for chip_set_config in self.config.chip_sets.iter() {
            if let Some(overrides) = chip_set_config.firmware_overrides.as_ref()
                && let Some(fire) = overrides.fire.as_ref()
                && fire.serve_mode == Some(FireServeMode::Cpu)
            {
                if props.board().chip_pins() != 24 {
                    return Err(Error::InvalidConfig {
                        error: "Fire CPU serving mode is only supported on One ROM 24".to_string(),
                    });
                } else if chip_set_config.chips[0].chip_type.resolved() == ChipType::Chip28C16 {
                    return Err(Error::InvalidConfig {
                        error: "Fire CPU serving mode is not supported with 28C16".to_string(),
                    });
                }
            }
        }

        let chip_sets = build_chip_sets(&self.config, &self.files, &self.file_id_map, &props)?;

        // Build Metadata
        let metadata = Metadata::new(
            props.board(),
            chip_sets,
            props.boot_logging(),
            props.board().mcu_pio(),
            props.version(),
        );

        // Get buffer sizes
        let metadata_size = metadata.metadata_len();
        let rom_data_size: usize = metadata.rom_images_size();
        let set_count = metadata.total_set_count();

        // Check the board has enough space
        let regions = FlashRegions::new(props.version());
        let first_chip = FlashChips::first_for(props.mcu_variant());
        let rom_space = first_chip.len() - regions.slots_start as usize;

        // Figure out the ROM data size
        if rom_data_size > rom_space {
            return Err(Error::BufferTooSmall {
                location: "Flash",
                expected: rom_data_size,
                actual: rom_space,
            });
        }

        // Allocate buffers
        let mut metadata_buf = alloc::vec![0u8; metadata_size];
        let mut rom_data_buf = alloc::vec![0u8; rom_data_size];
        let mut rom_data_ptrs = alloc::vec![0u32; set_count];

        // Write metadata
        metadata.write_all(&mut metadata_buf, &mut rom_data_ptrs)?;
        // Note rom_data_ptrs unused here - absolute flash addresses.

        // Write ROM data
        metadata.write_roms(&mut rom_data_buf)?;

        // Done - return the two buffers
        Ok((metadata_buf, rom_data_buf))
    }

    /// v2 (0.7.0+, RP2350, PIO-only) metadata/ROM image build
    #[allow(clippy::wildcard_enum_match_arm)]
    fn build_v2(
        &self,
        props: FirmwareProperties,
    ) -> Result<(alloc::vec::Vec<u8>, alloc::vec::Vec<u8>)> {
        let board = props.board();

        // Write at the generation the target firmware understands, so it never
        // has to read metadata newer than itself.  A target newer than
        // anything this build knows gets this build's newest.
        //
        // The refusal below cannot fire: from_json has already rejected a
        // version between the V1 maximum and the V2 minimum.
        let generation = metadata_generation_for(self.version).ok_or(Error::FirmwareTooOld {
            feat: "the v2 metadata schema",
            version: self.version,
            minimum: MIN_SCHEMA_VERSION,
        })?;

        let reserved = self.config.reserved_pins_on(board)?;

        let chip_sets = build_chip_sets(&self.config, &self.files, &self.file_id_map, &props)?;

        let mut rom_slots = alloc::vec::Vec::with_capacity(chip_sets.len());
        let mut layouts = alloc::vec::Vec::with_capacity(chip_sets.len());
        let mut rom_slot = 0;
        for chip_set in &chip_sets {
            if chip_set.chips[0].chip_type().is_plugin() {
                let chip = &chip_set.chips[0];
                let slot_type = match chip.chip_type() {
                    ChipType::SystemPlugin => RomSlotType::RomSlotTypePluginSystem,
                    ChipType::UserPlugin => RomSlotType::RomSlotTypePluginUser,
                    ChipType::PioPlugin => RomSlotType::RomSlotTypePluginPio,
                    _ => unreachable!(),
                };
                let mut rom = OneromRomInfo::default();
                rom.rom_type = chip.chip_type_raw().to_string();
                rom.filename = truncate_filename(chip.filename());
                rom.chip_size = chip.chip_type().size_bytes() as u32;
                rom.rbcp_rom_type = chip.chip_type().rbcp_chip_type();
                let mut slot = OneromRomSlot::default();
                slot.size = chip.data().map(|d| d.len() as u32).unwrap_or(0);
                slot.roms = alloc::vec![rom];
                slot.rom_count = 1;
                slot.slot_type = MaybeKnown::Known(slot_type);
                slot.firmware_overrides = chip_set
                    .firmware_overrides
                    .as_ref()
                    .map(build_firmware_overrides);
                rom_slots.push(slot);
                layouts.push(None);
            } else {
                let (slot, addr_layout, cs_data_layout) = lay_out_rom_slot(board, chip_set)
                    .map_err(|error| {
                        slot_layout_error(error, rom_slot, *chip_set.chips[0].chip_type(), board)
                    })?;
                if let Some(pin) = slot
                    .alg
                    .as_ref()
                    .and_then(|alg| check_reserved_pins(board, reserved, alg))
                {
                    return Err(Error::ReservedPinInUse {
                        slot: rom_slot,
                        pin: pin.silkscreen().to_string(),
                    });
                }
                rom_slot += 1;
                rom_slots.push(slot);
                layouts.push(Some((addr_layout, cs_data_layout)));
            }
        }

        // Fails if a slot doesn't fit
        let regions = FlashRegions::new(props.version());
        let chips = FlashChips::new(props.mcu_variant(), props.board_size());
        let rom_data_start = chips.first().start + regions.slots_start;
        // A slot without an image doesn't occupy flash. Its size stays the ROM
        // table's, which the firmware still serves from RAM.
        let sizes: alloc::vec::Vec<u32> = rom_slots
            .iter()
            .zip(&chip_sets)
            .map(|(slot, chip_set)| if chip_set.has_data() { slot.size } else { 0 })
            .collect();
        let addrs = slot_addresses(&chips, &regions, &sizes)?;

        // Plugins run from the addresses they're linked at, which is where
        // contiguous placement from rom_data_start puts them. Plugins come
        // first in config order so first fit places them there too.
        let mut contiguous = rom_data_start;
        for (((slot, chip_set), &addr), &size) in
            rom_slots.iter_mut().zip(&chip_sets).zip(&addrs).zip(&sizes)
        {
            if matches!(
                chip_set.chips[0].chip_type(),
                ChipType::SystemPlugin | ChipType::UserPlugin
            ) {
                assert_eq!(addr, contiguous, "a plugin isn't where it's linked to run");
            }
            contiguous += size;
            slot.data = if chip_set.has_data() {
                Pointer::Addr32(addr)
            } else {
                NO_IMAGE
            };
        }

        let second = chips.second();
        let second_chip = |addr: u32| second.as_ref().filter(|chip| chip.contains(&addr));

        // The ROM data is the first chip from rom_data_start. Where a slot is
        // on the second chip, 0xFF pads the first chip to its end and the
        // second chip follows.
        let first_end = chips.first().end;
        let offset = |addr: u32| match second_chip(addr) {
            Some(chip) => first_end - rom_data_start + (addr - chip.start),
            None => addr - rom_data_start,
        };
        let rom_data_size = addrs
            .iter()
            .zip(&sizes)
            .map(|(&addr, &size)| offset(addr) + size)
            .max()
            .unwrap_or(0);
        let mut rom_data_buf = alloc::vec![0xFF; rom_data_size as usize];
        for (((chip_set, slot), layout), &addr) in
            chip_sets.iter().zip(&rom_slots).zip(&layouts).zip(&addrs)
        {
            if !chip_set.has_data() {
                continue;
            }
            let image = match layout {
                Some((addr_layout, cs_data_layout)) => build_rom_image(
                    addr_layout,
                    cs_data_layout,
                    chip_set.set_type,
                    &chip_set.chips,
                    &slot
                        .alg
                        .as_ref()
                        .expect("non-plugin slot must have alg config")
                        .alg_dma,
                )?,
                None => chip_set.chips[0].data().unwrap_or(&[]).to_vec(),
            };
            debug_assert_eq!(image.len() as u32, slot.size);
            let start = offset(addr) as usize;
            rom_data_buf[start..start + image.len()].copy_from_slice(&image);
        }

        let hw = build_hardware_info(board);
        let fw = build_firmware_config(&self.config);

        let mut magic = [0u8; 16];
        magic[..ONEROM_METADATA_MAGIC.len()].copy_from_slice(ONEROM_METADATA_MAGIC.as_bytes());

        let mut header = OneromMetadataHeader::default();
        header.magic = magic;
        header.version = generation;
        header.hw = hw;
        header.fw = fw;
        header.rom_slot_count = rom_slots.len() as u8;
        header.boot_logging = self.config.boot_logging as u8;
        header.swd_enabled = self.config.swd_enabled as u8;
        header.turbo_boot = self.config.turbo_boot as u8;
        header.rom_slots = rom_slots;
        header.reserved_sel_pins = reserved.select_bits();
        header.reserved_x_pins = reserved.x_bits();
        header.addr_mon_min_cs_act = addr_mon::metadata_value(self.config.addr_mon_min_cs_act_ns);
        header.boot_slot_override = boot_slot::metadata_value(self.config.boot_slot);
        header.data_slew_drive =
            data_slew_drive::metadata_value(self.config.data_slew, self.config.data_drive);

        let region = regions.metadata;
        let mut metadata_buf = alloc::vec![0u8; region.len()];
        serialize(
            &header,
            FLASH_CS0_BASE_ADDR + region.start,
            &mut metadata_buf,
        )
        .map_err(|e| serialize_error(e, region.len()))?;

        Ok((metadata_buf, rom_data_buf))
    }
}

/// [`build_rom_slot`] for ROM chip set `chip_set`, with its firmware
/// overrides.
fn lay_out_rom_slot(
    board: Board,
    chip_set: &ChipSet,
) -> core::result::Result<(OneromRomSlot, AddrLayout, CsDataLayout), LayoutError> {
    let firmware_overrides = chip_set
        .firmware_overrides
        .as_ref()
        .map(build_firmware_overrides);
    let force_16_bit = chip_set
        .firmware_overrides
        .as_ref()
        .and_then(|o| o.fire.as_ref())
        .is_some_and(|fire| fire.force_16_bit);
    let (slot, addr_layout, cs_data_layout, _pref) = build_rom_slot(
        board,
        chip_set.set_type,
        &chip_set.chips,
        0,
        firmware_overrides,
        force_16_bit,
    )?;
    Ok((slot, addr_layout, cs_data_layout))
}

/// The [`Error`] for `error`, from laying out ROM slot `slot` for `board`.
///
/// A reason that only repeats that the board doesn't support the slot is left
/// out.
fn slot_layout_error(error: LayoutError, slot: usize, chip_type: ChipType, board: Board) -> Error {
    let reason = match error {
        LayoutError::IncompatiblePinCount { .. } | LayoutError::NoValidLayout { .. } => None,
        LayoutError::MissingAddrPinGpios { .. } | LayoutError::RomTooLargeNoCsConfig { .. } => {
            return error.into();
        }
        LayoutError::UnmappedPin { .. }
        | LayoutError::MissingXPin { .. }
        | LayoutError::NoSelectLine { .. }
        | LayoutError::NonContiguousSelect { .. }
        | LayoutError::RomTableTooLarge { .. }
        | LayoutError::InteriorIgnoredLine { .. } => {
            let error = Error::from(error);
            let Error::UnsupportedBoardConfig { reason, .. } = error else {
                return error;
            };
            Some(reason)
        }
    };
    Error::SlotUnsupported {
        slot,
        chip_type,
        board,
        reason,
    }
}

/// The first reserved pin wired to a GPIO that `alg` uses.
///
/// A reserved X pin isn't replaced by the other X pin.
fn check_reserved_pins(
    board: Board,
    reserved: ReservedPins,
    alg: &OneromAlgConfig,
) -> Option<HeaderPin> {
    let used = used_gpios(alg);
    reserved
        .pins()
        .find(|pin| (0..64u8).any(|gpio| used & (1 << gpio) != 0 && pin.has_gpio_on(&board, gpio)))
}

pub(crate) fn validate_config_version(config: &Config, _version: &FirmwareVersion) -> Result<()> {
    if config.version != 1 {
        return Err(Error::UnsupportedConfigVersion {
            version: config.version,
        });
    }
    Ok(())
}

pub(crate) fn validate_firmware_version(
    version: &FirmwareVersion,
    min: &FirmwareVersion,
    max: &FirmwareVersion,
    unsupported: &[FirmwareVersion],
    feat: &'static str,
) -> Result<()> {
    if version < min {
        return Err(Error::FirmwareTooOld {
            feat,
            version: *version,
            minimum: *min,
        });
    }
    if version > max {
        return Err(Error::FirmwareTooNew {
            version: *version,
            maximum: *max,
        });
    }
    for unsupported_version in unsupported {
        if version == unsupported_version {
            return Err(Error::FirmwareUnsupported { version: *version });
        }
    }
    Ok(())
}

pub(crate) fn build_file_id_map(config: &Config, file_id_map: &mut BTreeMap<usize, usize>) {
    let mut seen_files: BTreeMap<(String, Option<String>), usize> = BTreeMap::new();
    let mut file_id = 0;
    let mut chip_id = 0;

    for chip_set in config.chip_sets.iter() {
        for chip in &chip_set.chips {
            if chip.file.is_empty() {
                chip_id += 1;
                continue;
            }

            let key = (chip.file.clone(), chip.extract.clone());

            let assigned_file_id = if let Some(&existing_id) = seen_files.get(&key) {
                existing_id
            } else {
                seen_files.insert(key, file_id);
                let id = file_id;
                file_id += 1;
                id
            };

            file_id_map.insert(chip_id, assigned_file_id);
            chip_id += 1;
        }
    }
}

// Whether any of this tool's builders can serve `chip_type` on `mcu_family`.
//
// A chip type declaring a `supported` firmware version in `chip-types.json` is
// not necessarily one a builder implements: 62256 is declared for its name,
// pinout and RBCP type alone.  So membership of a builder's list, rather than
// the declared version, is what says the tool can serve the chip.  V2 exists
// only for the RP2350, so an STM32 target can only be served by V1.
fn chip_type_servable_by_tool(chip_type: ChipType, mcu_family: &Family) -> bool {
    SUPPORTED_CHIP_TYPES_V1.contains(&chip_type)
        || (*mcu_family == Family::Rp2350 && SUPPORTED_CHIP_TYPES_V2.contains(&chip_type))
}

// Returns number of non-plugin ROM slots.
// Validates structural constraints only — chip counts, firmware version
// compatibility, file specs, plugin rules.  CS/CE/OE validation is handled
// separately by check_cs_v1 (V1) or check_cs_v2 (V2).
pub(crate) fn check_chip_sets(
    version: &FirmwareVersion,
    config: &Config,
    supported_chip_types: &[ChipType],
    mcu_family: &Family,
) -> Result<usize> {
    let mut chip_num = 0;
    let mut num_non_plugin_slots = 0;
    for (set_id, set) in config.chip_sets.iter().enumerate() {
        if set.chips.is_empty() {
            return Err(Error::NoChips { id: set_id });
        }

        // FirmwareConfig only supported from 0.6.0 firmware onwards
        #[allow(clippy::collapsible_if)]
        if set.firmware_overrides.is_some() {
            if version < &crate::MIN_FIRMWARE_OVERRIDES_VERSION {
                return Err(Error::FirmwareTooOld {
                    feat: "firmware overrides",
                    version: *version,
                    minimum: crate::MIN_FIRMWARE_OVERRIDES_VERSION,
                });
            }
        }

        if set.chips.len() > 1 {
            if set.set_type == ChipSetType::Single {
                return Err(Error::TooManyChips {
                    id: set_id,
                    expected: 1,
                    actual: set.chips.len(),
                });
            }

            if set.chips.len() > 3 && set.set_type == ChipSetType::Multi {
                return Err(Error::TooManyChips {
                    id: set_id,
                    expected: 3,
                    actual: set.chips.len(),
                });
            }

            #[allow(clippy::collapsible_if)]
            if set.set_type == ChipSetType::Banked {
                if set.chips.len() > 4 {
                    return Err(Error::TooManyChips {
                        id: set_id,
                        expected: 4,
                        actual: set.chips.len(),
                    });
                }
            }
        }

        let standby = set
            .firmware_overrides
            .as_ref()
            .is_some_and(FirmwareConfig::standby);
        // A slot has an image from every chip's file or no image at all.
        if standby
            && set.chips.iter().any(|chip| chip.file.is_empty())
            && set.chips.iter().any(|chip| !chip.file.is_empty())
        {
            return Err(Error::InvalidConfig {
                error: format!(
                    "Standby chip set {set_id} must have a file for every chip or for none"
                ),
            });
        }

        let mut is_plugin = false;
        for chip in set.chips.iter() {
            let chip0 = &set.chips[0];

            // Check chip_type is supported
            if !supported_chip_types.contains(&chip.chip_type.resolved()) {
                // The builder for the target firmware cannot serve this chip
                // type, but another generation of builder may be able to - a
                // 23C1001 needs V2, so a V1 target lands here.  Where that is
                // the case, and the target firmware simply predates the chip
                // type, name the firmware version required instead of claiming
                // the tool does not know the chip at all.  Gated on the other
                // builder being reachable for this MCU, so an STM32 build is
                // not pointed at a firmware version that will only ever exist
                // for the RP2350.
                if let Some(min_version) =
                    chip.chip_type.resolved().min_supported_firmware_version()
                    && version < &min_version
                    && chip_type_servable_by_tool(chip.chip_type.resolved(), mcu_family)
                {
                    return Err(Error::FirmwareTooOld {
                        feat: chip.chip_type.resolved().name(),
                        version: *version,
                        minimum: min_version,
                    });
                }
                return Err(Error::UnsupportedToolChipType {
                    chip_type: chip.chip_type.resolved(),
                });
            }

            // Check chip type is supported for this version of firmware
            if let Some(min_version) = chip.chip_type.resolved().min_supported_firmware_version() {
                if version < &min_version {
                    return Err(Error::FirmwareTooOld {
                        feat: chip.chip_type.resolved().name(),
                        version: *version,
                        minimum: min_version,
                    });
                }
            } else {
                return Err(Error::UnsupportedToolChipType {
                    chip_type: chip.chip_type.resolved(),
                });
            }

            if chip.plugin.is_some() {
                check_named_plugin(chip, chip_num)?;
            }

            let file_optional = match chip.chip_type.resolved().chip_function() {
                ChipFunction::Ram => true,
                ChipFunction::Rom => standby,
                ChipFunction::Plugin => chip.plugin.is_some(),
            };
            if chip.file.is_empty() && !file_optional {
                return Err(Error::InvalidConfig {
                    error: format!("Chip {} file name is empty", chip_num),
                });
            }

            // Check all Chips in a bank are same type
            if set.set_type == ChipSetType::Banked
                && chip.chip_type.resolved() != chip0.chip_type.resolved()
            {
                return Err(Error::InvalidConfig {
                    error: format!(
                        "All Chips in a banked set must be of the same type ({} != {})",
                        chip.chip_type.resolved().name(),
                        chip0.chip_type.resolved().name()
                    ),
                });
            }

            // Validate location if present
            if let Some(location) = &chip.location {
                if location.length == 0 {
                    return Err(Error::InvalidConfig {
                        error: format!("Chip {} location length must be non-zero", chip_num),
                    });
                }

                if location.start.checked_add(location.length).is_none() {
                    return Err(Error::InvalidConfig {
                        error: format!("Chip {} location start + length overflows", chip_num),
                    });
                }
            }

            // Check for plugins on Ice (not supported)
            if chip.chip_type.resolved().is_plugin() {
                if matches!(mcu_family, Family::Stm32f4) {
                    return Err(Error::InvalidConfig {
                        error: format!("Plugins are not supported on Ice (Chip {})", chip_num),
                    });
                }
                is_plugin = true;
            }

            if chip.chip_type.resolved() == ChipType::SystemPlugin && set_id != 0 {
                return Err(Error::InvalidConfig {
                    error: "System plugins must be in the first slot".to_string(),
                });
            }
            if chip.chip_type.resolved() == ChipType::UserPlugin {
                if set_id != 1 {
                    return Err(Error::InvalidConfig {
                        error: "User plugins must be in the second slot".to_string(),
                    });
                } else {
                    if config.chip_sets[0].chips[0].chip_type.resolved() != ChipType::SystemPlugin {
                        return Err(Error::InvalidConfig {
                            error: "User plugins must be in the second slot, and the first slot must be a system plugin".to_string()
                        });
                    }
                }
            }

            chip_num += 1;
        }

        if !is_plugin {
            num_non_plugin_slots += 1;
        }
    }

    Ok(num_non_plugin_slots)
}

// A published release is the whole image, so nothing that locates or
// reshapes a file applies.
fn check_named_plugin(chip: &ChipConfig, chip_num: usize) -> Result<()> {
    if !matches!(
        chip.chip_type.resolved(),
        ChipType::SystemPlugin | ChipType::UserPlugin
    ) {
        return Err(Error::InvalidConfig {
            error: format!(
                "Chip {chip_num} can't be both a {} and a plugin",
                chip.chip_type.raw()
            ),
        });
    }

    let conflict = if !chip.file.is_empty() {
        Some("file")
    } else if chip.extract.is_some() {
        Some("extract")
    } else if chip.location.is_some() {
        Some("location")
    } else if !chip.format.is_binary() {
        Some("format")
    } else if !chip.transform.is_empty() {
        Some("transform")
    } else {
        None
    };
    if let Some(field) = conflict {
        return Err(Error::InvalidConfig {
            error: format!("Chip {chip_num} has both plugin and {field}"),
        });
    }

    Ok(())
}

/// V1 CS validation — validates cs1/cs2/cs3 for all chip sets.
/// Behaviour is identical to pre-split check_chip_sets; ce/oe are not
/// configurable in V1 and are treated as always Ignore.
pub(crate) fn check_cs_v1(config: &Config) -> Result<()> {
    let mut chip_num = 0usize;

    for set in config.chip_sets.iter() {
        for chip in set.chips.iter() {
            // Check that required CS lines are specified
            for line in chip.chip_type.resolved().control_lines() {
                let cs = match line.name {
                    "cs1" => chip.cs1,
                    "cs2" => chip.cs2,
                    "cs3" => chip.cs3,
                    // V1 does not configure ce/oe — treat as always active
                    "ce" | "oe" => Some(CsLogic::Ignore),
                    "write" | "byte" | "busy" => Some(CsLogic::Ignore),
                    _ => {
                        return Err(Error::InvalidConfig {
                            error: format!("Unknown control line {}", line.name),
                        });
                    }
                };
                if cs.is_none() {
                    return Err(Error::MissingCsConfig {
                        chip_type: chip.chip_type.resolved(),
                        line: line.name,
                    });
                }
            }

            // Check that invalid CS lines are NOT specified
            let has_cs2 = chip
                .chip_type
                .resolved()
                .control_lines()
                .iter()
                .any(|line| line.name == "cs2");
            let has_cs3 = chip
                .chip_type
                .resolved()
                .control_lines()
                .iter()
                .any(|line| line.name == "cs3");

            if chip.cs2.is_some() && !has_cs2 {
                return Err(Error::InvalidConfig {
                    error: format!(
                        "CS2 specified for Chip type {} which does not use CS2",
                        chip.chip_type.resolved().name()
                    ),
                });
            }
            if chip.cs3.is_some() && !has_cs3 {
                return Err(Error::InvalidConfig {
                    error: format!(
                        "CS3 specified for Chip type {} which does not use CS3",
                        chip.chip_type.resolved().name()
                    ),
                });
            }

            let cs1_active = chip.cs1.is_some() && chip.cs1.unwrap() != CsLogic::Ignore;
            let cs2_active = chip.cs2.is_some() && chip.cs2.unwrap() != CsLogic::Ignore;
            let cs3_active = chip.cs3.is_some() && chip.cs3.unwrap() != CsLogic::Ignore;

            // CS1 cannot be Ignore if CS2/CS3 are active
            if !cs1_active && (cs2_active || cs3_active) {
                return Err(Error::InvalidConfig {
                    error: "CS1 cannot be ignore when CS2 or CS3 are active".to_string(),
                });
            }
            // CS2 cannot be Ignore if CS3 is active
            if !cs2_active && cs3_active {
                return Err(Error::InvalidConfig {
                    error: "CS2 cannot be ignore when CS3 is active".to_string(),
                });
            }

            // Check that the correct CS lines are specified for the Chip type
            let mut required_cs_lines: BTreeSet<&str> = chip
                .chip_type
                .resolved()
                .control_lines()
                .iter()
                .filter(|line| matches!(line.name, "cs1" | "cs2" | "cs3"))
                .map(|line| line.name)
                .collect();
            // V1 special case: 27C080 has no CS lines but we treat A19 as CS1
            // so it can switch between two One ROMs each serving half.
            if chip.chip_type.resolved() == ChipType::Chip27C080 {
                required_cs_lines.insert("cs1");
            }

            let specified_cs_lines: BTreeSet<&str> = {
                let mut lines = BTreeSet::new();
                if chip.cs1.is_some() {
                    lines.insert("cs1");
                }
                if chip.cs2.is_some() {
                    lines.insert("cs2");
                }
                if chip.cs3.is_some() {
                    lines.insert("cs3");
                }
                lines
            };

            if required_cs_lines != specified_cs_lines {
                return Err(Error::InvalidConfig {
                    error: format!(
                        "Chip type {} requires CS lines {:?}, but specified CS lines are {:?}",
                        chip.chip_type.resolved().name(),
                        required_cs_lines,
                        specified_cs_lines
                    ),
                });
            }

            // Check no extra CS lines specified
            for line in &["cs1", "cs2", "cs3"] {
                if !required_cs_lines.contains(line) && specified_cs_lines.contains(line) {
                    return Err(Error::InvalidConfig {
                        error: format!(
                            "Chip type {} does not use {}, but it is specified",
                            chip.chip_type.resolved().name(),
                            line
                        ),
                    });
                }
            }

            if set.chips.len() == 1 {
                // Single-chip sets: no CS line may be Ignore
                for line in &["cs1", "cs2", "cs3"] {
                    let cs = match *line {
                        "cs1" => &chip.cs1,
                        "cs2" => &chip.cs2,
                        "cs3" => &chip.cs3,
                        _ => unreachable!(),
                    };
                    #[allow(clippy::collapsible_if)]
                    if let Some(cs_logic) = cs {
                        if *cs_logic == CsLogic::Ignore {
                            return Err(Error::InvalidConfig {
                                error: format!(
                                    "{} cannot be ignore for single-ROM sets (Chip {})",
                                    line.to_uppercase(),
                                    chip_num
                                ),
                            });
                        }
                    }
                }
            } else {
                // For multi ROM sets, CS1 must be active
                if set.set_type == ChipSetType::Multi && !cs1_active {
                    return Err(Error::InvalidConfig {
                        error: format!(
                            "CS1 cannot be ignore for multi-ROM sets (Chip {})",
                            chip_num
                        ),
                    });
                }
            }

            chip_num += 1;
        }

        // CS polarity consistency across chips in multi/banked sets
        #[allow(clippy::collapsible_if)]
        if set.set_type == ChipSetType::Multi || set.set_type == ChipSetType::Banked {
            if set.chips.len() > 1 {
                let first_cs1 = set.chips[0].cs1;
                let first_cs2 = set.chips[0].cs2;
                let first_cs3 = set.chips[0].cs3;

                for (idx, rom) in set.chips.iter().enumerate().skip(1) {
                    if rom.cs1 != first_cs1 || rom.cs2 != first_cs2 || rom.cs3 != first_cs3 {
                        if (rom.cs2 != first_cs2)
                            && let Some(cs) = rom.cs2
                            && (cs == CsLogic::Ignore)
                        {
                            // Ignore difference if cs2 is ignore
                            continue;
                        }
                        return Err(Error::InvalidConfig {
                            error: format!(
                                "{:?} set requires all ROMs to have identical CS configuration. \
                                 ROM 0 has cs1={:?}/cs2={:?}/cs3={:?}, but ROM {} has \
                                 cs1={:?}/cs2={:?}/cs3={:?}",
                                set.set_type,
                                first_cs1,
                                first_cs2,
                                first_cs3,
                                idx,
                                rom.cs1,
                                rom.cs2,
                                rom.cs3
                            ),
                        });
                    }
                }
            }
        }
    }

    Ok(())
}

/// V2 CS/CE/OE validation.
///
/// Handles:
/// - ce/oe override fields (only valid for chip types that have those lines)
/// - CS lines against the chip type: configurable lines must be specified,
///   fixed lines must not have their polarity stated
/// - allow_cs_ignore flag and the ignore permission rules:
///   (a) chips[1+] in a multi-ROM set — implicit free pass
///   (b) lines with allow_ignore in chip_types.json — implicit free pass
///   (c) all other cases — require allow_cs_ignore on ChipConfig
/// - Polarity consistency across chips in multi/banked sets
pub(crate) fn check_cs_v2(config: &Config) -> Result<()> {
    use onerom_config::chip::ControlLineType;

    for (set_id, set) in config.chip_sets.iter().enumerate() {
        // Plugin sets have no CS lines — skip
        if set.chips.iter().all(|c| c.chip_type.resolved().is_plugin()) {
            continue;
        }

        for (chip_idx, chip) in set.chips.iter().enumerate() {
            if chip.chip_type.resolved().is_plugin() {
                continue;
            }

            let is_multi_secondary = set.set_type == ChipSetType::Multi && chip_idx > 0;

            // ---- ce/oe fields only valid for chip types that have those lines ----
            let has_ce = chip
                .chip_type
                .resolved()
                .control_lines()
                .iter()
                .any(|l| l.name == "ce");
            let has_oe = chip
                .chip_type
                .resolved()
                .control_lines()
                .iter()
                .any(|l| l.name == "oe");

            if chip.ce.is_some() && !has_ce {
                return Err(Error::InvalidConfig {
                    error: format!(
                        "ce specified for chip type {} which has no /CE line (set {}, chip {})",
                        chip.chip_type.resolved().name(),
                        set_id,
                        chip_idx
                    ),
                });
            }
            if chip.oe.is_some() && !has_oe {
                return Err(Error::InvalidConfig {
                    error: format!(
                        "oe specified for chip type {} which has no /OE line (set {}, chip {})",
                        chip.chip_type.resolved().name(),
                        set_id,
                        chip_idx
                    ),
                });
            }

            // ---- Both CE and OE may not both be Ignore ----
            let ce_logic = chip.ce.unwrap_or(CsLogic::ActiveLow);
            let oe_logic = chip.oe.unwrap_or(CsLogic::ActiveLow);
            if has_ce && has_oe && ce_logic == CsLogic::Ignore && oe_logic == CsLogic::Ignore {
                return Err(Error::InvalidConfig {
                    error: format!(
                        "Both CE and OE cannot be Ignore simultaneously for chip type {} \
                         (set {}, chip {})",
                        chip.chip_type.resolved().name(),
                        set_id,
                        chip_idx
                    ),
                });
            }

            // ---- Validate each CS line against the chip type ----
            //
            // A CS line's polarity is either mask-programmed at manufacture
            // (Configurable — the user must state it, there is no default) or
            // fixed by the silicon (FixedActiveLow/FixedActiveHigh — the user
            // must not state it). `Ignore` is not a polarity: it says this One
            // ROM does not monitor the line, so it remains available on fixed
            // lines and is policed by the allow_cs_ignore rules below.
            //
            // A chip whose address space exceeds MAX_IMAGE_SIZE has no cs1
            // control line, but requires cs1 to select which half of it this
            // One ROM serves - cs1 there names the excess top address line,
            // not a pin. Derived from the chip type's address line count
            // rather than named explicitly, so any future oversized chip type
            // works without touching this. See `requires_half_select_cs1`.
            let half_select_cs1 = requires_half_select_cs1(&chip.chip_type.resolved());
            let cs_values = [
                ("cs1", chip.cs1),
                ("cs2", chip.cs2),
                ("cs3", chip.cs3),
                ("cs4", chip.cs4),
            ];

            for (name, user) in cs_values {
                let spec = chip
                    .chip_type
                    .resolved()
                    .control_lines()
                    .iter()
                    .find(|l| l.name == name);
                let virtual_cs1 = half_select_cs1 && name == "cs1";

                match (spec, user) {
                    // Line the chip doesn't have.
                    (None, Some(_)) if !virtual_cs1 => {
                        return Err(Error::InvalidConfig {
                            error: format!(
                                "{} specified for chip type {} which does not use it \
                                 (set {}, chip {})",
                                name.to_uppercase(),
                                chip.chip_type.resolved().name(),
                                set_id,
                                chip_idx
                            ),
                        });
                    }
                    // Oversized chip's half-select.
                    (None, None) if virtual_cs1 => {
                        return Err(Error::InvalidConfig {
                            error: format!(
                                "Chip type {} requires cs1 (the half-select) to be \
                                 specified (set {}, chip {})",
                                chip.chip_type.resolved().name(),
                                set_id,
                                chip_idx
                            ),
                        });
                    }
                    // Configurable polarity: the user must state it.
                    (Some(s), None) if s.line_type == ControlLineType::Configurable => {
                        return Err(Error::InvalidConfig {
                            error: format!(
                                "Chip type {} requires configurable CS line {} to be \
                                 specified (set {}, chip {})",
                                chip.chip_type.resolved().name(),
                                name,
                                set_id,
                                chip_idx
                            ),
                        });
                    }
                    // Fixed polarity: the user must not state it.
                    (Some(s), Some(logic))
                        if s.line_type != ControlLineType::Configurable
                            && logic != CsLogic::Ignore =>
                    {
                        return Err(Error::InvalidConfig {
                            error: format!(
                                "{} polarity is fixed by chip type {} and only 'ignore' \
                                 can be configured (set {}, chip {})",
                                name.to_uppercase(),
                                chip.chip_type.resolved().name(),
                                set_id,
                                chip_idx
                            ),
                        });
                    }
                    _ => {}
                }
            }

            // ---- Ignore permission check ----
            //
            // Ignore is implicitly permitted:
            //   (a) for any line on a multi-ROM secondary chip (chips[1+])
            //   (b) for lines with allow_ignore: true in chip_types.json
            //
            // All other uses of Ignore require allow_cs_ignore on ChipConfig.
            let check_ignore = |line_name: &str, logic: CsLogic| -> Result<()> {
                if logic != CsLogic::Ignore {
                    return Ok(());
                }
                // (a) secondary chip in multi set
                if is_multi_secondary {
                    return Ok(());
                }
                // (b) per-line allow_ignore in chip_types.json
                let line_spec = chip
                    .chip_type
                    .resolved()
                    .control_lines()
                    .iter()
                    .find(|l| l.name == line_name);
                if line_spec.is_some_and(|l| l.allow_ignore) {
                    return Ok(());
                }
                // (c) explicit user opt-in
                if chip.allow_cs_ignore {
                    return Ok(());
                }
                Err(Error::InvalidConfig {
                    error: format!(
                        "{} is set to Ignore for chip type {} (set {}, chip {}) but \
                         allow_cs_ignore is not set. Ignoring a control line can cause \
                         bus contention — set allow_cs_ignore: true to confirm this is \
                         intentional.",
                        line_name.to_uppercase(),
                        chip.chip_type.resolved().name(),
                        set_id,
                        chip_idx
                    ),
                })
            };

            for (name, user) in cs_values {
                if let Some(logic) = user {
                    check_ignore(name, logic)?;
                }
            }
            if has_ce {
                check_ignore("ce", ce_logic)?;
            }
            if has_oe {
                check_ignore("oe", oe_logic)?;
            }

            // ---- CS ordering rules for configurable-CS chips ----
            // When allow_cs_ignore is NOT set, the natural expectation is that
            // CS lines are used from CS1 outward — e.g. CS1 only, or CS1+CS2,
            // or CS1+CS2+CS3. Any other ordering (e.g. CS1 ignored but CS2
            // active) must be explicitly opted into with allow_cs_ignore.
            // Multi secondary chips are exempt (they may ignore any combination).
            if !has_ce && !has_oe && !is_multi_secondary && !chip.allow_cs_ignore {
                let cs1_active = chip.cs1.is_some_and(|l| l != CsLogic::Ignore);
                let cs2_active = chip.cs2.is_some_and(|l| l != CsLogic::Ignore);
                let cs3_active = chip.cs3.is_some_and(|l| l != CsLogic::Ignore);
                let cs4_active = chip.cs4.is_some_and(|l| l != CsLogic::Ignore);

                if !cs1_active && (cs2_active || cs3_active || cs4_active) {
                    return Err(Error::InvalidConfig {
                        error: alloc::format!(
                            "CS1 cannot be Ignore when CS2, CS3 or CS4 are active for chip \
                             type {} (set {}, chip {}) unless allow_cs_ignore is set",
                            chip.chip_type.resolved().name(),
                            set_id,
                            chip_idx
                        ),
                    });
                }
                if !cs2_active && (cs3_active || cs4_active) {
                    return Err(Error::InvalidConfig {
                        error: alloc::format!(
                            "CS2 cannot be Ignore when CS3 or CS4 are active for chip type {} \
                             (set {}, chip {}) unless allow_cs_ignore is set",
                            chip.chip_type.resolved().name(),
                            set_id,
                            chip_idx
                        ),
                    });
                }
                if !cs3_active && cs4_active {
                    return Err(Error::InvalidConfig {
                        error: alloc::format!(
                            "CS3 cannot be Ignore when CS4 is active for chip type {} \
                             (set {}, chip {}) unless allow_cs_ignore is set",
                            chip.chip_type.resolved().name(),
                            set_id,
                            chip_idx
                        ),
                    });
                }
            }
        }

        // ---- Multi set consistency validation ----
        //
        // A Multi set serves several chips through One ROM's per-chip select
        // mechanism: chip[0] (the primary) sits in the socket and is served via
        // its own control lines; chips[1+] (the secondaries) are each fly-leaded
        // to an X header pin by a single select line.
        //
        // `derive_multi_cs_config` (v2::multi_cs_config) builds the serving
        // config from chip[0]'s control lines — the set's line "universe" — then
        // reads chips[1]'s logic to pick which of those lines is the per-chip
        // select and to classify chip[0]'s remaining lines as commoned (active on
        // chip[0] too) or ignored. This validation mirrors that model so it
        // accepts exactly the sets the deriver can serve; anchoring on chip[0]
        // (not chip[1]) makes the result independent of secondary ordering.
        //
        // Only the Ignore/not-Ignore distinction matters here, so the ActiveLow
        // default used for unspecified lines is safe even where the real polarity
        // is fixed active-high (the line is active either way).
        if set.set_type == ChipSetType::Multi && set.chips.len() >= 2 {
            let is_control =
                |name: &str| matches!(name, "ce" | "oe" | "cs1" | "cs2" | "cs3" | "cs4");
            let line_logic = |chip: &ChipConfig, name: &str| -> CsLogic {
                match name {
                    "ce" => chip.ce.unwrap_or(CsLogic::ActiveLow),
                    "oe" => chip.oe.unwrap_or(CsLogic::ActiveLow),
                    "cs1" => chip.cs1.unwrap_or(CsLogic::ActiveLow),
                    "cs2" => chip.cs2.unwrap_or(CsLogic::ActiveLow),
                    "cs3" => chip.cs3.unwrap_or(CsLogic::ActiveLow),
                    "cs4" => chip.cs4.unwrap_or(CsLogic::ActiveLow),
                    _ => CsLogic::ActiveLow,
                }
            };
            let control_names = |chip: &ChipConfig| -> alloc::vec::Vec<&'static str> {
                chip.chip_type
                    .resolved()
                    .control_lines()
                    .iter()
                    .map(|l| l.name)
                    .filter(|n| is_control(n))
                    .collect()
            };

            // chip[0]'s control lines are the set's line universe (matching
            // derive_multi_cs_config).
            let chip0 = &set.chips[0];
            let chip0_name = chip0.chip_type.resolved().name();
            let universe = control_names(chip0);
            let mut set_select: Option<&str> = None;

            for (idx, chip) in set.chips.iter().enumerate().skip(1) {
                let chip_name = chip.chip_type.resolved().name();
                let own = control_names(chip);

                // (1) A secondary is fly-leaded by exactly one select line; every
                //     other control line it has must be ignored.
                let active: alloc::vec::Vec<&str> = own
                    .iter()
                    .copied()
                    .filter(|&n| line_logic(chip, n) != CsLogic::Ignore)
                    .collect();
                if active.len() != 1 {
                    return Err(Error::InvalidConfig {
                        error: alloc::format!(
                            "Multi set secondary chips must have exactly one active control \
                             line (the per-chip select) and ignore the rest. Chip {} (set {}, \
                             chip {}) has {} active lines: {:?}",
                            chip_name,
                            set_id,
                            idx,
                            active.len(),
                            active
                        ),
                    });
                }
                let select = active[0];

                // (2) The select line must be one chip[0] also has: the deriver
                //     builds the CS layout from chip[0]'s control lines.
                if !universe.contains(&select) {
                    return Err(Error::InvalidConfig {
                        error: alloc::format!(
                            "Multi set secondary chip {} (set {}, chip {}) selects on control \
                             line '{}', which the primary chip {} does not have",
                            chip_name,
                            set_id,
                            idx,
                            select,
                            chip0_name
                        ),
                    });
                }

                // (3) The secondary must have every line chip[0] has, or the
                //     deriver — which reads each of chip[0]'s lines on the
                //     secondary — would treat a line the secondary's type lacks
                //     (defaulted active, not Ignore) as a second select.
                if let Some(missing) = universe.iter().copied().find(|u| !own.contains(u)) {
                    return Err(Error::InvalidConfig {
                        error: alloc::format!(
                            "Multi set secondary chip {} (set {}, chip {}) lacks control line \
                             '{}', which primary chip {} has. A secondary must have every \
                             control line of the primary",
                            chip_name,
                            set_id,
                            idx,
                            missing,
                            chip0_name
                        ),
                    });
                }

                // (4) All secondaries must select the same line: the deriver
                //     reads only chip[1] to fix the set's per-chip select.
                match set_select {
                    None => set_select = Some(select),
                    Some(first) if first != select => {
                        return Err(Error::InvalidConfig {
                            error: alloc::format!(
                                "Multi set secondary chips must all use the same per-chip \
                                 select line. Chip {} (set {}, chip {}) selects on '{}', but an \
                                 earlier secondary selects on '{}'",
                                chip_name,
                                set_id,
                                idx,
                                select,
                                first
                            ),
                        });
                    }
                    Some(_) => {}
                }
            }

            // (5) chip[0] must not ignore the per-chip select line: that line is
            //     chip[0]'s own primary CS.
            if let Some(select) = set_select
                && line_logic(chip0, select) == CsLogic::Ignore
            {
                return Err(Error::InvalidConfig {
                    error: alloc::format!(
                        "Multi set primary chip {} (set {}) must not ignore '{}', the per-chip \
                         select line for this set",
                        chip0_name,
                        set_id,
                        select
                    ),
                });
            }
        }

        // ---- CS polarity consistency for Banked sets only ----
        //
        // All chips in a Banked set share the same physical CS line on the board,
        // so they must agree on its polarity: the same voltage level can't be
        // simultaneously "active" for one bank and "inactive" for another.
        //
        // Multi sets are exempt: each chip's per-chip select is a different
        // physical GPIO (chip[0] uses CS1/CE/OE, chips[1+] use X1/X2 fly-leads).
        // Those are independent signals with independent GpioOverInvert handling,
        // so there is no physical requirement for their polarities to match.
        if set.set_type == ChipSetType::Banked && set.chips.len() > 1 {
            let primary = cs_primary_polarity(&set.chips[0]);
            for chip in set.chips.iter().skip(1) {
                let polarity = cs_primary_polarity(chip);
                if polarity != primary {
                    return Err(Error::InconsistentCsLogic {
                        first: primary.unwrap_or(CsLogic::ActiveLow),
                        other: polarity.unwrap_or(CsLogic::ActiveLow),
                    });
                }
            }
        }
    }

    Ok(())
}

/// Returns the polarity of the primary chip-select line for a chip.
///
/// For CE/OE chips: the non-Ignore line (CE takes precedence if both active).
/// For configurable-CS chips: cs1.
pub(crate) fn cs_primary_polarity(chip: &ChipConfig) -> Option<CsLogic> {
    let has_ce = chip
        .chip_type
        .resolved()
        .control_lines()
        .iter()
        .any(|l| l.name == "ce");
    if has_ce {
        let ce = chip.ce.unwrap_or(CsLogic::ActiveLow);
        let oe = chip.oe.unwrap_or(CsLogic::ActiveLow);
        if ce != CsLogic::Ignore {
            Some(ce)
        } else {
            Some(oe)
        }
    } else {
        chip.cs1
    }
}

pub(crate) fn file_specs(
    config: &Config,
    file_id_map: &BTreeMap<usize, usize>,
) -> alloc::vec::Vec<FileSpec> {
    let mut specs = alloc::vec::Vec::new();
    let mut seen_files: BTreeMap<(String, Option<String>), usize> = BTreeMap::new();
    let mut rom_id = 0;

    for (chip_set_num, chip_set) in config.chip_sets.iter().enumerate() {
        for rom in &chip_set.chips {
            if rom.file.is_empty() {
                rom_id += 1;
                continue;
            }
            let key = (rom.file.clone(), rom.extract.clone());
            let file_id = *file_id_map.get(&rom_id).unwrap();

            seen_files.entry(key).or_insert_with(|| {
                specs.push(FileSpec {
                    id: file_id,
                    description: rom.description.clone(),
                    source: rom.file.clone(),
                    extract: rom.extract.clone(),
                    size_handling: rom.size_handling.clone(),
                    format: rom.format,
                    load_address: rom.load_address,
                    chip_type: rom.chip_type.resolved(),
                    rom_size: rom.chip_type.resolved().size_bytes(),
                    cs1: rom.cs1,
                    cs2: rom.cs2,
                    cs3: rom.cs3,
                    cs4: rom.cs4,
                    ce: rom.ce,
                    oe: rom.oe,
                    set_id: chip_set_num,
                    set_type: chip_set.set_type,
                    set_description: chip_set.description.clone(),
                });
                file_id
            });

            rom_id += 1;
        }
    }

    specs
}

pub(crate) fn add_file(
    files: &mut BTreeMap<usize, alloc::vec::Vec<u8>>,
    file: FileData,
    file_id_map: &BTreeMap<usize, usize>,
) -> Result<()> {
    if files.contains_key(&file.id) {
        return Err(Error::DuplicateFile { id: file.id });
    }

    let total_files = total_file_count(file_id_map);
    if file.id >= total_files {
        return Err(Error::InvalidFile {
            id: file.id,
            total: total_files,
        });
    }

    files.insert(file.id, file.data);
    Ok(())
}

pub(crate) fn licenses(
    config: &Config,
    licenses: &mut BTreeMap<usize, License>,
) -> alloc::vec::Vec<License> {
    let mut licenses_vec = alloc::vec::Vec::new();

    let mut license_id = 0;
    let mut rom_id = 0;
    for chip_set in config.chip_sets.iter() {
        for rom in &chip_set.chips {
            if let Some(ref url) = rom.license {
                let license = License::new(license_id, rom_id, url.clone());
                licenses_vec.push(license.clone());
                licenses.insert(license_id, license);
                license_id += 1;
            }
            rom_id += 1;
        }
    }

    licenses_vec
}

pub(crate) fn accept_license(
    licenses: &mut BTreeMap<usize, License>,
    license: &License,
) -> Result<()> {
    let own_license = licenses
        .get_mut(&license.id)
        .ok_or(Error::InvalidLicense { id: license.id })?;

    own_license.validated = true;
    Ok(())
}

pub(crate) fn total_file_count(file_id_map: &BTreeMap<usize, usize>) -> usize {
    file_id_map.values().collect::<BTreeSet<_>>().len()
}

/// Build config description
///
/// Returns a string like:
///
/// No multi-set/banked ROMS:
///
/// ```text
/// Name of config
/// --------------
///
/// Description of config
///
/// Detailed description
///
/// Images:
/// 0: Image 0
/// 1: Image 1
///
/// Notes```
///
/// Multi-set/banked ROMs:
///
/// ```text
/// Description of config
///
/// Detailed description
///
/// Sets:
/// 0: Image 0
/// 1: Image 1
///
/// Notes```
pub(crate) fn description(
    config: &Config,
    num_chip_sets: usize,
    num_roms: usize,
    select: Option<&ImageSelect>,
) -> String {
    let mut desc = String::new();

    if let Some(name) = config.name.as_ref() {
        desc.push_str(name);
        desc.push('\n');
        desc.push_str(&"-".repeat(name.len()));
        desc.push_str("\n\n");
    }

    desc.push_str(&config.description);
    desc.push_str("\n\n");

    if let Some(detail) = &config.detail {
        desc.push_str(detail);
        desc.push_str("\n\n");
    }

    if let Some(select) = select
        && !select.reserved.is_empty()
    {
        desc.push_str(&format!("Reserved pins: {}\n\n", select.reserved));
    }

    let multi_chip_sets = if num_chip_sets == num_roms {
        desc.push_str("Images:");
        false
    } else {
        desc.push_str("Sets:");
        true
    };
    desc.push('\n');

    // Index width, so the jumper marks line up from row to row.
    let width = select
        .filter(|select| select.annotated())
        .map_or(0, |_| num_chip_sets.saturating_sub(1).to_string().len());
    if let Some(letters) = select.and_then(|select| select.letters(width)) {
        desc.push_str(&letters);
        desc.push('\n');
    }

    let mut none = true;
    for (ii, set) in config.chip_sets.iter().enumerate() {
        none = false;
        desc.push_str(&format!("{ii:>width$}:"));
        let row = select.and_then(|select| select.row(ii, set));
        let boot_slot = match config.boot_slot {
            Some(boot_slot) if usize::from(boot_slot) == ii => " (boot slot)",
            _ => "",
        };
        if let Some((marks, _)) = &row
            && !marks.is_empty()
        {
            desc.push_str(&format!(" {marks} "));
        }
        if multi_chip_sets {
            desc.push_str(&format!(" {:?}", set.set_type));
            if let Some(ref set_desc) = set.description {
                desc.push_str(&format!(", {set_desc}"));
            }
            if let Some((_, words)) = &row {
                desc.push_str(&format!("  {words}"));
            }
            desc.push_str(boot_slot);
            desc.push('\n');
        } else {
            desc.push(' ');
        }

        for (jj, rom) in set.chips.iter().enumerate() {
            if multi_chip_sets {
                desc.push_str(&format!("  {jj}: "));
            }
            if let Some(rom_desc) = &rom.description {
                desc.push_str(rom_desc);
            } else {
                desc.push_str(rom.file_for_display());
            }
            if !multi_chip_sets && let Some((_, words)) = &row {
                desc.push_str(&format!("  {words}"));
            }
            if !multi_chip_sets {
                desc.push_str(boot_slot);
            }
            desc.push('\n');
        }
    }

    if none {
        desc.push_str("  None\n");
    }

    if let Some(line) = select.and_then(ImageSelect::footer) {
        desc.push_str(&line);
        desc.push('\n');
    }

    if let Some(notes) = &config.notes {
        desc.push('\n');
        desc.push_str(notes);
    } else {
        desc.pop();
    }

    desc
}

/// The image select jumpers for each image of a config on a board.
pub(crate) struct ImageSelect {
    reserved: ReservedPins,
    /// The image select pins read by the firmware, lowest bit first.
    read: alloc::vec::Vec<HeaderPin>,
    header: Option<&'static [HeaderColumn]>,
    /// How many plugin sets come before the images.
    plugins: usize,
    images: usize,
    turbo_boot: bool,
    boot_slot: Option<u8>,
}

impl ImageSelect {
    fn new(config: &Config, board: Board, reserved: ReservedPins) -> Self {
        let plugins = config
            .chip_sets
            .iter()
            .filter(|set| set.is_plugin())
            .count();
        Self {
            reserved,
            read: reserved.select_pins_read(&board).collect(),
            header: board.jumper_header().map(|header| header.columns),
            plugins,
            images: config.chip_sets.len() - plugins,
            turbo_boot: config.turbo_boot,
            boot_slot: config.boot_slot,
        }
    }

    /// Whether each image row shows its jumpers. The jumpers don't select the
    /// image with turbo boot or a boot slot, and a single image is served
    /// whatever they are.
    fn annotated(&self) -> bool {
        !self.turbo_boot && self.boot_slot.is_none() && self.images > 1
    }

    /// The header's columns by position, `None` where a column isn't
    /// populated. `None` where the header isn't drawn.
    fn columns(&self) -> Option<impl Iterator<Item = Option<&'static HeaderColumn>> + '_> {
        let header = self.header.filter(|_| self.annotated())?;
        let last = header.iter().map(|c| c.col).max().unwrap_or(0);
        Some((1..=last).map(move |col| {
            header.iter().find(|c| {
                c.col == col
                    && [Some(&c.row1), Some(&c.row2), c.row3.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|slot| !matches!(slot, HeaderSlot::NotPopulated))
            })
        }))
    }

    fn select_pins(column: &HeaderColumn) -> impl Iterator<Item = HeaderPin> + '_ {
        [Some(&column.row1), Some(&column.row2), column.row3.as_ref()]
            .into_iter()
            .flatten()
            .flat_map(|slot| {
                if let HeaderSlot::Roles(roles) = slot {
                    *roles
                } else {
                    &[]
                }
            })
            .filter_map(|role| {
                if let HeaderRole::Select(index) = role {
                    Some(HeaderPin::Select(*index))
                } else {
                    None
                }
            })
    }

    /// The line of image select pin letters, above the marks of rows with
    /// `width`-wide indexes.
    fn letters(&self, width: usize) -> Option<String> {
        let letters: alloc::vec::Vec<String> = self
            .columns()?
            .map(|column| {
                column
                    .and_then(|column| Self::select_pins(column).next())
                    .map_or(" ".to_string(), |pin| {
                        // SEL_A prints as A.
                        pin.silkscreen().to_string().split_off(4)
                    })
            })
            .collect();
        let line = format!("{:width$}   {}", "", letters.join(" "));
        Some(line.trim_end().to_string())
    }

    /// The marks and words for set `index`, or `None` where its row has
    /// neither.
    fn row(&self, index: usize, set: &ChipSetConfig) -> Option<(String, String)> {
        if !self.annotated() || set.is_plugin() {
            return None;
        }
        let image = index.checked_sub(self.plugins)?;
        if image >= 1 << self.read.len() {
            // Spaces the width of the marks keep the chip type in line.
            let blank = self
                .columns()
                .map(|columns| " ".repeat(2 * columns.count() + 1))
                .unwrap_or_default();
            return Some((blank, "cannot be selected by jumpers".to_string()));
        }
        let closed: alloc::vec::Vec<HeaderPin> = self
            .read
            .iter()
            .enumerate()
            .filter(|(bit, _)| image & (1 << bit) != 0)
            .map(|(_, pin)| *pin)
            .collect();

        let marks = self.columns().map(|columns| {
            let marks: alloc::vec::Vec<&str> = columns
                .map(|column| match column {
                    None => " ",
                    Some(column) if Self::select_pins(column).any(|pin| closed.contains(&pin)) => {
                        "\u{25AA}"
                    }
                    Some(_) => "\u{00B7}",
                })
                .collect();
            format!("[{}]", marks.join(" "))
        });

        let names: alloc::vec::Vec<String> = closed
            .iter()
            .map(|pin| pin.silkscreen().to_string())
            .collect();
        let words = match names.as_slice() {
            [] => "no image select jumpers".to_string(),
            [only] => format!("{only} jumpered"),
            [rest @ .., last] => format!("{} and {last} jumpered", rest.join(", ")),
        };
        Some((marks.unwrap_or_default(), words))
    }

    /// The line after the images with turbo boot or a single image.
    fn footer(&self) -> Option<String> {
        if self.turbo_boot && self.images > 0 {
            Some(format!(
                "Image select jumpers not read - turbo boot enabled. Image {} served.",
                self.boot_slot.map_or(self.plugins, usize::from)
            ))
        } else if self.images == 1 {
            Some("Single image so any image select jumper may be in any position.".to_string())
        } else {
            None
        }
    }
}

pub(crate) fn categories(config: &Config) -> alloc::vec::Vec<String> {
    let mut categories = alloc::vec::Vec::new();
    if let Some(cats) = &config.categories {
        for cat in cats {
            categories.push(cat.clone());
        }
    }
    categories
}

pub(crate) fn check_all_files_loaded(
    files: &BTreeMap<usize, alloc::vec::Vec<u8>>,
    total_file_count: usize,
) -> Result<()> {
    for ii in 0..total_file_count {
        if !files.contains_key(&ii) {
            return Err(Error::MissingFile { id: ii });
        }
    }
    Ok(())
}

pub(crate) fn check_all_licenses_validated(licenses: &BTreeMap<usize, License>) -> Result<()> {
    for (id, license) in licenses.iter() {
        if !license.validated {
            return Err(Error::UnvalidatedLicense { id: *id });
        }
    }
    Ok(())
}

// Before validate_plugins, which panics on a plugin chip without a file.
fn check_plugins_set(config: &Config) -> Result<()> {
    let unset = config
        .chip_sets
        .iter()
        .flat_map(|set| set.chips.iter())
        .find_map(|chip| chip.plugin.as_ref());
    match unset {
        Some(name) => Err(Error::InvalidConfig {
            error: format!(
                "Plugin '{name}' is referred to by name, which this tool doesn't support. \
                 Use the plugin's URL."
            ),
        }),
        None => Ok(()),
    }
}

pub(crate) fn validate_plugins(
    config: &Config,
    files: &BTreeMap<usize, alloc::vec::Vec<u8>>,
    file_id_map: &BTreeMap<usize, usize>,
    props: &FirmwareProperties,
) -> Result<()> {
    let Some(required_api_version) = plugin_api_version(props.version()) else {
        // This firmware doesn't support plugins. from_json has already checked that
        // the config doesn't have any.
        return Ok(());
    };
    let mut rom_id = 0;
    let mut system_plugin = None;
    let mut user_plugin = None;
    for set in config.chip_sets.iter() {
        for rom in set.chips.iter() {
            if matches!(
                rom.chip_type.resolved(),
                ChipType::SystemPlugin | ChipType::UserPlugin | ChipType::PioPlugin
            ) {
                let file_id = file_id_map.get(&rom_id).unwrap();
                let data = files.get(file_id).unwrap();

                if data.len() < 256 {
                    return Err(Error::InvalidPluginImage {
                        plugin_type: rom.chip_type.resolved(),
                        image_file: rom.file_for_display().to_string(),
                        error:
                            "Plugin image is smaller than the required plugin header (256 bytes)."
                                .to_string(),
                    });
                }

                if u32::from_le_bytes(data[0..4].try_into().unwrap()) != PLUGIN_MAGIC {
                    return Err(Error::InvalidPluginImage {
                        plugin_type: rom.chip_type.resolved(),
                        image_file: rom.file_for_display().to_string(),
                        error: "Invalid magic value in plugin header.".to_string(),
                    });
                }
                let api_version = u32::from_le_bytes(data[4..8].try_into().unwrap());
                if api_version != required_api_version {
                    return Err(Error::PluginForOtherFirmware {
                        plugin_type: rom.chip_type.resolved(),
                        image_file: rom.file_for_display().to_string(),
                        error: format!(
                            "The plugin API version is {api_version}. Firmware {} requires \
                             version {required_api_version}.",
                            props.version()
                        ),
                    });
                }

                let plugin_fw_major = u16::from_le_bytes([data[24], data[25]]);
                let plugin_fw_minor = u16::from_le_bytes([data[26], data[27]]);
                let plugin_fw_patch = u16::from_le_bytes([data[28], data[29]]);
                let plugin_fw_version =
                    FirmwareVersion::new(plugin_fw_major, plugin_fw_minor, plugin_fw_patch, 0);

                if plugin_fw_version > props.version() {
                    return Err(Error::PluginForOtherFirmware {
                        plugin_type: rom.chip_type.resolved(),
                        image_file: rom.file_for_display().to_string(),
                        error: format!(
                            "Plugin requires at least firmware version {} which is newer than \
                             the firmware version being built for ({})",
                            plugin_fw_version,
                            props.version()
                        ),
                    });
                }

                if matches!(rom.chip_type.resolved(), ChipType::SystemPlugin) {
                    system_plugin = Some((rom, data));
                } else if matches!(rom.chip_type.resolved(), ChipType::UserPlugin) {
                    user_plugin = Some((rom, data));
                }
            }
            rom_id += 1;
        }
    }

    let mut start = FLASH_CS0_BASE_ADDR + FlashRegions::new(props.version()).slots_start;
    for (plugin_type, plugin, size) in [
        (ChipType::SystemPlugin, system_plugin, SYSTEM_PLUGIN_SIZE),
        (ChipType::UserPlugin, user_plugin, USER_PLUGIN_SIZE),
    ] {
        let region = start..start + size as u32;
        start = region.end;
        if let Some((rom, data)) = plugin {
            check_boot_slot_addr(plugin_type, rom, data, region)?;
        }
    }
    Ok(())
}

fn check_boot_slot_addr(
    plugin_type: ChipType,
    rom: &ChipConfig,
    data: &[u8],
    region: core::ops::Range<u32>,
) -> Result<()> {
    if data[PLUGIN_HEADER_OVERRIDES1_OFFSET] & OVERRIDE1_BOOT_SLOT == 0 {
        return Ok(());
    }

    let offset = PLUGIN_HEADER_BOOT_SLOT_ADDR_OFFSET;
    let addr = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
    if region.contains(&addr) {
        return Ok(());
    }
    Err(Error::InvalidPluginImage {
        plugin_type,
        image_file: rom.file_for_display().to_string(),
        error: format!(
            "The plugin's boot slot address {addr:#010x} is outside the plugin's region. One \
             ROM would ignore it."
        ),
    })
}

/// Build `ChipSet`s (with `Chip`s, including loaded ROM image data) from
/// `config`, `files` and `file_id_map`.
///
/// Shared between v1 and v2. Any builder-specific pre-validation (e.g. v1's
/// Fire CPU-serve-mode checks) is the caller's responsibility, run
/// separately before calling this.
pub(crate) fn build_chip_sets(
    config: &Config,
    files: &BTreeMap<usize, alloc::vec::Vec<u8>>,
    file_id_map: &BTreeMap<usize, usize>,
    props: &FirmwareProperties,
) -> Result<alloc::vec::Vec<ChipSet>> {
    chip_sets_with(config, props, |chip_id, set, chip_config, cs_config| {
        let data = if let Some(&file_id) = file_id_map.get(&chip_id) {
            Some(files.get(&file_id).unwrap())
        } else {
            None
        };

        // A load address is only meaningful where records carry addresses.
        if chip_config.format.is_binary() && !chip_config.load_address.is_zero() {
            return Err(Error::LoadAddressWithBinary {
                filename: chip_config.filename(),
            });
        }

        // Decode a record-oriented image up front so `from_raw_rom_image`
        // still receives a flat binary image; its own SizeHandling then
        // reconciles the decoded image against the chip size (padding with
        // 0xFF rather than the raw-binary 0xAA).  Duplicate has no meaning
        // for an address-placed image.
        let no_duplicate = |format| {
            if matches!(chip_config.size_handling, SizeHandling::Duplicate) {
                return Err(Error::DuplicateUnsupportedForFormat {
                    filename: chip_config.filename(),
                    format,
                });
            }
            Ok(())
        };
        let load_address = chip_config.load_address.0;
        let (source, blank_byte) = match (chip_config.format, data) {
            (crate::FileFormat::IntelHex, Some(raw)) => {
                no_duplicate(crate::FileFormat::IntelHex)?;
                let decoded = crate::ihex::decode_ihex(raw, load_address).map_err(|source| {
                    Error::IntelHex {
                        filename: chip_config.filename(),
                        source,
                    }
                })?;
                (Some(decoded), UNWRITTEN_BYTE)
            }
            (crate::FileFormat::Srec, Some(raw)) => {
                no_duplicate(crate::FileFormat::Srec)?;
                let decoded =
                    crate::srec::decode_srec(raw, load_address).map_err(|source| Error::Srec {
                        filename: chip_config.filename(),
                        source,
                    })?;
                (Some(decoded), UNWRITTEN_BYTE)
            }
            _ => (None, PAD_BLANK_BYTE),
        };
        // Borrow the decoded image if present, otherwise the raw file bytes.
        let source: Option<&[u8]> = match &source {
            Some(decoded) => Some(decoded.as_slice()),
            None => data.map(|v| &**v),
        };

        let filename = chip_config.filename();
        let standby = set
            .firmware_overrides
            .as_ref()
            .is_some_and(FirmwareConfig::standby);

        match source {
            None if standby
                && chip_config.chip_type.resolved().chip_function() == ChipFunction::Rom =>
            {
                Chip::without_image(
                    chip_id,
                    filename,
                    chip_config.label.clone(),
                    &chip_config.chip_type,
                    cs_config,
                    chip_config.location,
                    &chip_config.transform,
                )
            }
            _ => Chip::from_raw_rom_image(
                chip_id,
                filename,
                chip_config.label.clone(),
                source,
                alloc::vec![0u8; chip_config.chip_type.resolved().size_bytes()],
                &chip_config.chip_type,
                cs_config,
                &chip_config.size_handling,
                blank_byte,
                chip_config.location,
                &chip_config.transform,
            ),
        }
    })
}

/// Build `ChipSet`s from `config`, each chip made by `chip` from its index,
/// its set's config, its config and its resolved control lines.
fn chip_sets_with(
    config: &Config,
    props: &FirmwareProperties,
    mut chip: impl FnMut(usize, &ChipSetConfig, &ChipConfig, CsConfig) -> Result<Chip>,
) -> Result<alloc::vec::Vec<ChipSet>> {
    let mut chip_sets = alloc::vec::Vec::new();
    let mut chip_id = 0;

    for (set_id, chip_set_config) in config.chip_sets.iter().enumerate() {
        let mut set_roms = alloc::vec::Vec::new();

        for chip_config in &chip_set_config.chips {
            // Resolve the chip's control line configuration against its chip
            // type: fixed-polarity CS lines take their polarity from the
            // silicon, configurable ones from the user, and chip types with no
            // CS lines at all fall through to CE/OE.
            let cs_config = CsConfig::from_chip_type(
                &chip_config.chip_type.resolved(),
                chip_config.cs1,
                chip_config.cs2,
                chip_config.cs3,
                chip_config.cs4,
                chip_config.ce,
                chip_config.oe,
            );

            set_roms.push(chip(chip_id, chip_set_config, chip_config, cs_config)?);
            chip_id += 1;
        }

        let serve_alg = if let Some(alg) = chip_set_config.serve_alg {
            alg
        } else {
            props.serve_alg()
        };
        let chip_set = ChipSet::new(
            set_id,
            chip_set_config.set_type,
            serve_alg,
            set_roms,
            chip_set_config.firmware_overrides.clone(),
        )?;
        chip_sets.push(chip_set);
    }

    Ok(chip_sets)
}

fn validate_config_v1(
    version: &FirmwareVersion,
    mcu_family: &Family,
    config: &Config,
) -> Result<()> {
    validate_config_version(config, version)?;
    validate_firmware_version(
        version,
        &MIN_SUPPORTED_FIRMWARE_VERSION_V1,
        &MAX_SUPPORTED_FIRMWARE_VERSION_V1,
        &UNSUPPORTED_FIRMWARE_VERSIONS_V1,
        "pre-0.7.0 firmware",
    )?;
    if config.version != 1 {
        return Err(Error::UnsupportedConfigVersion {
            version: config.version,
        });
    }

    for unsupported_version in UNSUPPORTED_FIRMWARE_VERSIONS_V1.iter() {
        if unsupported_version.matches_release(version) {
            return Err(Error::FirmwareUnsupported { version: *version });
        }
    }

    let _ = check_chip_sets(version, config, SUPPORTED_CHIP_TYPES_V1, mcu_family)?;
    check_cs_v1(config)?;

    // V1 does not support CE/OE overrides — reject them explicitly so users
    // get a clear error rather than silent ignore
    for (set_id, set) in config.chip_sets.iter().enumerate() {
        for (chip_idx, chip) in set.chips.iter().enumerate() {
            if chip.ce.is_some() {
                return Err(Error::InvalidConfig {
                    error: format!(
                        "ce is not supported in V1 configurations (set {}, chip {})",
                        set_id, chip_idx
                    ),
                });
            }
            if chip.oe.is_some() {
                return Err(Error::InvalidConfig {
                    error: format!(
                        "oe is not supported in V1 configurations (set {}, chip {})",
                        set_id, chip_idx
                    ),
                });
            }
        }
    }

    // Special ROM type handling for V1
    const MIN_FW_CHIP_TYPE_231024: FirmwareVersion = FirmwareVersion::new(0, 6, 3, 0);
    if *version < MIN_FW_CHIP_TYPE_231024 {
        for set in config.chip_sets.iter() {
            for chip in set.chips.iter() {
                if matches!(chip.chip_type.resolved(), ChipType::Chip231024) {
                    return Err(Error::FirmwareTooOld {
                        feat: "231024 ROMs",
                        version: *version,
                        minimum: MIN_FW_CHIP_TYPE_231024,
                    });
                }
            }
        }
    }

    // Special config handling for V1
    #[allow(clippy::collapsible_if)]
    if config.instance_name.is_some() {
        return Err(Error::InvalidConfig {
            error: "instance_name is not supported by this firmware version".to_string(),
        });
    }
    if config.boot_logging {
        return Err(Error::InvalidConfig {
            error: "boot_logging is not supported by this firmware version".to_string(),
        });
    }
    if config.turbo_boot {
        return Err(Error::InvalidConfig {
            error: "turbo_boot is not supported by this firmware version".to_string(),
        });
    }
    if !config.swd_enabled {
        return Err(Error::InvalidConfig {
            error: "swd_enabled = false is not supported by this firmware version".to_string(),
        });
    }

    Ok(())
}

/// Validate a config against v2 (firmware v0.7.0+) rules.
///
/// Returns a [`ConfigWarning`] for each check `overrides` accepts and which
/// fired; any other failure is an error.
fn validate_config_v2(
    version: &FirmwareVersion,
    mcu_family: &Family,
    config: &Config,
    overrides: &ConfigOverrides,
) -> Result<alloc::vec::Vec<ConfigWarning>> {
    if !matches!(mcu_family, Family::Rp2350) {
        return Err(Error::UnsupportedMcuFamily {
            family: *mcu_family,
            version: *version,
        });
    }
    validate_config_version(config, version)?;
    validate_firmware_version(
        version,
        &MIN_SUPPORTED_FIRMWARE_VERSION_V2,
        &MAX_SUPPORTED_FIRMWARE_VERSION_V2,
        UNSUPPORTED_FIRMWARE_VERSIONS_V2,
        "v0.7.0+ firmware",
    )?;

    // Device-level metadata strings are stored verbatim in flash; reject
    // over-long values here, up front, rather than silently truncating them
    // when the metadata is built.
    if let Some(name) = &config.instance_name
        && name.len() > MAX_UNIT_NAME_LEN
    {
        return Err(Error::InvalidConfig {
            error: format!(
                "instance_name is too long: {} bytes, but the maximum is {}. \
                 Please shorten the unit name.",
                name.len(),
                MAX_UNIT_NAME_LEN
            ),
        });
    }
    if let Some(serial) = &config.serial_override
        && serial.len() > MAX_SERIAL_NUMBER_LEN
    {
        return Err(Error::InvalidConfig {
            error: format!(
                "serial_override is too long: {} bytes, but the maximum is {}. \
                 Please shorten the serial number override.",
                serial.len(),
                MAX_SERIAL_NUMBER_LEN
            ),
        });
    }

    let num_non_plugin_slots =
        check_chip_sets(version, config, SUPPORTED_CHIP_TYPES_V2, &Family::Rp2350)?;
    check_cs_v2(config)?;

    // Special config handling for V2

    // V2 firmware (v0.7.0+) has no CPU-serving path - PIO serving only.
    for chip_set_config in config.chip_sets.iter() {
        if let Some(overrides) = chip_set_config.firmware_overrides.as_ref()
            && let Some(fire) = overrides.fire.as_ref()
            && fire.serve_mode == Some(FireServeMode::Cpu)
        {
            return Err(Error::InvalidConfig {
                error:
                    "Fire CPU serving mode is not supported by firmware v0.7.0+ (PIO serving only)"
                        .to_string(),
            });
        }
    }

    for chip_set_config in config.chip_sets.iter() {
        if let Some(overrides) = chip_set_config.firmware_overrides.as_ref() {
            if overrides.ice.is_some() {
                return Err(Error::InvalidConfig {
                    error: "Ice firmware overrides are not supported by firmware v0.7.0+ (Fire/RP2350 only)".to_string(),
                });
            }
            if let Some(fire) = overrides.fire.as_ref() {
                if fire.serve_mode == Some(FireServeMode::Cpu) {
                    return Err(Error::InvalidConfig {
                        error: "Fire CPU serving mode is not supported by firmware v0.7.0+ (PIO serving only)".to_string(),
                    });
                }
                if !fire.rom_dma_preload {
                    return Err(Error::InvalidConfig {
                        error: "Disabling ROM DMA preload (rom_dma_preload: false) has no effect and is not supported by firmware v0.7.0+ - remove this override".to_string(),
                    });
                }
            }
        }
    }

    // Turbo boot skips reading the image select jumpers, so only the first
    // non-plugin slot is ever served at boot.  The other slots are still
    // programmed and remain reachable at runtime, so this is refused rather
    // than impossible - the caller can accept it.
    let mut warnings = alloc::vec::Vec::new();
    if config.turbo_boot && config.boot_slot.is_none() && num_non_plugin_slots > 1 {
        if overrides.turbo_boot_multi_slot {
            warnings.push(ConfigWarning::TurboBootMultiSlot {
                slots: num_non_plugin_slots,
            });
        } else {
            return Err(Error::TurboBootMultiSlot {
                slots: num_non_plugin_slots,
            });
        }
    }

    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    // A chip type only V2 serves is reachable on an RP2350 and nowhere else,
    // so only an RP2350 build may be told which firmware version to move to.
    #[test]
    fn v2_only_chip_type_is_servable_on_rp2350_only() {
        assert!(chip_type_servable_by_tool(
            ChipType::Chip23C1001,
            &Family::Rp2350
        ));
        assert!(!chip_type_servable_by_tool(
            ChipType::Chip23C1001,
            &Family::Stm32f4
        ));
    }

    // A chip type V1 serves stays servable whichever MCU is targeted.
    #[test]
    fn v1_chip_type_is_servable_on_both_families() {
        assert!(chip_type_servable_by_tool(
            ChipType::Chip2364,
            &Family::Rp2350
        ));
        assert!(chip_type_servable_by_tool(
            ChipType::Chip2364,
            &Family::Stm32f4
        ));
    }

    // A chip type declared in chip-types.json but implemented by no builder is
    // not servable, whatever it declares.  This is what stops a chip reserved
    // for its name and pinout alone - 62256 today - from being reported as
    // needing newer firmware, when no firmware version would serve it.
    #[test]
    fn chip_type_in_no_builder_list_is_not_servable() {
        for family in [Family::Rp2350, Family::Stm32f4] {
            assert!(
                !chip_type_servable_by_tool(ChipType::Chip62256, &family),
                "62256 reported servable on {family:?}"
            );
        }
    }
}
