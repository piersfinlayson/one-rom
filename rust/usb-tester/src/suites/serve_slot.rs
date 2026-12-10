// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! ONEROM_CMD_SERVE_SLOT, read back through the active RAM slot and
//! `ORA_METADATA_KEY_ROM_SLOT_INDEX`.
//!
//! Which flash slots match the booted slot is the plugin API tester's to check.
//! Here a scenario builds the slot it needs in the ROM slot table, from a copy
//! of the booted slot, and puts the table back after.  A scenario serving into
//! the other RAM slot is skipped with one RAM slot, and the one serving over
//! the only RAM slot is skipped with more.

use onerom_fw_emulator::ffi::{
    api_id_t, api_id_t_ORA_ID_CHECK_FLASH_SLOT, api_id_t_ORA_ID_SET_ACTIVE_RAM_SLOT_EXT,
    api_id_t_ORA_ID_SET_ROM_SLOT_INDEX, ora_metadata_key_t_ORA_METADATA_KEY_ROM_SLOT_INDEX,
};
use onerom_fw_emulator::{Emulator, ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS, OraResult, RomSlotSetup};
use onerom_metadata::{LIVE_ROM_BASE_ADDR, ONEROM_FIRMWARE_OVERRIDES_SIZE};
use onerom_plugin_tester::run::Outcome;

use crate::device::Device;
use crate::{Ctx, Scenario};

use super::picobootx::{INVALID_ARG, NOT_PERMITTED, OK, PRECONDITION_NOT_MET, caps, u32_at};

const CMD_SERVE_SLOT: u8 = 0x07;
const FEAT_SERVE_SLOT: u32 = 1 << 6;
const ALLOW_MISMATCH: u8 = 1 << 0;
const ALLOW_OVERWRITE: u8 = 1 << 1;

const INVALID_CMD_LENGTH: i32 = 2;
const UNKNOWN_ERROR: i32 = 8;
const BUFFER_TOO_SMALL: i32 = 12;
const INVALID_DATA: i32 = 15;

const ROM_SLOTS: u32 = ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS;

fn serve_args(flash_slot: u8, flags: u8) -> [u8; 16] {
    let mut args = [0u8; 16];
    args[0] = flash_slot;
    args[1] = flags;
    args
}

fn serve(dev: &mut Device, flash_slot: u8, flags: u8) -> i32 {
    dev.dispatch(CMD_SERVE_SLOT, 0, &serve_args(flash_slot, flags))
}

/// The slot served, as (active RAM slot, ROM_SLOT_INDEX).
fn served(emu: &Emulator) -> Result<(u8, u32), String> {
    let (r, ram_slot) = emu.get_active_ram_slot();
    let ram_slot = ram_slot.ok_or(format!("the active RAM slot: {r:?}"))?;
    let (r, index) = emu.get_metadata_uint(ora_metadata_key_t_ORA_METADATA_KEY_ROM_SLOT_INDEX);
    let index = index.ok_or(format!("ROM_SLOT_INDEX: {r:?}"))?;
    Ok((ram_slot, index))
}

/// The plugin slots ahead of the ROM slots, which ROM_SLOT_INDEX counts.
fn plugin_slots(emu: &Emulator) -> u32 {
    u32::from(emu.get_flash_slot_count(0) - emu.get_flash_slot_count(ROM_SLOTS))
}

/// The booted ROM slot, as `onerom inspect slots` numbers it.
fn booted_slot(emu: &Emulator) -> Result<u8, String> {
    let (_, index) = served(emu)?;
    Ok((index - plugin_slots(emu)) as u8)
}

/// Make the first ROM slot other than the booted one a copy of it, image
/// included, with `change` made, until [`Emulator::restore_rom_slots`].
/// Returns it, or `None` where the config has one ROM slot.
fn built_slot(
    emu: &Emulator,
    change: impl FnOnce(&mut RomSlotSetup),
) -> Result<Option<u8>, String> {
    let booted = booted_slot(emu)?;
    let Some(slot) = (0..emu.get_flash_slot_count(ROM_SLOTS)).find(|&slot| slot != booted) else {
        return Ok(None);
    };
    let plugins = plugin_slots(emu) as u8;
    let rom_slot = plugins + slot;
    Emulator::copy_rom_slot(rom_slot, plugins + booted);
    let mut setup = Emulator::rom_slot_setup(rom_slot);
    change(&mut setup);
    Emulator::set_rom_slot_setup(rom_slot, &setup);
    if !Emulator::rom_slot_in_flash(rom_slot) {
        Emulator::restore_rom_slots();
        return Err(format!(
            "ROM slot {slot} built from the booted slot is outside the flash"
        ));
    }
    Ok(Some(slot))
}

