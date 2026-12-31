// Copyright (C) 2025 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Generates firmware artifacts for One ROM.

#![no_std]

extern crate alloc;

pub mod builder;
pub mod chip_type_spec;
pub mod compat;
pub mod firmware;
mod flash;
pub mod hexfile;
pub mod ihex;
pub mod image;
pub mod meta;
pub mod plugin;
mod recover;
pub mod srec;
pub mod transform;
pub mod v1;
pub mod v2;

pub use builder::Builder;
pub use chip_type_spec::ChipTypeSpec;
pub use firmware::{
    DataDrive, DataSlew, DebugConfig, FireConfig, FireCpuFreq, FireServeMode, FireVreg,
    FirmwareConfig, IceConfig, IceCpuFreq, LedConfig, ServeAlgParams,
};
pub use flash::{FlashChips, slot_addresses};
#[expect(deprecated, reason = "re-exported for callers of the pre-0.8.0 name")]
pub use hexfile::IHEX_BLANK_BYTE;
pub use hexfile::{AddressParseError, LoadAddress, UNWRITTEN_BYTE};
pub use ihex::{IhexError, decode_ihex, encode_ihex};
pub use image::{Chip, ChipSet, ChipSetType, CsConfig, CsLogic, FileFormat, SizeHandling};
pub use image::{MAX_IMAGE_SIZE, PAD_BLANK_BYTE, PAD_NO_CHIP_BYTE};
pub use image::{num_excess_addr_lines, requires_half_select_cs1};
pub use meta::{MAX_METADATA_LEN, Metadata, PAD_METADATA_BYTE};
use onerom_config::mcu::{Family, Variant};
pub use recover::{
    ChipData, RecoverError, RecoveredConfig, RecoveryProblem, SlotName, check_known, recover_config,
};
pub use srec::{SrecError, decode_srec, encode_srec};
pub use transform::{
    TRANSFORM_LIST_SEPARATOR, Transform, TransformError, apply_transforms, format_transform_list,
    parse_transform_list,
};

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use onerom_config::chip::ChipType;
use onerom_config::fw::{FirmwareVersion, ServeAlg};

use onerom_config::hw::{Board, BoardSize};
use onerom_config::pin::{Pin, ReservedPins};
use onerom_metadata::{ADDR_MON_MIN_CS_ACT_NOT_SET, ADDR_MON_MIN_CS_ACT_UNIT_NS};
pub use v1::MAX_SUPPORTED_FIRMWARE_VERSION as MAX_SUPPORTED_FIRMWARE_VERSION_V1;
pub use v1::MIN_SUPPORTED_FIRMWARE_VERSION as MIN_SUPPORTED_FIRMWARE_VERSION_V1;
pub use v1::SUPPORTED_CHIP_TYPES as SUPPORTED_CHIP_TYPES_V1;
pub use v1::UNSUPPORTED_FIRMWARE_VERSIONS as UNSUPPORTED_FIRMWARE_VERSIONS_V1;
pub use v2::MAX_FW_VERSION as MAX_SUPPORTED_FIRMWARE_VERSION_V2;
pub use v2::MIN_FW_VERSION as MIN_SUPPORTED_FIRMWARE_VERSION_V2;
pub use v2::SUPPORTED_CHIP_TYPES as SUPPORTED_CHIP_TYPES_V2;
pub use v2::UNSUPPORTED_FIRMWARE_VERSIONS as UNSUPPORTED_FIRMWARE_VERSIONS_V2;
pub use v2::alg_preference::{AddrAlgPreference, CsAlgPreference, DataAlgPreference};
pub use v2::gpio_use::used_gpios;
pub use v2::slot_context::socket_pin_offset;
pub use v2::unscramble::{UnscrambleError, unscramble_slot};

/// Version of metadata produced by this version of the crate
pub const METADATA_VERSION: u32 = 1;
const METADATA_VERSION_STR: &str = "1";

/// Firmware size reserved at the start of flash, before metadata
pub const FIRMWARE_SIZE: usize = onerom_metadata::FIRMWARE_SIZE;

// The V1 and V2 metadata regions are the same size, which is what lets
// [`rom_data_space`] serve both build paths. `MAX_METADATA_LEN` bounds what the
// V1 writer emits; `METADATA_SIZE` is the fixed region the V2 layout reserves.
// If they ever diverge, `rom_data_space` needs to take the metadata size (or
// the schema) as an argument rather than assuming one value.
const _: () = assert!(MAX_METADATA_LEN == onerom_metadata::METADATA_SIZE);

/// Flash available for ROM image data on the first flash chip with
/// `mcu_variant`, in bytes.
///
/// This is the whole first chip less the two fixed regions that precede the
/// ROM images: the firmware ([`FIRMWARE_SIZE`], 48KB) and the metadata region
/// (16KB). On the RP2350's 2MB flash that leaves 1984KB.
///
/// The V1 builder bounds its composed ROM data with this. The V2 builder
/// places slots here and on a second chip where the board has one (see
/// [`FlashChips`]).
/// Note the separate, smaller [`MAX_IMAGE_SIZE`] cap that applies to any
/// *single* slot - that is a RAM limit, not a flash one, so a set of images can
/// be within this space yet still contain a slot that is too large to serve.
pub fn rom_data_space(mcu_variant: onerom_config::mcu::Variant) -> usize {
    let first = FlashChips::first_for(mcu_variant);
    (first.end - first.start) as usize - FIRMWARE_SIZE - MAX_METADATA_LEN
}

pub const MIN_FIRMWARE_OVERRIDES_VERSION: FirmwareVersion = FirmwareVersion::new(0, 6, 0, 0);

/// The oldest firmware that supports [`Config::reserved_pins`].
///
/// A config that reserves pins fails to build for older firmware.
pub const MIN_RESERVED_PINS_VERSION: FirmwareVersion = FirmwareVersion::new(0, 8, 0, 0);

/// The oldest firmware that supports [`Config::addr_mon_min_cs_act_ns`] and
/// [`FireConfig::addr_mon_min_cs_act_ns`].
///
/// A config that sets either fails to build for older firmware.
pub const MIN_ADDR_MON_MIN_CS_ACT_VERSION: FirmwareVersion = FirmwareVersion::new(0, 8, 1, 0);

/// The highest `addr_mon_min_cs_act_ns` a config can set.
pub const MAX_ADDR_MON_MIN_CS_ACT_NS: u16 =
    (ADDR_MON_MIN_CS_ACT_NOT_SET as u16 - 1) * ADDR_MON_MIN_CS_ACT_UNIT_NS as u16;

/// The oldest firmware that supports [`Config::data_slew`],
/// [`Config::data_drive`], [`FireConfig::data_slew`] and
/// [`FireConfig::data_drive`].
///
/// A config that sets any of them fails to build for older firmware.
pub const MIN_DATA_SLEW_DRIVE_VERSION: FirmwareVersion = FirmwareVersion::new(0, 8, 3, 0);

