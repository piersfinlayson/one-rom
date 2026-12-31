// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Unified parsed device representation.
//!
//! [`ParsedDevice`] wraps either an original-format ([`Sdrr`]) or
//! schema-format ([`OneRom`]) parse result behind one interface, so callers
//! that only need facts common to both — firmware version, board, ROM layout,
//! which slot is being served — never have to branch on firmware generation.
//! Format-specific data remains reachable via [`as_original`] and [`as_schema`]
//! for the cases that genuinely need it.  Firmware other than One ROM is named
//! and not parsed - see [`ParsedDevice`].
//!
//! # Recognition vs parse errors
//!
//! [`ParsedDevice::parse_device`] is infallible: it always yields a
//! `ParsedDevice`, even for data that is not One ROM firmware at all. Two
//! separate questions follow from it, and callers should not conflate them:
//!
//! - [`is_recognised`] answers "is this One ROM or One ROM Lab?". It is the
//!   check to make before presenting a device or file to the user.
//! - [`parse_errors`] answers "what went wrong *within* a device we did
//!   recognise?". A recognised device may still carry non-fatal errors.
//!
//! # ROM layout
//!
//! [`ParsedDevice::slots`] gives a borrowed, allocation-free walk over the
//! device's ROM slots. Each [`SlotView`] is classified as a
//! [`SlotKind::Plugin`] or [`SlotKind::Rom`] — read from the parsed data, not
//! inferred from position — and carries two numberings that must not be
//! confused:
//!
//! - `slot_index` is the absolute position in flash, counting plugins. It is
//!   what the slot index the device reports as served refers to (see
//!   [`active_slot_index`]).
//! - `user_index` is the plugin-excluding number, assigned across `Rom` slots
//!   only. It is the number to show a user, who did not place the plugins and
//!   should not have to count past them; it is `None` for plugin slots.
//!
//! The slot list always comes from flash (the configured set). Only *which*
//! slot is active comes from runtime state, surfaced per-slot as
//! [`SlotView::active`] and never as a substitute slot list.
//!
//! A slot may hold more than one ROM ([`SlotView::roms`]) — multi-ROM sets and
//! banked images — so the walk is two levels: slots, each yielding one or more
//! [`RomView`]s.
//!
//! [`as_original`]: ParsedDevice::as_original
//! [`as_schema`]: ParsedDevice::as_schema
//! [`active_slot_index`]: ParsedDevice::active_slot_index
//! [`is_recognised`]: ParsedDevice::is_recognised
//! [`parse_errors`]: ParsedDevice::parse_errors
//! [`ParsedDevice::parse_device`]: crate::Parser::parse_device

#[cfg(not(feature = "std"))]
use alloc::borrow::Cow;
#[cfg(not(feature = "std"))]
use alloc::string::{String, ToString};
#[cfg(not(feature = "std"))]
use alloc::vec;
#[cfg(not(feature = "std"))]
use alloc::vec::Vec;
use core::fmt;
use core::ops::Range;
#[cfg(feature = "std")]
use std::borrow::Cow;

use onerom_config::fw::FirmwareVersion;
use onerom_config::hw::{Board, BoardSize};
use onerom_config::mcu::Variant;
use onerom_config::pin::ReservedPins;
use onerom_gen::{FlashChips, MIN_RESERVED_PINS_VERSION, SlotName};
use onerom_metadata::{
    DataDrive, DataSlew, FLASH_CS1_BASE_ADDR, MaybeKnown, OneromBoardSize, OneromRomInfo,
    OneromRomSlot, Pointer, RomSlotType, TOTAL_FLASH_SIZE_L, TOTAL_FLASH_SIZE_M,
    addr_mon_min_cs_act_to_ns, metadata_generation_for,
};

use crate::info::{Sdrr, SdrrRomInfo, SdrrRomSet};
use crate::onerom::OneRom;
use crate::readers::{MemoryReader, RegionKind};
use crate::types::SdrrRomType;
use crate::{ParseError, Parser, Reader};