/// Run `body` with a slot built by [`built_slot`], and put the table back.
fn with_built_slot(
    dev: &mut Device,
    change: impl FnOnce(&mut RomSlotSetup),
    body: impl FnOnce(&mut Device, u8) -> Result<(), String>,
) -> Result<Outcome, String> {
    let Some(slot) = built_slot(dev.emulator(), change)? else {
        return Ok(Outcome::Skip("one ROM slot".to_string()));
    };
    let result = body(dev, slot);
    Emulator::restore_rom_slots();
    result.map(|()| Outcome::Pass)
}

/// The same size and a different setup.  The firmware overrides change, which
/// serving doesn't read after boot.
fn set_up_differently(setup: &mut RomSlotSetup) {
    match &mut setup.firmware_overrides {
        Some(bytes) => bytes[ONEROM_FIRMWARE_OVERRIDES_SIZE - 1] ^= 0x01,
        None => setup.firmware_overrides = Some(vec![0; ONEROM_FIRMWARE_OVERRIDES_SIZE]),
    }
}

/// The RAM slot a serve copies into, and the flags it needs: the other RAM
/// slot, or with one RAM slot the active one and ONEROM_SERVE_ALLOW_OVERWRITE.
fn serve_target(emu: &Emulator) -> Result<(u8, u8), String> {
    match other_ram_slot(emu)? {
        Some(other) => Ok((other, 0)),
        None => Ok((served(emu)?.0, ALLOW_OVERWRITE)),
    }
}

/// The logical bytes of the image served.
fn image_served(dev: &mut Device) -> Result<Vec<u8>, String> {
    let (r, info) = dev.emulator().get_ram_slot_info(served(dev.emulator())?.0);
    let size = info.ok_or(format!("the RAM slot's info: {r:?}"))?.size;
    let (st, bytes) = dev.pb_read(LIVE_ROM_BASE_ADDR, size);
    if st != OK {
        return Err(format!("reading the image served answered {st}"));
    }
    Ok(bytes)
}

/// Serve `slot` and check it is served from the RAM slot `ram_slot`.
fn serve_and_check(dev: &mut Device, slot: u8, flags: u8, ram_slot: u8) -> Result<(), String> {
    let st = serve(dev, slot, flags);
    if st != OK {
        return Err(format!("SERVE_SLOT {slot} flags {flags:#x} answered {st}"));
    }
    let want = (ram_slot, plugin_slots(dev.emulator()) + u32::from(slot));
    let got = served(dev.emulator())?;
    if got != want {
        return Err(format!(
            "after SERVE_SLOT {slot}, RAM slot and ROM_SLOT_INDEX are {got:?}, not {want:?}"
        ));
    }
    Ok(())
}

/// Serving fails with `status` and leaves the slot served as it was.
fn refused(dev: &mut Device, slot: u8, flags: u8, status: i32) -> Result<(), String> {
    let before = served(dev.emulator())?;
    let st = serve(dev, slot, flags);
    if st != status {
        return Err(format!(
            "SERVE_SLOT {slot} flags {flags:#x} answered {st}, not {status}"
        ));
    }
    let after = served(dev.emulator())?;
    if after != before {
        return Err(format!(
            "a refused SERVE_SLOT {slot} changed the slot served from {before:?} to {after:?}"
        ));
    }
    Ok(())
}

/// The RAM slot a switch copies into.  None with one RAM slot.
fn other_ram_slot(emu: &Emulator) -> Result<Option<u8>, String> {
    if emu.get_ram_slot_count() == 1 {
        return Ok(None);
    }
    let (active, _) = served(emu)?;
    Ok(Some(if active == 0 { 1 } else { 0 }))
}

/// SERVE_SLOT is offered exactly when the firmware resolves all three calls.
fn the_capabilities_offer_serve_slot(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let all = WITHHELD
        .iter()
        .all(|&id| dev.emulator().plugin_lookup_valid(id));
    let offered = u32_at(&caps(dev)?, 4) & FEAT_SERVE_SLOT != 0;
    if all != offered {
        return Err(format!(
            "the firmware resolves all three calls: {all}, ONEROM_FEAT_SERVE_SLOT is set: {offered}"
        ));
    }
    Ok(Outcome::Pass)
}