/// The oldest firmware that supports [`Config::boot_slot`].
///
/// A config that sets it fails to build for older firmware.
pub const MIN_BOOT_SLOT_VERSION: FirmwareVersion = FirmwareVersion::new(0, 8, 2, 0);

const RESERVED_PINS_RULE: &str = "Only image select pins and X pins can be reserved.";

/// Whether firmware `version` supports a `size` board.
///
/// Firmware before 0.8.0 supports only M. It resets chip select 1's pin at
/// boot and doesn't set the second chip's clock divisor.
pub fn supports_board_size(version: FirmwareVersion, size: BoardSize) -> bool {
    size == BoardSize::M || version >= FirmwareVersion::new(0, 8, 0, 0)
}

/// Whether `board` supports a `size` board. A size with a second flash chip
/// requires a board that supports external flash.
pub fn board_supports_size(board: Board, size: BoardSize) -> bool {
    // Board sizes are for Fire boards.
    let second_chip = FlashChips::new(Variant::RP2350, size).second().is_some();
    !second_chip || board.external_flash_cs_pin().is_some()
}

/// Whether `board` and firmware `version` both support a size with a second
/// flash chip.
pub fn second_chip_supported(board: Board, version: FirmwareVersion) -> bool {
    BoardSize::supported_values().iter().any(|&size| {
        FlashChips::new(Variant::RP2350, size).second().is_some()
            && board_supports_size(board, size)
            && supports_board_size(version, size)
    })
}

/// Error type
///
/// This enum is `#[non_exhaustive]`: new variants may be added in a
/// backwards-compatible release, so a `match` on it outside this crate needs a
/// wildcard arm.  Enabling `clippy::wildcard_enum_match_arm` will then point at
/// that arm whenever a new variant appears, rather than letting it be absorbed
/// silently.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub enum Error {
    RightSize {
        chip_type: ChipType,
        filename: String,
        size: usize,
        size_handling: SizeHandling,
    },
    ImageTooSmall {
        chip_type: ChipType,
        filename: String,
        expected: usize,
        actual: usize,
    },
    ImageTooLarge {
        chip_type: ChipType,
        filename: String,
        image_size: usize,
        expected_size: usize,
    },
    /// The image is larger than the part of the chip One ROM serves, on a
    /// chip type One ROM serves only part of.
    ///
    /// Separate from [`Error::ImageTooLarge`] because the limit is not the
    /// chip's own size, and the remedy is not to shrink the image: it is to
    /// spread the image across more than one One ROM.  `served_size` is what
    /// one One ROM holds for this chip type, and the chip's own size comes
    /// from `chip_type`.
    ImageExceedsServedSize {
        chip_type: ChipType,
        filename: String,
        image_size: usize,
        served_size: usize,
    },
    DuplicationNotExactDivisor {
        chip_type: ChipType,
        filename: String,
        image_size: usize,
        expected_size: usize,
    },
    BufferTooSmall {
        location: &'static str,
        expected: usize,
        actual: usize,
    },
    NoChips {
        id: usize,
    },
    TooManyChips {
        id: usize,
        expected: usize,
        actual: usize,
    },
    TooFewChips {
        id: usize,
        expected: usize,
        actual: usize,
    },
    MissingCsConfig {
        chip_type: ChipType,
        line: &'static str,
    },
    MissingPointer {
        id: usize,
    },
    InvalidServeAlg {
        serve_alg: ServeAlg,
    },
    InconsistentCsLogic {
        first: CsLogic,
        other: CsLogic,
    },
    InvalidConfig {
        error: String,
    },
    UnsupportedConfigVersion {
        version: u32,
    },
    DuplicateFile {
        id: usize,
    },
    InvalidFile {
        id: usize,
        total: usize,
    },
    MissingFile {
        id: usize,
    },
    UnsupportedToolChipType {
        chip_type: ChipType,
    },
    UnsupportedBoardChipType {
        board: Board,
        chip_type: ChipType,
    },
    InvalidLicense {
        id: usize,
    },
    UnvalidatedLicense {
        id: usize,
    },
    BadLocation {
        filename: String,
        reason: String,
    },
    UnsupportedFrequency {
        frequency_mhz: u32,
    },
    FirmwareTooOld {
        feat: &'static str,
        version: FirmwareVersion,
        minimum: FirmwareVersion,
    },
    UnsupportedFeature {
        feat: &'static str,
    },
    FirmwareTooNew {
        version: FirmwareVersion,
        maximum: FirmwareVersion,
    },
    /// Some firmware versions are explicitly unsupported, due to known issues
    /// with them.  For example 0.6.3.
    FirmwareUnsupported {
        version: FirmwareVersion,
    },
    Base64,
    Base16,
    InvalidPluginImage {
        plugin_type: ChipType,
        image_file: String,
        error: String,
    },
    UnsupportedMcuFamily {
        family: Family,
        version: FirmwareVersion,
    },
    UnsupportedBoardConfig {
        board: Board,
        reason: String,
    },
    MetadataOverflow {
        size: usize,
    },
    MissingImageData {
        chip_type: ChipType,
        index: usize,
    },
    RomTableTooLarge {
        size: usize,
        max: usize,
    },
    /// An Intel HEX image failed to decode.
    IntelHex {
        filename: String,
        source: ihex::IhexError,
    },
    /// A Motorola S-record image failed to decode.
    Srec {
        filename: String,
        source: srec::SrecError,
    },
    /// `size_handling: duplicate` was requested for a record-oriented image
    /// (Intel HEX or S-record), which places data by address and so cannot be
    /// meaningfully duplicated.
    DuplicateUnsupportedForFormat {
        filename: String,
        format: FileFormat,
    },
    /// A non-zero `load_address` was set on a chip whose image is raw binary,
    /// where there are no record addresses for it to apply to.
    LoadAddressWithBinary {
        filename: String,
    },
    /// A chip's `transform` list could not be applied to its image.
    Transform {
        filename: String,
        source: transform::TransformError,
    },
    /// Turbo boot was enabled on a config with more than one non-plugin ROM
    /// slot.  Accept it with [`ConfigOverrides::allow_turbo_boot_multi_slot`],
    /// which turns this into [`ConfigWarning::TurboBootMultiSlot`].
    TurboBootMultiSlot {
        slots: usize,
    },
    /// A field this build sets did not exist in the target firmware.
    MetadataFieldTooNew {
        /// The metadata field, as `<struct>.<field>`.
        field: &'static str,
        /// Oldest firmware whose metadata carries it.
        minimum: FirmwareVersion,
    },
    /// A chip set doesn't fit on either flash chip after the sets before it.
    SlotDoesNotFit {
        /// The chip set's index in the config.
        slot: usize,
    },
    /// A build for a size other than M, for firmware that supports only M.
    FirmwareTooOldForBoardSize {
        /// The firmware version.
        version: FirmwareVersion,
    },
    /// A `reserved_pins` entry is a GPIO that isn't wired to an image select
    /// pin, X1 or X2 on the board.
    ReservedPinNotReservable {
        /// The entry.
        pin: Pin,
        /// The board.
        board: Board,
    },
    /// A `reserved_pins` entry is a pin the board doesn't have.
    ReservedPinNotOnBoard {
        /// The entry.
        pin: Pin,
        /// The board.
        board: Board,
    },
    /// A `reserved_pins` entry isn't a pin.
    ReservedPinNotAPin {
        /// The entry, less surrounding whitespace.
        entry: String,
    },
    /// A ROM slot's layout uses a reserved pin.
    ReservedPinInUse {
        /// The slot's index among ROM slots, as numbered by `inspect slots`.
        slot: usize,
        /// The pin, as on the silkscreen.
        pin: String,
    },
    /// An `addr_mon_min_cs_act_ns` is above [`MAX_ADDR_MON_MIN_CS_ACT_NS`].
    AddrMonMinCsActOutOfRange {
        /// The slot's index among ROM slots, as numbered by `inspect slots`,
        /// or `None` for the global key.
        slot: Option<usize>,
        /// The value.
        ns: u16,
    },
    /// A plugin has its own `addr_mon_min_cs_act_ns`.
    AddrMonMinCsActOnPlugin {
        /// The plugin's name from the config, or else from its URL or file name.
        plugin: String,
    },
    /// A plugin has its own `data_slew` or `data_drive`.
    DataSlewDriveOnPlugin {
        /// The plugin's name from the config, or else from its URL or file name.
        plugin: String,
        /// The key.
        key: &'static str,
    },
    /// `boot_slot` isn't the index of a ROM chip set in the config.
    BootSlotNotRomSlot {
        /// The value.
        boot_slot: u8,
        /// The index of the first ROM chip set.
        first: usize,
        /// How many ROM chip sets there are.
        slots: usize,
    },
    /// The board doesn't support a ROM slot.
    SlotUnsupported {
        /// The slot's index among ROM slots, as numbered by `inspect slots`.
        slot: usize,
        /// The slot's chip type.
        chip_type: ChipType,
        /// The board.
        board: Board,
        /// Why the board doesn't support the slot. `None` where the reason only
        /// repeats that the board doesn't support it.
        reason: Option<String>,
    },
}
type Result<T> = core::result::Result<T, Error>;