/// A One ROM's parsed state, from either firmware generation, or which other
/// member of the One ROM family a device runs.
///
/// Constructed by [`Parser::parse_device`], which detects the firmware format
/// and delegates to the appropriate parser.  Callers that need
/// format-specific fields can downcast via [`as_original`] or [`as_schema`].
///
/// # Firmware other than One ROM
///
/// Every member of the One ROM family puts an `onerom_info_t` at the same
/// place in flash, and its `firmware_type` names the member. This crate
/// parses One ROM alone. Any other member gets its own variant, which doesn't
/// carry anything, and the caller reads the device with that member's parser:
///
/// | Variant | Firmware | Parser |
/// | --- | --- | --- |
/// | [`Lab`](Self::Lab) | One ROM Lab | [onerom-lab-parser](https://docs.rs/onerom-lab-parser) |
///
/// ```rust,ignore
/// let device = Parser::new(&mut reader).parse_device().await;
/// if matches!(device, ParsedDevice::Lab) {
///     let lab = onerom_lab_parser::LabParser::new(&mut reader).parse().await?;
/// }
/// ```
///
/// The accessors describe One ROM. For these variants
/// [`is_recognised`](Self::is_recognised) returns `true`, and the rest return
/// `None`, `false` or an empty result.
///
/// A member this build doesn't have a variant for isn't recognised, and its
/// parse error names the firmware type.
///
/// [`as_original`]: ParsedDevice::as_original
/// [`as_schema`]: ParsedDevice::as_schema
/// [`Parser::parse_device`]: crate::Parser::parse_device
// The schema variant carries the whole parsed tree and always will, so the
// two will keep differing by more than clippy's threshold.  Boxing one would
// put an allocation on every caller to quiet a lint.  Studio's device enum
// carries the same allow.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub enum ParsedDevice {
    /// Pre-v0.7.0 hand-crafted format.
    Original(Sdrr),

    /// v0.7.0+ schema-driven metadata format.
    Schema(OneRom),

    /// One ROM Lab, which onerom-lab-parser reads.
    Lab,
}

impl ParsedDevice {
    /// Returns `true` if a One ROM or a One ROM Lab was found.
    ///
    /// [`Parser::parse_device`] is infallible, so this is the check that
    /// distinguishes firmware this build knows from some other data.
    /// Original-format devices are recognised if either the flash or the RAM
    /// region parsed, schema-format devices if the firmware info structure was
    /// located, and a Lab always is.
    ///
    /// This is deliberately distinct from [`parse_errors`](Self::parse_errors),
    /// which reports non-fatal problems *within* a device that was recognised.
    /// A device can be recognised and still carry parse errors.
    ///
    /// [`Parser::parse_device`]: crate::Parser::parse_device
    pub fn is_recognised(&self) -> bool {
        match self {
            Self::Original(sdrr) => sdrr.flash.is_some() || sdrr.ram.is_some(),
            Self::Schema(onerom) => onerom.info().is_some(),
            Self::Lab => true,
        }
    }

    /// Returns `true` if the device was actively running when parsed.
    ///
    /// For original-format devices this means RAM info was successfully read.
    /// For schema-format devices this means runtime info was present.
    ///
    /// Note this reports what the *parse* found, which requires the reader to
    /// have been able to reach RAM. A caller that only read flash will always
    /// see `false` here, and should determine liveness by other means.
    pub fn is_running(&self) -> bool {
        match self {
            Self::Original(sdrr) => sdrr.is_running(),
            Self::Schema(onerom) => onerom.runtime().is_some(),
            Self::Lab => false,
        }
    }

    /// Returns the firmware version, if it could be determined.
    pub fn version(&self) -> Option<FirmwareVersion> {
        match self {
            Self::Original(sdrr) => sdrr.flash.as_ref().map(|f| f.version),
            Self::Schema(onerom) => {
                let info = onerom.info()?;
                Some(FirmwareVersion::new(
                    info.major_version,
                    info.minor_version,
                    info.patch_version,
                    info.build_number,
                ))
            }
            Self::Lab => None,
        }
    }

    /// Returns whether explicit firmware metadata is present, or `None` if it
    /// could not be determined.
    ///
    /// Always `Some(true)` for schema-format devices: the metadata region is
    /// what they are parsed from, so its presence is implied by the format.
    pub fn metadata_present(&self) -> Option<bool> {
        match self {
            Self::Original(sdrr) => sdrr.flash.as_ref().map(|f| f.metadata_present),
            Self::Schema(_) => Some(true),
            Self::Lab => None,
        }
    }

