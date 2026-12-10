// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! The ROM slot fields the plugin API records, and ROM slots a test builds.

use crate::Emulator;
use crate::ffi;

const BYTES_MAX: usize = ffi::FFI_ROM_SLOT_BYTES_MAX as usize;

/// A ROM slot's fields, with the structures it points to as bytes.
///
/// Read with [`Emulator::rom_slot_setup`], changed by a test and installed with
/// [`Emulator::set_rom_slot_setup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RomSlotSetup {
    /// Whether the slot has an image.  Installing `false` removes the image,
    /// and `true` keeps the slot's own.
    pub image: bool,
    pub size: u32,
    pub rom_count: u8,
    /// `rom_slot_type_t`
    pub slot_type: u8,
    /// `onerom_firmware_overrides_t`, or `None` for NULL.
    pub firmware_overrides: Option<Vec<u8>>,
    /// The structures `onerom_alg_config_t` points to, in its order, each with
    /// its parameters, or `None` for NULL.
    pub alg_parts: [Option<Vec<u8>>; 6],
    /// Each ROM's `onerom_rom_pin_map_t`.  The slot's ROMs are kept, so there
    /// are as many as the slot has.
    pub pin_maps: Vec<Vec<u8>>,
}

/// Bytes `read` copies to a buffer, or `None` where it copies none.
fn read_bytes(read: impl FnOnce(*mut u8) -> u16) -> Option<Vec<u8>> {
    let mut buf = [0u8; BYTES_MAX];
    let len = usize::from(read(buf.as_mut_ptr()));
    (len > 0).then(|| buf[..len].to_vec())
}

fn bytes_ptr(bytes: &Option<Vec<u8>>) -> (*const u8, u16) {
    bytes
        .as_ref()
        .map_or((std::ptr::null(), 0), |b| (b.as_ptr(), b.len() as u16))
}

impl Emulator {
    /// The slot One ROM booted with, as runtime info's `boot_slot_index` holds
    /// it.
    pub fn boot_slot_index(&self) -> u8 {
        unsafe { ffi::ffi_boot_slot_index() }
    }

    /// Write runtime info's `boot_slot_index`.
    ///
    /// # Safety
    ///
    /// Nothing in the firmware reads the slot at `index`, but a plugin
    /// launched afterwards is handed it, so `index` must be 0xFF or a slot in
    /// the ROM slot table.
    pub unsafe fn set_boot_slot_index(&self, index: u8) {
        unsafe { ffi::ffi_set_boot_slot_index(index) };
    }

    /// The index in the ROM slot table of runtime info's `current_rom_slot`,
    /// or `None` for NULL.
    pub fn current_rom_slot(&self) -> Option<u8> {
        match unsafe { ffi::ffi_current_rom_slot() } {
            0xFF => None,
            index => Some(index),
        }
    }

    /// Point runtime info's `current_rom_slot` at the slot at `index`, or at
    /// nothing for 0xFF.
    ///
    /// The plugin API reads the serving configuration through it, so `index`
    /// must be 0xFF or a slot in the ROM slot table.
    /// [`Self::set_rom_slot_setup`]'s spare counts.  [`Self::restore_rom_slots`]
    /// puts it back to what it was.
    ///
    /// # Safety
    ///
    /// The slot must outlive the pointer.
    pub unsafe fn set_current_rom_slot(&self, index: u8) {
        unsafe { ffi::ffi_set_current_rom_slot(index) };
    }

    /// ROM slot `index`'s setup.  `index` counts the plugin slots and may be
    /// [`Self::set_rom_slot_setup`]'s spare once the table is copied.
    pub fn rom_slot_setup(index: u8) -> RomSlotSetup {
        let rom_count = unsafe { ffi::ffi_rom_slot_rom_count(index) };
        RomSlotSetup {
            image: unsafe { ffi::ffi_rom_slot_has_image(index) } != 0,
            size: Self::rom_slot_size(index),
            rom_count,
            slot_type: unsafe { ffi::ffi_rom_slot_type(index) },
            firmware_overrides: read_bytes(|out| unsafe {
                ffi::ffi_rom_slot_overrides(index, out)
            }),
            alg_parts: std::array::from_fn(|part| {
                read_bytes(|out| unsafe { ffi::ffi_rom_slot_alg_part(index, part as u8, out) })
            }),
            pin_maps: (0..rom_count)
                .map(|rom| {
                    read_bytes(|out| unsafe { ffi::ffi_rom_slot_pin_map(index, rom, out) })
                        .unwrap_or_else(|| panic!("ROM slot {index} ROM {rom} has no pin map"))
                })
                .collect(),
        }
    }

    /// Make ROM slot `index` a copy of ROM slot `from`, image included, until
    /// [`Self::restore_rom_slots`].  The copy points to `from`'s structures
    /// until [`Self::set_rom_slot_setup`] changes it.  Both indexes are as
    /// for [`Self::set_rom_slot_setup`].
    pub fn copy_rom_slot(index: u8, from: u8) {
        unsafe { ffi::ffi_copy_rom_slot(index, from) };
    }

    /// Change ROM slot `index` to `setup` until [`Self::restore_rom_slots`].
    ///
    /// `index` counts the plugin slots.  It may also be the slot count: a
    /// spare past the last slot, which starts as a copy of the slot
    /// `current_rom_slot` points at.  The slot count doesn't include it, so
    /// only [`Self::set_current_rom_slot`] and [`Self::set_boot_slot_index`]
    /// reach it.  Each structure installs as a copy at a new address.
    pub fn set_rom_slot_setup(index: u8, setup: &RomSlotSetup) {
        unsafe {
            ffi::ffi_set_rom_slot_size(index, setup.size);
            if !setup.image {
                ffi::ffi_set_rom_slot_no_image(index);
            }
            ffi::ffi_set_rom_slot_type(index, setup.slot_type);
            let (ptr, len) = bytes_ptr(&setup.firmware_overrides);
            ffi::ffi_set_rom_slot_overrides(index, ptr, len);
            for (part, bytes) in setup.alg_parts.iter().enumerate() {
                let (ptr, len) = bytes_ptr(bytes);
                ffi::ffi_set_rom_slot_alg_part(index, part as u8, ptr, len);
            }
            for (rom, pin_map) in setup.pin_maps.iter().enumerate() {
                ffi::ffi_set_rom_slot_pin_map(
                    index,
                    rom as u8,
                    pin_map.as_ptr(),
                    pin_map.len() as u16,
                );
            }
            ffi::ffi_set_rom_slot_rom_count(index, setup.rom_count);
        }
    }

    /// Store ROM slot `index`'s absent firmware overrides and algorithm
    /// structures as erased flash rather than NULL, until
    /// [`Self::restore_rom_slots`].  [`Self::rom_slot_setup`] can't read the
    /// slot afterwards.
    pub fn set_rom_slot_erased(index: u8) {
        unsafe { ffi::ffi_set_rom_slot_erased(index) };
    }
}