/// Config checks the caller is willing to accept, downgrading each from an
/// error to a [`ConfigWarning`].
///
/// The default enforces every check, which is what [`Builder::from_json`]
/// uses; [`Builder::from_json_with_overrides`] takes a value of this type.
#[derive(Debug, Default, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub struct ConfigOverrides {
    /// Whether to accept turbo boot on a config with more than one non-plugin
    /// ROM slot.
    pub turbo_boot_multi_slot: bool,
}

impl ConfigOverrides {
    /// Accept turbo boot on a config with more than one non-plugin ROM slot.
    ///
    /// Turbo boot does not read the image select jumpers, so only the first
    /// non-plugin slot is served at boot.  The remaining slots are still
    /// programmed, and are reachable at runtime - by a bootloader in the
    /// first slot, or by a plugin switching slots - so the combination is
    /// deliberate in some configurations.
    ///
    /// [`ConfigOverrides`] is `#[non_exhaustive]`, so this (rather than a
    /// struct literal) is how callers outside this crate set the field.
    pub fn allow_turbo_boot_multi_slot(mut self, allow: bool) -> Self {
        self.turbo_boot_multi_slot = allow;
        self
    }
}

/// A config problem the caller accepted via [`ConfigOverrides`], and which
/// would otherwise have been an [`Error`].
///
/// Returned by [`Builder::from_json_with_overrides`], for the caller to
/// report as it sees fit.
///
/// This enum is `#[non_exhaustive]`: new variants may be added in a
/// backwards-compatible release, so a `match` on it outside this crate needs
/// a wildcard arm.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub enum ConfigWarning {
    /// Turbo boot is enabled on a config with `slots` non-plugin ROM slots.
    TurboBootMultiSlot { slots: usize },
}

impl core::fmt::Display for ConfigWarning {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ConfigWarning::TurboBootMultiSlot { slots } => {
                write!(f, "{}", turbo_boot_multi_slot_msg(*slots))
            }
        }
    }
}