    /// Returns non-fatal parse errors encountered during parsing.
    ///
    /// These describe problems *within* a device.
    /// [`is_recognised`](Self::is_recognised) says whether a One ROM or One ROM
    /// Lab was found at all.
    pub fn parse_errors(&self) -> &[ParseError] {
        match self {
            Self::Original(sdrr) => sdrr
                .flash
                .as_ref()
                .map(|f| f.parse_errors.as_slice())
                .unwrap_or(&[]),
            Self::Schema(onerom) => onerom.parse_errors(),
            Self::Lab => &[],
        }
    }

    /// Returns the original-format data, or `None` for any other variant.
    pub fn as_original(&self) -> Option<&Sdrr> {
        if let Self::Original(sdrr) = self {
            Some(sdrr)
        } else {
            None
        }
    }

    /// Returns the schema-format data, or `None` for any other variant.
    pub fn as_schema(&self) -> Option<&OneRom> {
        if let Self::Schema(onerom) = self {
            Some(onerom)
        } else {
            None
        }
    }

    /// Returns the board type, if it could be determined.
    pub fn get_board(&self) -> Option<Board> {
        match self {
            Self::Original(sdrr) => sdrr.flash.as_ref().and_then(|f| f.board),
            Self::Schema(onerom) => {
                let hw_rev = &onerom.info()?.metadata.as_ref()?.hw.hw_rev;
                Board::try_from_str(hw_rev)
            }
            Self::Lab => None,
        }
    }

    /// Returns whether the device is USB capable
    pub fn is_usb_run_capable(&self) -> bool {
        match self {
            Self::Original(sdrr) => sdrr
                .flash
                .as_ref()
                .map(|f| f.is_usb_run_capable())
                .unwrap_or(false),
            Self::Schema(onerom) => {
                // Get the first ROM set if it exists
                let slot = match onerom.metadata() {
                    Some(metadata) => match metadata.rom_slots.first() {
                        Some(slot) => slot,
                        None => return false,
                    },
                    None => return false,
                };

                let rom_info = match slot.roms.first() {
                    Some(info) => info,
                    None => return false,
                };

                rom_info.rbcp_rom_type
                    == onerom_config::chip::ChipType::SystemPlugin.rbcp_chip_type()
            }
            Self::Lab => false,
        }
    }

    /// Returns a display MCU name, if determinable.
    ///
    /// Original devices report their specific MCU variant (e.g. "F411RE");
    /// schema devices report the board's MCU family (e.g. "RP2350").
    pub fn mcu_name(&self) -> Option<String> {
        match self {
            Self::Original(sdrr) => sdrr
                .flash
                .as_ref()
                .and_then(|f| f.mcu_variant)
                .map(|v| v.to_string()),
            Self::Schema(_) => self.get_board().map(|b| b.mcu_family().to_string()),
            Self::Lab => None,
        }
    }

    /// The absolute index of the flash slot the device reports as the one it
    /// is serving, or `None` where it reports none or isn't running.
    ///
    /// Neutralises the original `ram.rom_set_index` and the schema
    /// `runtime.rom_slot_index`; both count every slot, plugins included, and
    /// so line up with [`SlotView::slot_index`].
    ///
    /// Firmware from 0.8.2 can serve a different slot, or an image a host has
    /// changed, while it runs.  It reports none for an image that isn't a
    /// flash slot, and the index can be out of date where a host changed the
    /// image without saying so.
    pub fn active_slot_index(&self) -> Option<usize> {
        match self {
            Self::Original(sdrr) => sdrr.ram.as_ref().map(|r| r.rom_set_index as usize),
            Self::Schema(onerom) => onerom.runtime().map(|r| r.rom_slot_index as usize),
            Self::Lab => None,
        }
    }

    /// The board size runtime info records, where One ROM is running.
    /// Firmware before 0.8.0 doesn't record one, so its size is
    /// `BoardSizeUnknown`. `None` where runtime info wasn't read.
    pub fn runtime_board_size(&self) -> Option<MaybeKnown<OneromBoardSize>> {
        match self {
            Self::Schema(onerom) => onerom.runtime().map(|runtime| runtime.board_size),
            Self::Original(sdrr) => sdrr
                .ram
                .as_ref()
                .map(|_| MaybeKnown::Known(OneromBoardSize::BoardSizeUnknown)),
            Self::Lab => None,
        }
    }