/// Serving the booted slot copies it into the other RAM slot and serves that,
/// and serving it again goes back.  ROM_SLOT_INDEX stays the booted slot and
/// the image served is unchanged.
fn the_booted_slot_is_served_from_the_other_ram_slot(
    dev: &mut Device,
    _ctx: &Ctx,
) -> Result<Outcome, String> {
    let Some(other) = other_ram_slot(dev.emulator())? else {
        return Ok(Outcome::Skip("one RAM slot".to_string()));
    };
    let (first, _) = served(dev.emulator())?;
    let booted = booted_slot(dev.emulator())?;
    let image = image_served(dev)?;

    serve_and_check(dev, booted, 0, other)?;
    if image_served(dev)? != image {
        return Err("the image served differs after serving the booted slot".to_string());
    }
    serve_and_check(dev, booted, 0, first)?;
    Ok(Outcome::Pass)
}

/// A matching slot is served, its image replaces the booted slot's, and the
/// booted slot can be served again.
fn a_matching_slot_is_served(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let (target, flags) = serve_target(dev.emulator())?;
    let (first, _) = served(dev.emulator())?;
    let booted = booted_slot(dev.emulator())?;
    let image = image_served(dev)?;

    with_built_slot(
        dev,
        |_| {},
        |dev, slot| {
            serve_and_check(dev, slot, flags, target)?;
            serve_and_check(dev, booted, flags, first)?;
            if image_served(dev)? != image {
                return Err("the booted slot's image differs after serving it again".to_string());
            }
            Ok(())
        },
    )
}

/// A slot served differently from the booted slot is PRECONDITION_NOT_MET,
/// and is served with ONEROM_SERVE_ALLOW_MISMATCH.  The mismatch is reported
/// before one RAM slot is, so it is reported without
/// ONEROM_SERVE_ALLOW_OVERWRITE too.
fn a_mismatch_is_refused_unless_allowed(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let (target, flags) = serve_target(dev.emulator())?;
    with_built_slot(dev, set_up_differently, |dev, slot| {
        refused(dev, slot, 0, PRECONDITION_NOT_MET)?;
        refused(dev, slot, flags, PRECONDITION_NOT_MET)?;
        serve_and_check(dev, slot, flags | ALLOW_MISMATCH, target)
    })
}

/// A slot whose size differs is INVALID_DATA, with or without
/// ONEROM_SERVE_ALLOW_MISMATCH, and without ONEROM_SERVE_ALLOW_OVERWRITE with
/// one RAM slot.
fn a_slot_of_another_size_is_refused(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let (_, flags) = serve_target(dev.emulator())?;
    with_built_slot(
        dev,
        |setup| setup.size /= 2,
        |dev, slot| {
            refused(dev, slot, 0, INVALID_DATA)?;
            refused(dev, slot, flags, INVALID_DATA)?;
            refused(dev, slot, flags | ALLOW_MISMATCH, INVALID_DATA)
        },
    )
}

/// A slot past the last is INVALID_ARG, with or without
/// ONEROM_SERVE_ALLOW_MISMATCH, as are unknown flags.  The reserved bytes are
/// ignored.
fn bad_arguments_are_refused(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let past = dev.emulator().get_flash_slot_count(ROM_SLOTS);
    let flags = if dev.emulator().get_ram_slot_count() == 1 {
        ALLOW_OVERWRITE
    } else {
        0
    };
    refused(dev, past, flags, INVALID_ARG)?;
    refused(dev, past, flags | ALLOW_MISMATCH, INVALID_ARG)?;
    let booted = booted_slot(dev.emulator())?;
    refused(dev, booted, 1 << 2, INVALID_ARG)?;
    refused(dev, booted, 0x80, INVALID_ARG)?;

    let mut args = [0xFFu8; 16];
    args[0] = booted;
    args[1] = flags;
    let st = dev.dispatch(CMD_SERVE_SLOT, 0, &args);
    if st != OK {
        return Err(format!(
            "SERVE_SLOT with the reserved bytes set answered {st}"
        ));
    }
    Ok(Outcome::Pass)
}

/// SERVE_SLOT has no data phase.
fn a_data_phase_is_refused(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let st = dev.dispatch(CMD_SERVE_SLOT, 4, &serve_args(0, 0));
    if st != INVALID_CMD_LENGTH {
        return Err(format!("SERVE_SLOT with a data phase answered {st}"));
    }
    Ok(Outcome::Pass)
}