/// The description shared by [`Error::TurboBootMultiSlot`] and
/// [`ConfigWarning::TurboBootMultiSlot`], so the rejected and the accepted
/// case describe the config identically.
fn turbo_boot_multi_slot_msg(slots: usize) -> alloc::string::String {
    alloc::format!(
        "Turbo boot is enabled with {slots} non-plugin ROM slots.  Turbo boot does not read the image select jumpers, so only the first non-plugin slot is served at boot."
    )
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::RightSize {
                chip_type,
                filename,
                size,
                size_handling,
            } => write!(
                f,
                "{filename} is already the correct size ({size} bytes) for a {chip_type}.  The {size_handling} option should not be used.  Remove it."
            ),
            Error::ImageTooSmall {
                chip_type,
                filename,
                expected,
                actual,
            } => write!(
                f,
                "{filename} is too small for a {chip_type}.\n  Expected at least {expected} bytes, got {actual} bytes.\n  Consider using the duplicate or padding options to make the image larger."
            ),
            Error::ImageTooLarge {
                chip_type,
                filename,
                image_size,
                expected_size,
            } => write!(
                f,
                "{filename} is larger than a {chip_type}.\n  Expected at most {expected_size} bytes, got {image_size} bytes."
            ),
            Error::ImageExceedsServedSize {
                chip_type,
                filename,
                image_size,
                served_size,
            } => write!(
                f,
                "{filename} is {image_size} bytes, and one One ROM serves {served_size} bytes of a {chip_type}, not its full {} bytes.\n  Program part of the image into each of several One ROMs, with the chip select lines configured so each serves a different part.",
                chip_type.size_bytes()
            ),
            Error::DuplicationNotExactDivisor {
                chip_type,
                filename,
                image_size,
                expected_size,
            } => write!(
                f,
                "Image duplication requires that the size of the provided image is an exact divisor of the size required by a {chip_type}.\n  {filename} is {image_size} bytes, which is not an exact divisor of {expected_size}.\n  Consider using the padding option instead."
            ),
            Error::BufferTooSmall {
                location,
                expected,
                actual,
            } => write!(
                f,
                "Internal error: Buffer for {location} is too small: expected at least {expected} bytes, got {actual} bytes"
            ),
            Error::NoChips { id } => write!(f, "No chips were specified for set {id}"),
            Error::TooManyChips {
                id,
                expected,
                actual,
            } => write!(
                f,
                "Too many chips specified for set {id}.\n  Expected at most {expected}, got {actual}"
            ),
            Error::TooFewChips {
                id,
                expected,
                actual,
            } => write!(
                f,
                "Too few chips specified for set {id}.\n  Expected at least {expected}, got {actual}"
            ),
            Error::MissingCsConfig { chip_type, line } => write!(
                f,
                "The configuration is missing required chip select line {line} configuration for {chip_type}"
            ),
            Error::MissingPointer { id } => {
                write!(f, "Internal error: Missing pointer with internal id: {id}")
            }
            Error::InvalidServeAlg { serve_alg } => {
                write!(
                    f,
                    "The configured serving algorithm is not valid for the type of chip, ROM or set: {serve_alg}"
                )
            }
            Error::InconsistentCsLogic { first, other } => write!(
                f,
                "The configured chip select logic is self-inconsistent:\n  The first is {first}, the other is {other}"
            ),
            Error::InvalidConfig { error } => write!(
                f,
                "There is a problem with the supplied configuration:\n  {error}"
            ),
            Error::UnsupportedConfigVersion { version } => {
                write!(
                    f,
                    "The configuration version {version} is unsupported by this tool"
                )
            }
            Error::DuplicateFile { id } => write!(
                f,
                "Internal error: Duplicate file supplied with internal id: {id}"
            ),
            Error::InvalidFile { id, total } => {
                write!(
                    f,
                    "Internal error: Invalid file with internal id: {id}, total files: {total}"
                )
            }
            Error::MissingFile { id } => {
                write!(f, "Internal error: Missing file with internal id: {id}")
            }
            Error::UnsupportedToolChipType { chip_type } => {
                write!(f, "This tool does not support chip type {chip_type}")
            }
            Error::UnsupportedBoardChipType { board, chip_type } => {
                write!(
                    f,
                    "The board {board} does not support chip type {chip_type} with this firmware version"
                )
            }
            Error::InvalidLicense { id } => {
                write!(f, "Internal error: No license exists with internal id {id}")
            }
            Error::UnvalidatedLicense { id } => write!(
                f,
                "Internal error: A license with internal id {id} has not been validated"
            ),
            Error::BadLocation { filename, reason } => {
                write!(f, "{filename} has an invalid location.\n  {reason}")
            }
            Error::UnsupportedFrequency { frequency_mhz } => {
                write!(
                    f,
                    "Unsupported MCU frequency for this One ROM: {frequency_mhz}MHz"
                )
            }
            Error::FirmwareTooOld {
                feat,
                version,
                minimum,
            } => write!(
                f,
                "Selected firmware version {version} does not support {feat}\n  The minimum supported version for {feat} is {minimum}"
            ),
            Error::UnsupportedFeature { feat } => {
                write!(f, "The {feat} feature is currently unsupported")
            }
            Error::FirmwareTooNew { version, maximum } => write!(
                f,
                "Selected firmware version {version} is too new\n  The maximum firmware version supported by this tool is {maximum}"
            ),
            Error::FirmwareUnsupported { version } => write!(
                f,
                "Selected firmware version {version} is unsupported by this tool due to known issues"
            ),
            Error::Base64 => write!(f, "Base64 encoding/decoding error"),
            Error::Base16 => write!(f, "Base16 encoding/decoding error"),
            Error::InvalidPluginImage {
                plugin_type,
                image_file,
                error,
            } => write!(
                f,
                "The provided {plugin_type} image {image_file} is invalid:\n  {error}"
            ),
            Error::UnsupportedMcuFamily { family, version } => write!(
                f,
                "The MCU family {family} is not supported by this firmware version {version}"
            ),
            Error::UnsupportedBoardConfig { board, reason } => write!(
                f,
                "The board {board} does not support this configuration: {reason}"
            ),
            Error::MetadataOverflow { size } => write!(
                f,
                "The configuration's metadata exceeds the {size}-byte metadata region"
            ),
            Error::MissingImageData { chip_type, index } => write!(
                f,
                "Internal error: chip {index} ({chip_type}) in this set has no image data"
            ),
            Error::RomTableTooLarge { size, max } => write!(
                f,
                "ROM table is {size} bytes, exceeds maximum of {max} bytes for a single slot"
            ),
            Error::IntelHex { filename, source } => write!(
                f,
                "The Intel HEX image {filename} could not be decoded:\n  {source}"
            ),
            Error::Srec { filename, source } => write!(
                f,
                "The S-record image {filename} could not be decoded:\n  {source}"
            ),
            Error::DuplicateUnsupportedForFormat { filename, format } => write!(
                f,
                "{filename}: the duplicate size-handling option is not supported for {} images, which place data by address",
                format.display_name()
            ),
            Error::LoadAddressWithBinary { filename } => write!(
                f,
                "{filename}: load_address is only valid for a record-oriented image (format: ihex or srec)"
            ),
            Error::Transform { filename, source } => {
                write!(f, "{filename}: {source}")
            }
            Error::TurboBootMultiSlot { slots } => {
                write!(f, "{}", turbo_boot_multi_slot_msg(*slots))
            }
            Error::MetadataFieldTooNew { field: _, minimum } => {
                write!(f, "This config needs firmware {minimum} or newer")
            }
            Error::SlotDoesNotFit { slot } => {
                write!(f, "Set {slot} does not fit in the remaining flash")
            }
            Error::FirmwareTooOldForBoardSize { version } => {
                write!(
                    f,
                    "Firmware {version} doesn't support board sizes other than M"
                )
            }
            Error::ReservedPinNotReservable { pin, board } => {
                write!(
                    f,
                    "Cannot reserve '{pin}' on {board}.\n  {RESERVED_PINS_RULE}"
                )
            }
            Error::ReservedPinNotOnBoard { pin, board } => {
                write!(f, "Cannot reserve '{pin}' on {board}.\n  {board} has no ")?;
                match pin {
                    Pin::Header(header_pin) => write!(f, "{} pin.", header_pin.silkscreen()),
                    other @ Pin::Gpio(_) | other => write!(f, "{other} pin."),
                }
            }
            Error::ReservedPinNotAPin { entry } => {
                write!(f, "Cannot reserve '{entry}'.\n  {RESERVED_PINS_RULE}")
            }
            Error::ReservedPinInUse { slot, pin } => write!(
                f,
                "Slot {slot} uses reserved pin {pin}.\n  Do not reserve {pin} or remove slot {slot}."
            ),
            Error::AddrMonMinCsActOutOfRange { slot, ns } => {
                match slot {
                    Some(slot) => write!(f, "Slot {slot}'s ")?,
                    None => write!(f, "The global ")?,
                }
                write!(
                    f,
                    "addr_mon_min_cs_act_ns of {ns}ns is above the maximum of {MAX_ADDR_MON_MIN_CS_ACT_NS}ns."
                )
            }
            Error::AddrMonMinCsActOnPlugin { plugin } => write!(
                f,
                "Cannot set addr_mon_min_cs_act_ns on the {plugin} plugin."
            ),
            Error::DataSlewDriveOnPlugin { plugin, key } => {
                write!(f, "Cannot set {key} on the {plugin} plugin.")
            }
            Error::BootSlotNotRomSlot {
                boot_slot,
                first,
                slots,
            } => {
                write!(f, "Invalid boot_slot: {boot_slot}\n  ")?;
                match slots {
                    0 => write!(f, "No ROM slots found"),
                    1 => write!(f, "Valid value: {first}"),
                    _ => write!(f, "Valid values: {first}-{}", first + slots - 1),
                }
            }
            Error::SlotUnsupported {
                slot,
                chip_type,
                board,
                reason,
            } => {
                write!(f, "{board} doesn't support slot {slot}'s {chip_type}.")?;
                match reason {
                    Some(reason) => write!(f, "\n  {reason}"),
                    None => Ok(()),
                }
            }
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::InvalidConfig {
            error: e.to_string(),
        }
    }
}