    /// The pins reserved in the metadata. `None` where the metadata predates
    /// reserved pins or wasn't read.
    pub fn reserved_pins(&self) -> Option<ReservedPins> {
        let header = self.as_schema()?.metadata()?;
        let first = metadata_generation_for(MIN_RESERVED_PINS_VERSION)?;
        (header.version >= first)
            .then(|| ReservedPins::from_bits(header.reserved_sel_pins, header.reserved_x_pins))
    }

    /// The global address monitor minimum CS-active time in nanoseconds.
    /// `None` where it isn't set or the metadata wasn't read.
    pub fn addr_mon_min_cs_act_ns(&self) -> Option<u16> {
        addr_mon_min_cs_act_to_ns(self.as_schema()?.metadata()?.addr_mon_min_cs_act)
    }

    /// The global data pin slew rate. `None` where it isn't set or the metadata
    /// wasn't read.
    pub fn data_slew(&self) -> Option<MaybeKnown<DataSlew>> {
        self.as_schema()?.metadata()?.data_slew()
    }

    /// The global data pin drive strength. `None` where it isn't set or the
    /// metadata wasn't read.
    pub fn data_drive(&self) -> Option<MaybeKnown<DataDrive>> {
        self.as_schema()?.metadata()?.data_drive()
    }