/// With one RAM slot SERVE_SLOT is BUFFER_TOO_SMALL, and with
/// ONEROM_SERVE_ALLOW_OVERWRITE the slot is copied over the image served and
/// recorded.
fn one_ram_slot_requires_overwrite(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    if dev.emulator().get_ram_slot_count() != 1 {
        return Ok(Outcome::Skip("more than one RAM slot".to_string()));
    }
    let booted = booted_slot(dev.emulator())?;
    refused(dev, booted, 0, BUFFER_TOO_SMALL)?;
    refused(dev, booted, ALLOW_MISMATCH, BUFFER_TOO_SMALL)?;

    // A poke records 0xFF, so the record afterwards is the switch's.
    poke_served(dev)?;
    let image = image_served(dev)?;
    serve_and_check(dev, booted, ALLOW_OVERWRITE, 0)?;
    let restored = image_served(dev)?;
    if restored == image {
        return Err("the poked byte is still served after the slot was copied over it".to_string());
    }
    Ok(Outcome::Pass)
}

/// Write one byte of the image served, so it isn't its flash slot any more.
fn poke_served(dev: &mut Device) -> Result<(), String> {
    let (st, byte) = dev.pb_read(LIVE_ROM_BASE_ADDR, 1);
    if st != OK {
        return Err(format!("reading the image served answered {st}"));
    }
    let st = dev.pb_write(LIVE_ROM_BASE_ADDR, &[!byte[0]]);
    if st != OK {
        return Err(format!("writing the image served answered {st}"));
    }
    Ok(())
}

/// A live ROM write records that the image served isn't a flash slot, and the
/// RAM slot served doesn't change.
fn a_live_write_records_no_slot(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let (ram_slot, _) = served(dev.emulator())?;
    poke_served(dev)?;
    let got = served(dev.emulator())?;
    if got != (ram_slot, 0xFF) {
        return Err(format!(
            "after a live write, RAM slot and ROM_SLOT_INDEX are {got:?}, not ({ram_slot}, 0xFF)"
        ));
    }
    Ok(Outcome::Pass)
}

/// One ROM serves no RAM slot, which the firmware can't describe to a plugin
/// as anything other than an error, so the command is UNKNOWN_ERROR.
fn no_active_ram_slot_is_an_unknown_error(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let emu = dev.emulator();
    let (_, info) = emu.get_ram_slot_info(served(emu)?.0);
    let addr = info.ok_or("the RAM slot's info")?.addr;
    let offset = rom_table_offset(emu, addr)?;
    // SAFETY: `offset` is rom_table's, and the original value goes back.
    unsafe { emu.poke_runtime_u32(offset, 0) };
    let st = serve(dev, 0, ALLOW_OVERWRITE);
    // SAFETY: as above.
    unsafe { dev.emulator().poke_runtime_u32(offset, addr) };
    if st != UNKNOWN_ERROR {
        return Err(format!("SERVE_SLOT with no RAM slot served answered {st}"));
    }
    Ok(Outcome::Pass)
}

/// The offset of runtime info's rom_table, which holds `addr`.  It is the one
/// word holding `addr` that makes the active RAM slot unreadable when changed.
fn rom_table_offset(emu: &Emulator, addr: u32) -> Result<usize, String> {
    let bytes = emu.runtime_info_bytes();
    let found: Vec<usize> = (0..bytes.len() / 4)
        .map(|i| i * 4)
        .filter(|&offset| {
            let word = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
            if word != addr {
                return false;
            }
            // SAFETY: an aligned offset inside the block, put back at once.
            unsafe { emu.poke_runtime_u32(offset, addr + 1) };
            let (r, _) = emu.get_active_ram_slot();
            unsafe { emu.poke_runtime_u32(offset, addr) };
            r == OraResult::InternalError
        })
        .collect();
    match found[..] {
        [offset] => Ok(offset),
        _ => Err(format!(
            "{} runtime info words behave like rom_table",
            found.len()
        )),
    }
}

/// The calls ONEROM_FEAT_SERVE_SLOT requires.
const WITHHELD: [api_id_t; 3] = [
    api_id_t_ORA_ID_CHECK_FLASH_SLOT,
    api_id_t_ORA_ID_SET_ACTIVE_RAM_SLOT_EXT,
    api_id_t_ORA_ID_SET_ROM_SLOT_INDEX,
];

fn withhold(id: api_id_t) {
    let ids = [id];
    // SAFETY: the shim copies the identifiers before returning.
    unsafe {
        onerom_plugin_tester::ffi::ora_host_test_withhold_api(ids.as_ptr(), ids.len() as u32)
    };
}

fn withhold_check(_emu: &Emulator) {
    withhold(WITHHELD[0]);
}

fn withhold_set_active(_emu: &Emulator) {
    withhold(WITHHELD[1]);
}

fn withhold_set_index(_emu: &Emulator) {
    withhold(WITHHELD[2]);
}