pub fn crate_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn metadata_version() -> &'static str {
    METADATA_VERSION_STR
}

pub trait MetadataWriter {
    fn metadata_len(&self) -> usize;
    fn total_set_count(&self) -> usize;
    fn rom_images_size(&self) -> usize;
    fn write_all(&self, buf: &mut [u8], rtn_chip_data_ptrs: &mut [u32]) -> Result<usize>;
    fn write_roms(&self, buf: &mut [u8]) -> Result<()>;
}

/// License details for validation by caller
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub struct License {
    /// License ID provided for information only.
    pub id: usize,

    /// File ID that this license applies to, provided for information only.
    pub file_id: usize,

    /// License URL/identifier.  Used by caller to retrieve and present to user
    /// for acceptance.
    pub url: String,

    // Whether this license has been validated by the caller
    validated: bool,
}

impl ChipSetConfig {
    /// Creates a chip set of `set_type` containing `chips`, with every
    /// optional setting at its default.
    ///
    /// [`ChipSetConfig`] is `#[non_exhaustive]`, so this (rather than a struct
    /// literal) is how callers outside this crate build one; assign the
    /// optional fields afterwards.
    pub fn new(set_type: ChipSetType, chips: Vec<ChipConfig>) -> Self {
        Self {
            set_type,
            description: None,
            chips,
            serve_alg: None,
            firmware_overrides: None,
        }
    }

    pub(crate) fn is_plugin(&self) -> bool {
        self.chips
            .iter()
            .any(|chip| chip.chip_type.resolved().is_plugin())
    }
}

impl License {
    /// Create new license
    pub fn new(id: usize, file_id: usize, url: String) -> Self {
        Self {
            id,
            file_id,
            url,
            validated: false,
        }
    }
}

/// One ROM chip configuration format.
///
/// Used to indicate:
/// - What ROM chips, RAM chips and any other devices to emulate
/// - What ROM images to include
/// - Any overrides for the firmware build-time setting
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schemars", schemars(title = "One ROM Configuration"))]
#[non_exhaustive]
pub struct Config {
    /// Configuration format version.
    #[cfg_attr(feature = "schemars", schemars(schema_with = "version_schema"))]
    pub version: u32,

    /// Optional name for this configuration.  Is included in the description
    /// output by the builder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// Mandatory description for this configuration.  This is included in the
    /// description output by the builder, following the name.
    pub description: String,

    /// Optional detailed description for this configuration.  This is included
    /// in the description output by the builder, following name and
    /// description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,

    /// Array of chip set configurations.  Note that even if not using complex
    /// features like dynamic banking and multi-ROM sets, each ROM image, or
    /// other chip types is in its own set.
    ///
    /// The builder description output lists either "Images" or "Sets"
    /// depending on whether there are any multi-set or banked sets in use.
    #[serde(alias = "rom_sets")]
    pub chip_sets: Vec<ChipSetConfig>,

    /// Optional notes for this configuration.  This is included in the
    /// description output by the builder, following the list of images/sets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,

    /// Optional categories for this configuration, to aid in grouping,
    /// sorting, and searching of configurations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub categories: Option<Vec<String>>,

    /// Optional name for this One ROM instance
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_name: Option<String>,

    /// Optional serial number override for this One ROM, overriding the stock
    /// USB serial number (which is the MCU's unique chip ID).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_override: Option<String>,

    /// Whether to enable One ROM firmware logging. The log can be read over
    /// USB (if the USB plugin is installed) or RTT using a debug probe.
    #[serde(
        default = "default_boot_logging",
        skip_serializing_if = "is_default_boot_logging"
    )]
    #[cfg_attr(feature = "schemars", schemars(extend("default" = default_boot_logging())))]
    pub boot_logging: bool,

    /// Whether to leave SWD enabled once the One ROM starts serving.
    ///
    /// When false, SWD is available for the whole of boot and is shut off
    /// immediately before serving starts, staying off until the next reset.
    /// This stops debug port accesses to SRAM stealing cycles from the
    /// serving DMAs.  Nothing is logged past that point, and plugins get no
    /// logging.
    ///
    /// This is not a debug lockout - the boot ROM runs before the One ROM
    /// firmware does, and BOOTSEL/PICOBOOT are unaffected.
    #[serde(
        default = "default_swd_enabled",
        skip_serializing_if = "is_default_swd_enabled"
    )]
    #[cfg_attr(feature = "schemars", schemars(extend("default" = default_swd_enabled())))]
    pub swd_enabled: bool,

    /// Whether to boot fast.  Disables reading the image select jumpers.
    /// The first non-plugin image is served.
    #[serde(
        default = "default_turbo_boot",
        skip_serializing_if = "is_default_turbo_boot"
    )]
    #[cfg_attr(feature = "schemars", schemars(extend("default" = default_turbo_boot())))]
    pub turbo_boot: bool,

    /// Pins reserved for another use, for example a pin connected to a host's
    /// reset line.  Requires firmware v0.8.0 or later.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_reserved_pins"
    )]
    pub reserved_pins: Vec<Pin>,

    /// Minimum time in nanoseconds chip select has to stay active for the
    /// address monitor to capture an access.  A pulse slightly longer than
    /// this may also not be captured.  Unset, a pulse of 40ns or less isn't
    /// captured, or 20ns or less for a 23QL384, at the default CPU frequency
    /// of 150MHz.  With a lower value, shorter pulses can be captured.  The
    /// value may need tuning for a particular host.  A per-slot value overrides
    /// it.  Requires firmware v0.8.1 or later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schemars",
        schemars(range(max = MAX_ADDR_MON_MIN_CS_ACT_NS))
    )]
    pub addr_mon_min_cs_act_ns: Option<u16>,

    /// The data pins' slew rate.  Default `fast`.  A per-slot value overrides it.
    /// Requires firmware v0.8.3 or later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_slew: Option<DataSlew>,

    /// The data pins' drive strength.  Default `8mA`.  A per-slot value overrides
    /// it.  Requires firmware v0.8.3 or later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_drive: Option<DataDrive>,

    /// The ROM slot to boot from instead of using the image select jumpers, as
    /// a position in `chip_sets` including plugins.  Requires firmware v0.8.2
    /// or later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_slot: Option<u8>,
}