    /// Iterates the device's ROM slots in flash order, classified and numbered.
    ///
    /// The slot list always comes from flash (the configured set), never from
    /// the single runtime slot; [`SlotView::active`] marks which one is live.
    /// Yields nothing when the relevant region failed to parse (no flash / no
    /// metadata) — corruption surfaces via [`parse_errors`](Self::parse_errors),
    /// not here.
    pub fn slots(&self) -> Slots<'_> {
        let active = self.active_slot_index();
        let inner = match self {
            Self::Original(sdrr) => match sdrr.flash.as_ref() {
                Some(info) => SlotsInner::Original(info.rom_sets.iter()),
                None => SlotsInner::Empty,
            },
            Self::Schema(onerom) => match onerom.metadata() {
                Some(md) => SlotsInner::Schema(md.rom_slots.iter()),
                None => SlotsInner::Empty,
            },
            Self::Lab => SlotsInner::Empty,
        };
        Slots {
            inner,
            active,
            idx: 0,
            user_idx: 0,
        }
    }

    /// Checks this device's slots against the flash chips and the length of
    /// the image file it was parsed from.
    ///
    /// The file holds the contents of the first flash chip, whose addresses
    /// are `first`, from its start. Anything past the first chip's length is
    /// the second chip's contents from [`FLASH_CS1_BASE_ADDR`].
    ///
    /// A Lab doesn't have ROM slots and passes.
    pub fn check_image_file(&self, len: usize, first: Range<u32>) -> Result<(), ImageFileError> {
        let first_len = first.len();
        let Some(used) = self.flash_used(first)? else {
            return Ok(());
        };
        if used.len > len {
            return Err(ImageFileError::TooShort {
                short_by: used.len - len,
            });
        }
        if len > first_len && !used.second_chip {
            return Err(ImageFileError::TooLong {
                too_long_by: len - first_len,
            });
        }
        Ok(())
    }

    /// The smallest board size this image requires.
    ///
    /// `None` for a Lab, an image whose MCU isn't known or one too big for
    /// any board size.
    pub fn min_board_size(&self) -> Option<BoardSize> {
        let mcu = match self {
            Self::Original(sdrr) => sdrr.flash.as_ref()?.mcu_variant?,
            // Schema-format firmware is RP2350-only.
            Self::Schema(_) => Variant::RP2350,
            Self::Lab => return None,
        };
        // The firmware and metadata come before the slots on the first chip.
        let used = self.flash_used(FlashChips::first_for(mcu)).ok()??;
        BoardSize::supported_values().iter().copied().find(|size| {
            let total = match size {
                BoardSize::M => TOTAL_FLASH_SIZE_M,
                BoardSize::L => TOTAL_FLASH_SIZE_L,
            };
            used.len <= total
        })
    }

    /// Reads each slot's stored data through `reader`, in slot order, from
    /// either flash chip. `None` for a slot without an image.
    ///
    /// Only a slot's own range is read. Firmware before
    /// [`MIN_SCHEMA_VERSION`](onerom_metadata::MIN_SCHEMA_VERSION) and a Lab
    /// don't have slots, so the list is empty.
    pub async fn read_slots<R: Reader>(
        &self,
        reader: &mut R,
    ) -> Result<Vec<Option<Vec<u8>>>, SlotReadError<R::Error>> {
        let count = self
            .as_schema()
            .and_then(OneRom::metadata)
            .map_or(0, |metadata| metadata.rom_slots.len());
        let mut slots = Vec::with_capacity(count);
        for slot in 0..count {
            slots.push(self.read_slot(reader, slot).await?);
        }
        Ok(slots)
    }

    /// Reads one slot's stored data through `reader`, from either flash chip.
    /// `None` for a slot without an image or a slot this device doesn't have.
    ///
    /// `slot` is the absolute index, counting plugins.
    pub async fn read_slot<R: Reader>(
        &self,
        reader: &mut R,
        slot: usize,
    ) -> Result<Option<Vec<u8>>, SlotReadError<R::Error>> {
        let Some(slots) = self
            .as_schema()
            .and_then(OneRom::metadata)
            .map(|metadata| &metadata.rom_slots)
        else {
            return Ok(None);
        };
        let Some(addr) = slots.get(slot).and_then(|rom_slot| rom_slot.data.addr()) else {
            return Ok(None);
        };
        let size = slots[slot].size;
        if size as usize > TOTAL_FLASH_SIZE_L {
            return Err(SlotReadError::TooLarge {
                slot: SlotName::of(slots, slot),
                size,
            });
        }
        let mut data = vec![0; size as usize];
        reader
            .read(addr, &mut data)
            .await
            .map_err(|error| SlotReadError::Read {
                slot: SlotName::of(slots, slot),
                addr,
                error,
            })?;
        Ok(Some(data))
    }

    /// The flash this device's slots use, laid out as an image file whose
    /// first chip has the addresses `first`. `None` for a Lab.
    fn flash_used(&self, first: Range<u32>) -> Result<Option<FlashUsed>, ImageFileError> {
        // Each slot's data pointer and size, in slot order.
        let slots: Vec<(Pointer, u32)> = match self {
            Self::Original(sdrr) => sdrr
                .flash
                .iter()
                .flat_map(|info| &info.rom_sets)
                .map(|set| (Pointer::new(set.data_ptr), set.size))
                .collect(),
            Self::Schema(onerom) => onerom
                .metadata()
                .into_iter()
                .flat_map(|md| &md.rom_slots)
                .map(|slot| (slot.data, slot.size))
                .collect(),
            Self::Lab => return Ok(None),
        };

        let first_len = first.len();
        // Where a slot's data ends in the file. `None` where it's outside both
        // chips so a file can't hold it.
        let file_end = |addr: u32, size: u32| {
            let end = u64::from(addr) + u64::from(size);
            let offset = if first.start <= addr && end <= u64::from(first.end) {
                end - u64::from(first.start)
            } else if addr >= FLASH_CS1_BASE_ADDR {
                first_len as u64 + end - u64::from(FLASH_CS1_BASE_ADDR)
            } else {
                return None;
            };
            usize::try_from(offset).ok()
        };

        let mut required = 0;
        let mut second_used = false;
        for (slot, (data, size)) in slots.into_iter().enumerate() {
            let Some(addr) = data.addr() else {
                continue;
            };
            second_used |= addr >= FLASH_CS1_BASE_ADDR;
            let Some(end) = file_end(addr, size) else {
                return Err(ImageFileError::BadAddress { slot, addr });
            };
            required = required.max(end);
        }
        Ok(Some(FlashUsed {
            len: required,
            second_chip: second_used,
        }))
    }
}

/// The flash an image's slots use.
struct FlashUsed {
    /// The length of an image file holding every slot's data.
    len: usize,
    /// Whether a slot is on the second chip.
    second_chip: bool,
}

/// Parses an image file.
///
/// The file's first `first.len()` bytes are the contents of the first flash
/// chip, whose addresses are `first`. Anything after them is the second chip's
/// contents from [`FLASH_CS1_BASE_ADDR`]. [`ParsedDevice::check_image_file`]
/// checks the file against the same layout.
pub async fn parse_image_file(data: &[u8], first: Range<u32>) -> ParsedDevice {
    let mut reader = image_file_reader(data, first);
    Parser::new(&mut reader).parse_device().await
}