/// On firmware without one of the calls SERVE_SLOT isn't offered and is
/// NOT_PERMITTED.
fn the_command_is_not_permitted_without_the_api_calls(
    dev: &mut Device,
    _ctx: &Ctx,
) -> Result<Outcome, String> {
    if u32_at(&caps(dev)?, 4) & FEAT_SERVE_SLOT != 0 {
        return Err(
            "ONEROM_FEAT_SERVE_SLOT is set, but a call it requires is withheld".to_string(),
        );
    }
    refused(dev, 0, ALLOW_OVERWRITE, NOT_PERMITTED)?;
    Ok(Outcome::Pass)
}

/// On firmware without ORA_ID_SET_ROM_SLOT_INDEX a live write still succeeds.
fn a_live_write_without_the_record_call(dev: &mut Device, _ctx: &Ctx) -> Result<Outcome, String> {
    let before = served(dev.emulator())?;
    poke_served(dev)?;
    let after = served(dev.emulator())?;
    if after != before {
        return Err(format!(
            "a live write changed the slot served from {before:?} to {after:?}"
        ));
    }
    Ok(Outcome::Pass)
}

pub static SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "serve_slot.the_capabilities_offer_serve_slot",
        about: "serving a slot is offered exactly when the firmware resolves its three calls",
        run: the_capabilities_offer_serve_slot,
        before_start: None,
    },
    Scenario {
        name: "serve_slot.the_booted_slot_is_served_from_the_other_ram_slot",
        about: "serving the booted slot moves it to the other RAM slot and back",
        run: the_booted_slot_is_served_from_the_other_ram_slot,
        before_start: None,
    },
    Scenario {
        name: "serve_slot.a_matching_slot_is_served",
        about: "a slot served as the booted slot is served and recorded",
        run: a_matching_slot_is_served,
        before_start: None,
    },
    Scenario {
        name: "serve_slot.a_mismatch_is_refused_unless_allowed",
        about: "a slot served differently is PRECONDITION_NOT_MET unless allowed",
        run: a_mismatch_is_refused_unless_allowed,
        before_start: None,
    },
    Scenario {
        name: "serve_slot.a_slot_of_another_size_is_refused",
        about: "a slot of another size is INVALID_DATA, allowed or not",
        run: a_slot_of_another_size_is_refused,
        before_start: None,
    },
    Scenario {
        name: "serve_slot.bad_arguments_are_refused",
        about: "a slot past the last and unknown flags are INVALID_ARG",
        run: bad_arguments_are_refused,
        before_start: None,
    },
    Scenario {
        name: "serve_slot.a_data_phase_is_refused",
        about: "SERVE_SLOT with a data phase is INVALID_CMD_LENGTH",
        run: a_data_phase_is_refused,
        before_start: None,
    },
    Scenario {
        name: "serve_slot.one_ram_slot_requires_overwrite",
        about: "with one RAM slot the slot is copied over the image served only when allowed",
        run: one_ram_slot_requires_overwrite,
        before_start: None,
    },
    Scenario {
        name: "serve_slot.a_live_write_records_no_slot",
        about: "a live ROM write records that the image served isn't a flash slot",
        run: a_live_write_records_no_slot,
        before_start: None,
    },
    Scenario {
        name: "serve_slot.no_active_ram_slot_is_an_unknown_error",
        about: "SERVE_SLOT with no RAM slot served is UNKNOWN_ERROR",
        run: no_active_ram_slot_is_an_unknown_error,
        before_start: None,
    },
    Scenario {
        name: "serve_slot.not_permitted_without_check_flash_slot",
        about: "without ORA_ID_CHECK_FLASH_SLOT, SERVE_SLOT is NOT_PERMITTED",
        run: the_command_is_not_permitted_without_the_api_calls,
        before_start: Some(withhold_check),
    },
    Scenario {
        name: "serve_slot.not_permitted_without_set_active_ram_slot_ext",
        about: "without ORA_ID_SET_ACTIVE_RAM_SLOT_EXT, SERVE_SLOT is NOT_PERMITTED",
        run: the_command_is_not_permitted_without_the_api_calls,
        before_start: Some(withhold_set_active),
    },
    Scenario {
        name: "serve_slot.not_permitted_without_set_rom_slot_index",
        about: "without ORA_ID_SET_ROM_SLOT_INDEX, SERVE_SLOT is NOT_PERMITTED",
        run: the_command_is_not_permitted_without_the_api_calls,
        before_start: Some(withhold_set_index),
    },
    Scenario {
        name: "serve_slot.a_live_write_without_the_record_call",
        about: "without ORA_ID_SET_ROM_SLOT_INDEX a live write succeeds",
        run: a_live_write_without_the_record_call,
        before_start: Some(withhold_set_index),
    },
];