impl Config {
    /// Creates a configuration containing `chip_sets`, with every optional
    /// setting at its default.
    ///
    /// [`Config`] is `#[non_exhaustive]`, so this (rather than a struct
    /// literal) is how callers outside this crate build one; assign the
    /// optional fields afterwards.  The defaults match those applied when
    /// deserialising a config file that omits them.
    pub fn new(description: String, chip_sets: Vec<ChipSetConfig>) -> Self {
        Self {
            version: 1,
            name: None,
            description,
            detail: None,
            chip_sets,
            notes: None,
            categories: None,
            instance_name: None,
            serial_override: None,
            boot_logging: default_boot_logging(),
            swd_enabled: default_swd_enabled(),
            turbo_boot: default_turbo_boot(),
            reserved_pins: Vec::new(),
            addr_mon_min_cs_act_ns: None,
            data_slew: None,
            data_drive: None,
            boot_slot: None,
        }
    }

    /// Inserts `chip_set` at `index` in [`Config::chip_sets`], increasing
    /// [`Config::boot_slot`] where that moves its chip set.
    ///
    /// Panics as [`Vec::insert`](alloc::vec::Vec::insert) does.
    pub fn insert_chip_set(&mut self, index: usize, chip_set: ChipSetConfig) {
        self.chip_sets.insert(index, chip_set);
        self.boot_slot = self.boot_slot.map(|boot_slot| {
            if usize::from(boot_slot) >= index {
                boot_slot.saturating_add(1)
            } else {
                boot_slot
            }
        });
    }

    /// The index in [`Config::chip_sets`] of ROM slot `slot`, numbered from 0
    /// without plugins.
    pub fn chip_set_of_slot(&self, slot: usize) -> Option<usize> {
        self.chip_sets
            .iter()
            .enumerate()
            .filter(|(_, chip_set)| !chip_set.is_plugin())
            .nth(slot)
            .map(|(index, _)| index)
    }

    /// The pins reserved on `board` by [`Config::reserved_pins`].
    ///
    /// Fails with [`Error::ReservedPinNotOnBoard`] or
    /// [`Error::ReservedPinNotReservable`]. Two entries may be the same pin.
    pub fn reserved_pins_on(&self, board: Board) -> Result<ReservedPins> {
        let mut reserved = ReservedPins::new();
        for pin in &self.reserved_pins {
            let not_on_board = Error::ReservedPinNotOnBoard { pin: *pin, board };
            let Some(header_pin) = pin.header_pin_on(&board) else {
                return Err(match pin {
                    Pin::Header(_) => not_on_board,
                    Pin::Gpio(_) | _ => Error::ReservedPinNotReservable { pin: *pin, board },
                });
            };
            if !reserved.insert(header_pin) {
                return Err(not_on_board);
            }
        }
        Ok(reserved)
    }
}

/// For a direct deserialisation. [`Builder::from_json`] checks the entries
/// with `check_reserved_pin_names` first.
fn deserialize_reserved_pins<'de, D>(deserializer: D) -> core::result::Result<Vec<Pin>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    use serde::de::Error as _;

    Vec::<String>::deserialize(deserializer)?
        .iter()
        .map(|name| {
            onerom_config::pin::parse_pin(name).map_err(|_| {
                D::Error::custom(Error::ReservedPinNotAPin {
                    entry: name.trim().to_string(),
                })
            })
        })
        .collect()
}

pub(crate) fn check_reserved_pin_names(config: &serde_json::Value) -> Result<()> {
    let Some(serde_json::Value::Array(entries)) = config.get("reserved_pins") else {
        return Ok(());
    };
    for name in entries.iter().filter_map(serde_json::Value::as_str) {
        if onerom_config::pin::parse_pin(name).is_err() {
            return Err(Error::ReservedPinNotAPin {
                entry: name.trim().to_string(),
            });
        }
    }
    Ok(())
}

pub(crate) fn default_boot_logging() -> bool {
    false
}
pub(crate) fn default_swd_enabled() -> bool {
    true
}
pub(crate) fn default_turbo_boot() -> bool {
    false
}

fn is_default_boot_logging(v: &bool) -> bool {
    *v == default_boot_logging()
}
fn is_default_swd_enabled(v: &bool) -> bool {
    *v == default_swd_enabled()
}
fn is_default_turbo_boot(v: &bool) -> bool {
    *v == default_turbo_boot()
}

#[cfg(feature = "schemars")]
fn version_schema(_gen: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "const": 1
    })
}

/// Chip Set configuration structure
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[non_exhaustive]
pub struct ChipSetConfig {
    /// Type of ROM set
    #[serde(rename = "type")]
    #[cfg_attr(feature = "schemars", schemars(default))]
    pub set_type: ChipSetType,

    /// Optional description for this chip set.  This is included in the
    /// description output by the builder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Array of chip configurations in this set.  Contains 1 member for single
    /// chip sets, and multiple members for multi-ROM and banked ROM sets.
    ///
    /// For multi-ROM sets, the array order determines X pin assignment:
    ///   chip0 — primary socket (One ROM physically installed here)
    ///   chip1 — X1 pin monitors this socket's chip select via fly-lead
    ///   chip2 — X2 pin monitors this socket's chip select via fly-lead
    /// Maximum 3 chips per multi-ROM set (primary + 2 X pins).
    #[serde(alias = "roms")]
    pub chips: Vec<ChipConfig>,

    /// Optional serving algorithm override for this chip set.  Only valid
    /// when using CPU serving - Ice boards and Fire 24 A/B by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serve_alg: Option<ServeAlg>,

    /// Optional firmware overrides when serving this chip set.  Takes
    /// precedence over any global configuration firmware overrides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub firmware_overrides: Option<FirmwareConfig>,
}

/// Chip configuration structure
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[non_exhaustive]
pub struct ChipConfig {
    /// Filename or URL of any ROM image - filename is only valid if using a
    /// generator tool with local file access.  This is passed to the generator
    /// tool to retrieve the ROM image.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[cfg_attr(feature = "schemars", schemars(extend("default" = "")))]
    pub file: String,