/// A reader over an image file, laid out as [`parse_image_file`] reads it.
///
/// Parse with it before reading slots, as the parse sets where its flash
/// starts.
pub fn image_file_reader(data: &[u8], first: Range<u32>) -> MemoryReader {
    let (first_data, second_data) = data.split_at(data.len().min(first.len()));
    // The hardcoded base address looks odd here, as the STM32's base flash
    // address, but when using a memory reader, the parser will just figure it
    // out for itself based on what it finds in the image.
    let mut reader = MemoryReader::new(first_data.to_vec(), 0x0800_0000);
    if !second_data.is_empty() {
        reader.add_region(RegionKind::Flash, second_data.to_vec(), FLASH_CS1_BASE_ADDR);
    }
    reader
}

/// A slot whose data [`ParsedDevice::read_slots`] couldn't read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SlotReadError<E> {
    /// The reader failed.
    Read {
        /// The slot.
        slot: SlotName,
        /// The slot's data address.
        addr: u32,
        /// The reader's error.
        error: E,
    },
    /// The slot's size is larger than any One ROM's flash.
    TooLarge {
        /// The slot.
        slot: SlotName,
        /// The slot's size in bytes.
        size: u32,
    },
}

impl<E: fmt::Display> fmt::Display for SlotReadError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { slot, addr, error } => {
                write!(f, "{slot}'s data at {addr:#010x} couldn't be read: {error}")
            }
            Self::TooLarge { slot, size } => write!(f, "{slot} is too large: {size} bytes"),
        }
    }
}

/// Why an image file isn't laid out as One ROM's tools write one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageFileError {
    /// The file is shorter than its slots' data needs.
    TooShort {
        /// The bytes the file lacks before the end of the last slot's data.
        short_by: usize,
    },

    /// A slot's data is outside both flash chips so a file can't hold it.
    BadAddress {
        /// The first such slot's absolute index, counting plugins.
        slot: usize,
        /// The slot's data address.
        addr: u32,
    },

    /// The file is longer than the first flash chip without a slot on the
    /// second chip.
    TooLong {
        /// The file's length minus the first chip's.
        too_long_by: usize,
    },
}

impl fmt::Display for ImageFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort { short_by } => write!(f, "The image file ends {short_by} bytes short"),
            Self::BadAddress { slot, addr } => write!(
                f,
                "Slot {slot} is at {addr:#010x}, which isn't a valid address"
            ),
            Self::TooLong { too_long_by } => {
                write!(f, "The image file is {too_long_by} bytes too long")
            }
        }
    }
}

// ===========================================================================
// Neutral slot / ROM view
// ===========================================================================

/// High-level classification of a ROM slot.
///
/// Deliberately coarse: callers presenting a device summary care whether a slot
/// is a *user* ROM or firmware infrastructure, not which specific plugin it is.
/// The distinction is read from the parsed data (original: the ROM type;
/// schema: the slot type), not inferred from slot position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotKind {
    /// A plugin slot (system, user, or PIO). Not counted in the user-facing ROM
    /// numbering.
    Plugin,
    /// A ROM slot the user placed.
    Rom,
}

/// A single ROM image within a slot, borrowed from the parse.
#[derive(Debug)]
pub struct RomView<'a> {
    /// Human-readable ROM type (e.g. "27C512", "System Plugin"). Borrowed on
    /// the schema side; materialised from the enum on the original side.
    pub rom_type: Cow<'a, str>,
    /// Source filename or URL, if the firmware recorded one.
    pub filename: Option<&'a str>,
    /// Logical chip size in bytes.
    pub size: usize,
}

/// One ROM slot, borrowed from the parse.
///
/// See the [module documentation](self) for the distinction between
/// `slot_index` (absolute, counts plugins) and `user_index` (plugin-excluding).
#[derive(Debug)]
pub struct SlotView<'a> {
    /// Absolute slot index (counts plugins).
    pub slot_index: usize,
    /// User-facing ROM index (counts ROM slots only), or `None` for plugins.
    pub user_index: Option<usize>,
    /// Whether this slot is a plugin or a user ROM.
    pub kind: SlotKind,
    /// Whether the device reports this slot as the one it is serving (running
    /// devices only; always `false` when stopped).  No slot is marked where it
    /// reports none - see [`ParsedDevice::active_slot_index`].
    pub active: bool,
    roms: RomsBacking<'a>,
}

impl<'a> SlotView<'a> {
    /// Iterates the ROM images in this slot. A slot may hold more than one
    /// (multi-ROM sets, banked images).
    pub fn roms(&self) -> RomsIter<'a> {
        match self.roms {
            RomsBacking::Original(s) => RomsIter::Original(s.iter()),
            RomsBacking::Schema(s) => RomsIter::Schema(s.iter()),
        }
    }
}

