// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! The flash operations that program an image file onto a One ROM.

use alloc::vec;
use alloc::vec::Vec;

use onerom_gen::FlashChips;

/// A flash sector, the smallest area flash erases.
pub const SECTOR_SIZE: u32 = 4096;

/// A flash page, the smallest area flash writes.
const PAGE_SIZE: usize = 256;

/// The flash operations that program an image file, in the order to run them.
///
/// An image file holds the first flash chip's contents. Where it's longer than
/// the first chip, the second chip's contents follow at the offset of the first
/// chip's length.
///
/// An image that uses the second chip erases the whole first chip before it
/// touches the second. A run that stops part way leaves the first chip without
/// firmware, so the One ROM stays in the bootloader. It never boots with
/// metadata pointing at another image's data on the second chip.
///
/// The first chip's first sector contains the boot header and is written last. If
/// programming is interrupted One ROM stays in the bootloader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlashPlan<'a> {
    steps: Vec<FlashStep<'a>>,
}

impl<'a> FlashPlan<'a> {
    /// Plans programming `image` onto a board with `chips`.
    pub fn new(image: &'a [u8], chips: &FlashChips) -> Result<Self, FlashPlanError> {
        let first = chips.first();
        let first_len = first.len();
        if image.len() <= first_len {
            let mut steps = vec![FlashStep::Erase {
                addr: first.start,
                len: sectors(image.len()),
            }];
            steps.extend(first_chip_writes(first.start, image));
            return Ok(Self { steps });
        }

        let second = chips.second().ok_or(FlashPlanError::SecondChipRequired)?;
        if image.len() > first_len + second.len() {
            return Err(FlashPlanError::TooLarge);
        }
        let (first_data, second_data) = image.split_at(first_len);
        let mut steps = vec![
            FlashStep::Erase {
                addr: first.start,
                len: first.end - first.start,
            },
            FlashStep::Erase {
                addr: second.start,
                len: sectors(second_data.len()),
            },
            FlashStep::Write {
                addr: second.start,
                data: second_data,
            },
        ];
        steps.extend(first_chip_writes(first.start, first_data));
        Ok(Self { steps })
    }

    /// Plans replacing the sector at `addr` with `sector`.
    ///
    /// The first page is written last, so a run that stops part way leaves it
    /// erased.
    pub fn sector(addr: u32, sector: &'a [u8; SECTOR_SIZE as usize]) -> Self {
        let (first, rest) = sector.split_at(PAGE_SIZE);
        Self {
            steps: vec![
                FlashStep::Erase {
                    addr,
                    len: SECTOR_SIZE,
                },
                FlashStep::Write {
                    addr: addr + PAGE_SIZE as u32,
                    data: rest,
                },
                FlashStep::Write { addr, data: first },
            ],
        }
    }

    /// The operations, in the order to run them.
    pub fn steps(&self) -> &[FlashStep<'a>] {
        &self.steps
    }
}

/// Writes `data` to the first chip at `start`, with the first sector last.
fn first_chip_writes(start: u32, data: &[u8]) -> impl Iterator<Item = FlashStep<'_>> {
    let (first, rest) = data.split_at(data.len().min(SECTOR_SIZE as usize));
    let rest = FlashStep::Write {
        addr: start + SECTOR_SIZE,
        data: rest,
    };
    let first = FlashStep::Write {
        addr: start,
        data: first,
    };
    [rest, first]
        .into_iter()
        .filter(|step| !matches!(step, FlashStep::Write { data: [], .. }))
}

/// `len` bytes rounded up to whole sectors. `len` is at most a chip's length.
fn sectors(len: usize) -> u32 {
    (len as u32).next_multiple_of(SECTOR_SIZE)
}

/// One flash operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FlashStep<'a> {
    /// Erase whole sectors.
    Erase {
        /// The first address to erase.
        addr: u32,
        /// The bytes to erase, a multiple of the 4KB sector.
        len: u32,
    },
    /// Write to erased flash.
    Write {
        /// The first address to write.
        addr: u32,
        /// The bytes to write.
        data: &'a [u8],
    },
}

/// Why an image file can't be programmed onto a board.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FlashPlanError {
    /// The image is longer than the first chip and the board doesn't have a
    /// second.
    #[error("the image requires a board size larger than M")]
    SecondChipRequired,

    /// The image is longer than the board's flash chips together.
    #[error("the image is larger than this board's flash")]
    TooLarge,
}