    /// Name of a published plugin to use instead of `file` on a
    /// `system_plugin` or `user_plugin` chip.  The latest release compatible
    /// with the firmware is used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,

    /// Optional license URL/identifier for the ROM.  This is passed to the
    /// generator tool to retrieve and ask the user to accept before building.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,

    /// Optional description for this configuration.  This is included in the
    /// description output by the builder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Type of ROM
    #[serde(rename = "type")]
    pub chip_type: ChipTypeSpec,

    /// Optional Chip Select 1 logic - only valid for Chip Types that have CS1
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cs1: Option<CsLogic>,

    /// Optional Chip Select 2 logic - only valid for Chip Types that have CS2
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cs2: Option<CsLogic>,

    /// Optional Chip Select 3 logic - only valid for Chip Types that have CS3
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cs3: Option<CsLogic>,

    /// Optional Chip Select 4 logic - only valid for Chip Types that have CS4
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cs4: Option<CsLogic>,

    /// Optional Chip Enable logic override - only valid for chip types that
    /// have a /CE control line.  In V2 multi-ROM sets, may be set to Ignore
    /// when /CE is tied active and /OE is the fly-leaded chip select, or vice
    /// versa.  Not valid for V1 configurations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ce: Option<CsLogic>,

    /// Optional Output Enable logic override - only valid for chip types that
    /// have an /OE control line.  Not valid for V1 configurations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oe: Option<CsLogic>,

    /// Explicitly permit CS/CE/OE lines to be set to Ignore outside the
    /// contexts where this is implicitly allowed:
    ///   - V2 multi-ROM set chips[1+] (secondary sockets — free pass)
    ///   - Lines with allow_ignore in chip_types.json (datasheet-defined)
    ///
    /// Required for chip0 in multi-ROM sets and for single-chip sets
    /// where a line needs ignoring for custom circuit reasons.
    /// Misuse can cause bus contention — only set when intentional.
    #[serde(default, skip_serializing_if = "crate::firmware::is_false")]
    #[cfg_attr(feature = "schemars", schemars(extend("default" = false)))]
    pub allow_cs_ignore: bool,

    /// Optional size handling configuration for this Chip.  Used to specify
    /// handling when the image supplied isn't the correct size for this Chip
    /// type.
    #[serde(default, skip_serializing_if = "SizeHandling::is_none")]
    pub size_handling: SizeHandling,

    /// Optional extract path within an archive (zip/tar) if the file pointed
    /// to is an archive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extract: Option<String>,

    /// Optional label for this ROM image.  If specified, this is used in
    /// metadata instead of the filename (which itself can be complex if
    /// extracting a file from an image and providing location information)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,

    /// Optional location within a larger image file.  Used to specify start
    /// offset and length within the file.  Useful when multiple ROM images
    /// are concatenated into a single file and one needs to be extracted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,

    /// Format of the supplied ROM image.  Defaults to raw binary.  Set to
    /// `ihex` to have the generator decode an Intel HEX file into a binary
    /// image before use.
    #[serde(default, skip_serializing_if = "FileFormat::is_binary")]
    pub format: FileFormat,

    /// For Intel HEX images ([`FileFormat::IntelHex`]), the absolute address
    /// that maps to byte 0 of the ROM.  Record addresses below it are an
    /// error; the highest address defines the image extent.  Accepts a decimal
    /// or a `0x`/`$`-prefixed hex value.  Must be 0 (unset) for binary images.
    /// Defaults to 0.
    #[serde(default, skip_serializing_if = "LoadAddress::is_zero")]
    pub load_address: LoadAddress,

    /// Byte-level transformations to apply to the supplied image, in order.
    ///
    /// Applied after any [`Location`] slice and before the image is reconciled
    /// against the chip size by [`SizeHandling`], and after an Intel HEX image
    /// has been decoded — so transforms behave the same whichever format the
    /// image arrived in.  Order is significant; see the
    /// [`transform`] module.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transform: Vec<Transform>,
}

impl ChipConfig {
    /// Creates a chip configuration for `file` as a `chip_type` part, with
    /// every optional setting at its default.
    ///
    /// [`ChipConfig`] is `#[non_exhaustive]`, so this (rather than a struct
    /// literal) is how callers outside this crate build one; assign the
    /// optional fields afterwards.  `file` and `chip_type` are the two
    /// settings with no meaningful default: a chip has to have a type, and
    /// only a RAM chip or a chip with a [`plugin`](Self::plugin) may lack an
    /// image.
    pub fn new(file: String, chip_type: ChipTypeSpec) -> Self {
        Self {
            file,
            plugin: None,
            license: None,
            description: None,
            chip_type,
            cs1: None,
            cs2: None,
            cs3: None,
            cs4: None,
            ce: None,
            oe: None,
            allow_cs_ignore: false,
            size_handling: SizeHandling::default(),
            extract: None,
            label: None,
            location: None,
            format: FileFormat::default(),
            load_address: LoadAddress::default(),
            transform: Vec::new(),
        }
    }

    /// The chip's [`file`](Self::file) for display. A file inlined as base64 is
    /// replaced by its label, or as in [`file_for_display`] without one.
    pub fn file_for_display(&self) -> &str {
        if !self.file.starts_with(INLINE_BASE64) {
            return &self.file;
        }
        self.label
            .as_deref()
            .filter(|label| !label.is_empty())
            .map_or(INLINE_BASE64_SHOWN, file_for_display)
    }

    // Constructs the filename string for metadata.  Note label will be used
    // in metadata instead if specified.  Errors include it too, so an inlined
    // file's bytes are left out.
    fn filename(&self) -> String {
        if let Some(label) = &self.label {
            // Return label if we have one
            return label.clone();
        }

        // Base of filename is "file|extract" or just "file"
        let file = file_for_display(&self.file);
        let filename_base = if let Some(extract) = &self.extract {
            format!("{file}|{extract}")
        } else {
            file.to_string()
        };

        // If location specified, append "|start=0x...,length=0x..."
        let filename_base = if let Some(location) = &self.location {
            format!(
                "{}|start={:#X},length={:#X}",
                filename_base, location.start, location.length
            )
        } else {
            filename_base
        };

        // Record any transforms, so the metadata says how the served bytes
        // were derived from the named source and not just where they came
        // from.  Uses the same text encoding as the CLI's `transform=` key.
        if self.transform.is_empty() {
            filename_base
        } else {
            format!(
                "{}|transform={}",
                filename_base,
                format_transform_list(&self.transform)
            )
        }
    }
}

/// The prefix of a chip's [`file`](ChipConfig::file) holding the file's
/// base64-encoded bytes rather than its path or URL.
pub const INLINE_BASE64: &str = "base64:";

/// The display text for a file inlined as base64.
const INLINE_BASE64_SHOWN: &str = "base64:...";