// The `'a` slices are `Copy`, so `SlotView::roms` can hand back an iterator
// bound to the underlying parse (`'a`) rather than to the `&self` borrow — the
// views outlive the call.
#[derive(Clone, Copy, Debug)]
enum RomsBacking<'a> {
    Original(&'a [SdrrRomInfo]),
    Schema(&'a [OneromRomInfo]),
}

/// Iterator over the [`RomView`]s of a slot, over either backing.
pub enum RomsIter<'a> {
    #[doc(hidden)]
    Original(core::slice::Iter<'a, SdrrRomInfo>),
    #[doc(hidden)]
    Schema(core::slice::Iter<'a, OneromRomInfo>),
}

impl<'a> Iterator for RomsIter<'a> {
    type Item = RomView<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            RomsIter::Original(it) => it.next().map(|r| RomView {
                rom_type: Cow::Owned(r.rom_type.to_string()),
                filename: r.filename.as_deref(),
                size: r.rom_type.rom_size(),
            }),
            RomsIter::Schema(it) => it.next().map(|r| RomView {
                rom_type: Cow::Borrowed(r.rom_type.as_str()),
                filename: r.filename.as_deref(),
                size: r.chip_size as usize,
            }),
        }
    }
}

/// Iterator over a device's [`SlotView`]s, over either backing.
///
/// Returned by [`ParsedDevice::slots`].
pub struct Slots<'a> {
    inner: SlotsInner<'a>,
    active: Option<usize>,
    idx: usize,
    user_idx: usize,
}

enum SlotsInner<'a> {
    Original(core::slice::Iter<'a, SdrrRomSet>),
    Schema(core::slice::Iter<'a, OneromRomSlot>),
    Empty,
}

impl<'a> Iterator for Slots<'a> {
    type Item = SlotView<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let (kind, roms) = match &mut self.inner {
            SlotsInner::Original(it) => {
                let set = it.next()?;
                (sdrr_set_kind(set), RomsBacking::Original(&set.roms))
            }
            SlotsInner::Schema(it) => {
                let slot = it.next()?;
                (schema_slot_kind(slot), RomsBacking::Schema(&slot.roms))
            }
            SlotsInner::Empty => return None,
        };

        let slot_index = self.idx;
        self.idx += 1;

        let user_index = match kind {
            SlotKind::Rom => {
                let u = self.user_idx;
                self.user_idx += 1;
                Some(u)
            }
            SlotKind::Plugin => None,
        };

        Some(SlotView {
            slot_index,
            user_index,
            kind,
            active: self.active == Some(slot_index),
            roms,
        })
    }
}

/// Classify an original-format ROM set. A set is a plugin set iff its ROM is a
/// plugin type; plugin sets carry exactly one ROM.
fn sdrr_set_kind(set: &SdrrRomSet) -> SlotKind {
    match set.roms.first().map(|r| r.rom_type) {
        Some(SdrrRomType::SystemPlugin | SdrrRomType::UserPlugin | SdrrRomType::PioPlugin) => {
            SlotKind::Plugin
        }
        _ => SlotKind::Rom,
    }
}

/// Classify a schema-format slot by its declared slot type.
///
/// A slot type this build has no name for counts as a ROM, as it does in
/// `sdrr_set_kind` - calling it a plugin would hide it from the user-facing
/// numbering.
fn schema_slot_kind(slot: &OneromRomSlot) -> SlotKind {
    match slot.slot_type {
        MaybeKnown::Known(
            RomSlotType::RomSlotTypePluginSystem
            | RomSlotType::RomSlotTypePluginUser
            | RomSlotType::RomSlotTypePluginPio,
        ) => SlotKind::Plugin,
        // A RAM slot is user-placed and counted in the user-facing numbering,
        // so it belongs here rather than with the plugins.
        MaybeKnown::Known(
            RomSlotType::RomSlotTypeSingleRom
            | RomSlotType::RomSlotTypeBankedRom
            | RomSlotType::RomSlotTypeMultiRom
            | RomSlotType::RomSlotTypeSingleRam,
        ) => SlotKind::Rom,
        MaybeKnown::Unknown(_) => SlotKind::Rom,
    }
}