/// `file`, a chip's [`file`](ChipConfig::file) or a name made from one, for
/// display. A file inlined as base64 is replaced by a placeholder.
/// [`ChipConfig::file_for_display`] uses an inlined file's label where it has
/// one.
pub fn file_for_display(file: &str) -> &str {
    if file.starts_with(INLINE_BASE64) {
        INLINE_BASE64_SHOWN
    } else {
        file
    }
}

/// Details about a file to be loaded by the caller
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub struct FileSpec {
    /// File ID to be used when adding the loaded file to the builder
    pub id: usize,

    /// Optional description for this file.  Provided for information only.
    pub description: Option<String>,

    /// Filename or URL of the ROM image to be loaded
    pub source: String,

    /// Optional extract path within an archive (zip/tar) if the file pointed
    /// to is an archive.  If extract is present, the file at that path within
    /// the archive should be extracted before returning the data to the
    /// builder.
    pub extract: Option<String>,

    /// Size handling configuration for this ROM.  Provided for information
    /// only.
    pub size_handling: SizeHandling,

    /// Format of the supplied ROM image.  The caller loads the raw bytes
    /// regardless of format; decoding (e.g. Intel HEX) is performed by the
    /// builder.  Provided for information only.
    #[serde(default)]
    pub format: FileFormat,

    /// For Intel HEX images, the load address mapping to ROM byte 0.  Provided
    /// for information only.
    #[serde(default)]
    pub load_address: LoadAddress,

    /// Type of Chip.  Provided for information only.
    pub chip_type: ChipType,

    /// Size of the ROM in bytes.  Provided for information only.
    pub rom_size: usize,

    /// Optional Chip Select 1 logic - only valid for ROM Types that have CS1.
    /// Provided for information only.
    pub cs1: Option<CsLogic>,

    /// Optional Chip Select 2 logic - only valid for ROM Types that have CS2.
    /// Provided for information only.
    pub cs2: Option<CsLogic>,

    /// Optional Chip Select 3 logic - only valid for ROM Types that have CS3.
    /// Provided for information only.
    pub cs3: Option<CsLogic>,

    /// Optional Chip Select 4 logic - only valid for ROM Types that have CS4.
    /// Provided for information only.
    pub cs4: Option<CsLogic>,

    /// Optional Chip Enable logic override.  Provided for information only.
    pub ce: Option<CsLogic>,

    /// Optional Output Enable logic override.  Provided for information only.
    pub oe: Option<CsLogic>,

    /// ROM Set ID that this file belongs to.  Provided for information only.
    pub set_id: usize,

    /// ROM Set type that this file belongs to.  Provided for information only.
    pub set_type: ChipSetType,

    /// Optional ROM Set description that this file belongs to.  Provided for
    /// information only.
    pub set_description: Option<String>,
}

/// File data loaded by the caller, passed back to the builder.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub struct FileData {
    /// File ID as per FileSpec
    pub id: usize,

    /// File data
    pub data: alloc::vec::Vec<u8>,
}

impl FileData {
    /// Creates the loaded contents of the file identified by `id` in the
    /// corresponding [`FileSpec`].
    pub fn new(id: usize, data: alloc::vec::Vec<u8>) -> Self {
        Self { id, data }
    }
}

/// Location within a larger Chip image that the specific image to use resides
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub struct Location {
    /// Start of the image within the larger Chip image
    pub start: usize,

    /// Length of the image within the larger Chip image.  Must match the
    /// selected Chip type, or SizeHandling will be applied.
    pub length: usize,
}

impl Location {
    /// Creates a location `length` bytes long, starting at `start` within the
    /// supplied image.
    pub fn new(start: usize, length: usize) -> Self {
        Self { start, length }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use onerom_config::hw::BOARDS;

    /// Only a board that supports external flash supports a size with a
    /// second flash chip.
    #[test]
    fn a_second_chip_needs_external_flash() {
        let fire_40_a = Board::try_from_str("fire-40-a").unwrap();
        let fire_24_f = Board::try_from_str("fire-24-f").unwrap();
        for &size in BoardSize::supported_values() {
            assert!(board_supports_size(fire_40_a, size), "{size}");
            let second = FlashChips::new(Variant::RP2350, size).second().is_some();
            assert_eq!(board_supports_size(fire_24_f, size), !second, "{size}");
        }
    }

    #[test]
    fn every_board_supports_m() {
        for board in BOARDS {
            assert!(board_supports_size(board, BoardSize::M), "{board:?}");
        }
    }

    #[test]
    fn only_a_board_that_supports_external_flash_supports_l() {
        for board in [Board::Fire32A, Board::Fire40A, Board::Fire40C] {
            assert!(board_supports_size(board, BoardSize::L), "{board:?}");
        }
        for board in [Board::Fire24A, Board::Fire28D, Board::Ice24J, Board::Ice28A] {
            assert!(!board_supports_size(board, BoardSize::L), "{board:?}");
        }
        for board in BOARDS {
            assert_eq!(
                board_supports_size(board, BoardSize::L),
                board.external_flash_cs_pin().is_some(),
                "{board:?}"
            );
        }
    }

    /// A second chip is supported where the board and the firmware both
    /// support a size with one.
    #[test]
    fn a_second_chip_needs_the_board_and_the_firmware() {
        let fire_40_a = Board::try_from_str("fire-40-a").unwrap();
        let fire_24_f = Board::try_from_str("fire-24-f").unwrap();
        let old = FirmwareVersion::new(0, 7, 3, 0);
        let new = FirmwareVersion::new(0, 8, 0, 0);
        assert!(second_chip_supported(fire_40_a, new));
        assert!(!second_chip_supported(fire_40_a, old));
        assert!(!second_chip_supported(fire_24_f, new));
    }

    /// The ROM budget is the flash less the firmware and metadata regions -
    /// 1984KB of the RP2350's 2MB. Both builder paths bound their composed ROM
    /// data with this, so a wrong value here silently changes what builds.
    #[test]
    fn rom_data_space_excludes_the_firmware_and_metadata_regions() {
        let space = rom_data_space(Variant::RP2350);
        assert_eq!(space, 1984 * 1024);
        let first = onerom_metadata::otp::FlashLayout::of(BoardSize::M).cs0;
        assert_eq!(
            space,
            onerom_metadata::otp::flash_size_bytes(first) - FIRMWARE_SIZE - MAX_METADATA_LEN
        );
        assert_eq!(rom_data_space(Variant::RP2350B), space);
    }

    /// A single slot can be at most MAX_IMAGE_SIZE, which must stay well inside
    /// the whole-flash budget - otherwise the per-slot RAM cap, not flash,
    /// would be what limits a single-image build.
    #[test]
    fn a_single_slot_fits_the_rom_budget() {
        assert!(MAX_IMAGE_SIZE < rom_data_space(Variant::RP2350));
    }
}
