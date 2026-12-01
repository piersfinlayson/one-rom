// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Specification: "Group 0x01 — GET_SERVED_SLOT_INFO".
//!
//! GET_SERVED_SLOT_INFO reports the flash slot being served, or 0xFF where the
//! RAM slot served doesn't hold an unchanged flash slot.  The response header
//! and data don't count as a change.  The device answers it from
//! `ROM_SLOT_INDEX`, the firmware's record of the slot served, which the device
//! keeps up to date in command mode too.  The command is valid in
//! command-response mode only, so a scenario about a command-mode command or an
//! exit reads `ROM_SLOT_INDEX` through the plugin API instead.
//! `ROM_SLOT_INDEX` counts plugin slots, so the booted slot's is
//! [`Ctx::set_idx`].
//!
//! The device keeps a record of the flash slot it loaded into a RAM slot, and
//! a switch to that RAM slot sets `ROM_SLOT_INDEX` from it.  A poke to that RAM
//! slot, NV_POKE_BEGIN staging in it, and a change another plugin makes to the
//! active RAM slot or `ROM_SLOT_INDEX`, clear the record.

use onerom_fw_emulator::{ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS, OraResult, ffi};

use crate::driver::{Bus, HDR_SIZE, POLL_LIMIT, Session, control, group, modify, nv};
use crate::{Ctx, Outcome};

/// GET_SERVED_SLOT_INFO's CMD in the Read group.
pub const GET_SERVED_SLOT_INFO: u8 = 0x09;

/// The value recording that the image served isn't a flash slot.
pub(super) const NONE: u8 = 0xFF;

pub(super) fn needs_second_slot(ctx: &Ctx) -> Outcome {
    Outcome::Skip(format!(
        "the device has one RAM slot (a {}), and this needs a RAM slot other than the one \
         being served",
        ctx.chip_type.name()
    ))
}

fn rom_slot_index(bus: &Bus) -> Result<u8, String> {
    match bus.metadata_uint(ffi::ora_metadata_key_t_ORA_METADATA_KEY_ROM_SLOT_INDEX) {
        (OraResult::Ok, Some(index)) => Ok(index as u8),
        (r, _) => Err(format!("reading ROM_SLOT_INDEX returned {r:?}")),
    }
}

pub(super) fn expect_index(bus: &Bus, want: u8, what: &str) -> Result<(), String> {
    let got = rom_slot_index(bus)?;
    if got != want {
        return Err(format!(
            "ROM_SLOT_INDEX is 0x{got:02X} {what}, expected 0x{want:02X}"
        ));
    }
    Ok(())
}

/// Read the probe until `ROM_SLOT_INDEX` is `want`, for a command whose effect
/// isn't otherwise visible on the bus.
pub(super) fn await_index(bus: &mut Bus, ctx: &Ctx, want: u8, what: &str) -> Result<(), String> {
    for _ in 0..POLL_LIMIT {
        if rom_slot_index(bus)? == want {
            return Ok(());
        }
        bus.read(ctx.probe_addr())?;
    }
    expect_index(bus, want, what)
}

fn served_slot_info(bus: &mut Bus, s: &Session) -> Result<Vec<u8>, String> {
    bus.issue_cmd(s, group::READ, GET_SERVED_SLOT_INFO, &[])
        .map_err(|e| format!("GET_SERVED_SLOT_INFO: {e}"))?;
    bus.read_data(s, 0, 4)
}

fn expect_served(
    bus: &mut Bus,
    s: &Session,
    flash_slot: u8,
    ram_slot: u8,
    what: &str,
) -> Result<(), String> {
    let got = served_slot_info(bus, s)?;
    if got != [flash_slot, ram_slot, 0, 0] {
        return Err(format!(
            "GET_SERVED_SLOT_INFO {what} reports {got:02X?}, expected flash slot \
             0x{flash_slot:02X}, RAM slot {ram_slot} and two zero bytes"
        ));
    }
    Ok(())
}

/// A flash slot that fails `ORA_ID_CHECK_FLASH_SLOT`, preferring one that fails
/// it for a reason other than its size, which the copy checks too.
fn mismatched_flash_slot(bus: &Bus) -> Option<(u8, OraResult)> {
    let emu = bus.emu();
    let count = emu.get_flash_slot_count(ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS);
    let failing: Vec<(u8, OraResult)> = (0..count)
        .map(|slot| {
            (
                slot,
                emu.check_flash_slot(slot, ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS),
            )
        })
        .filter(|(_, r)| *r != OraResult::Ok)
        .collect();
    failing
        .iter()
        .find(|(_, r)| *r != OraResult::InvalidSize)
        .or(failing.first())
        .copied()
}

fn no_mismatched_slot() -> Outcome {
    Outcome::Skip(
        "every flash slot can be served as the booted slot is, so there is no slot for the \
         device's check to fail"
            .to_string(),
    )
}

/// Read the probe until the device serves `ram_slot`, for a switch whose
/// effect isn't otherwise visible on the bus.
fn await_active(bus: &mut Bus, ctx: &Ctx, ram_slot: u8) -> Result<(), String> {
    for _ in 0..POLL_LIMIT {
        if bus.emu().get_active_ram_slot() == (OraResult::Ok, Some(ram_slot)) {
            return Ok(());
        }
        bus.read(ctx.probe_addr())?;
    }
    Err(format!(
        "the device isn't serving RAM slot {ram_slot} after switching to it"
    ))
}

/// Set `ROM_SLOT_INDEX` to 0xFF with a poke and put the byte back, so the
/// image served is its flash slot again but isn't recorded as one.  A scenario
/// starts here where the slot it records is the one booted.
pub(super) fn served_unrecorded(bus: &mut Bus, ctx: &Ctx) -> Result<(), String> {
    let addr = ctx.scratch_addr();
    let original = bus.read(addr)?;
    bus.poke_verified(ctx, addr, original ^ 0xFF)?;
    bus.poke_verified(ctx, addr, original)?;
    expect_index(bus, NONE, "after SLOT_POKE")
}

/// SWITCH_SLOT to a RAM slot the device has no record of records 0xFF.
pub fn switch_without_a_record_records_none(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    let Some(target) = ctx.inactive_ram_slot() else {
        return Ok(needs_second_slot(ctx));
    };
    expect_index(bus, ctx.set_idx as u8, "at boot")?;

    let page = ctx.command_page();
    bus.knock(page)?;
    bus.send_cmd(page, group::MODIFY, modify::SWITCH_SLOT, &[target])?;
    await_index(
        bus,
        ctx,
        NONE,
        "after SWITCH_SLOT to a RAM slot never loaded",
    )?;

    match bus.emu().get_active_ram_slot() {
        (OraResult::Ok, Some(slot)) if slot == target => Ok(Outcome::Pass),
        other => Err(format!(
            "after SWITCH_SLOT to RAM slot {target} the active RAM slot is {other:?}"
        )),
    }
}

/// LOAD_AND_EXIT into the RAM slot served records the flash slot loaded.
pub fn load_and_exit_records_the_slot(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    served_unrecorded(bus, ctx)?;
    let s = ctx.session();
    bus.enter_cmd_resp(&s)
        .map_err(|e| format!("ENTER_CMD_RESP: {e}"))?;

    bus.send_cmd(
        s.command_page,
        group::CONTROL,
        control::LOAD_AND_EXIT,
        &[ctx.active_ram_slot, ctx.boot_flash_slot()],
    )?;
    await_index(bus, ctx, ctx.set_idx as u8, "after LOAD_AND_EXIT")?;

    Ok(Outcome::Pass)
}

/// SWITCH_AND_EXIT to a RAM slot the device loaded records the flash slot
/// loaded.
pub fn switch_and_exit_records_the_slot_loaded(
    bus: &mut Bus,
    ctx: &Ctx,
) -> Result<Outcome, String> {
    let Some(target) = ctx.inactive_ram_slot() else {
        return Ok(needs_second_slot(ctx));
    };
    served_unrecorded(bus, ctx)?;
    let s = ctx.session();
    bus.enter_cmd_resp(&s)
        .map_err(|e| format!("ENTER_CMD_RESP: {e}"))?;

    bus.issue_cmd(
        &s,
        group::MODIFY,
        modify::LOAD_SLOT,
        &[target, ctx.boot_flash_slot()],
    )
    .map_err(|e| format!("LOAD_SLOT into RAM slot {target}: {e}"))?;
    bus.send_cmd(
        s.command_page,
        group::CONTROL,
        control::SWITCH_AND_EXIT,
        &[target],
    )?;
    await_index(bus, ctx, ctx.set_idx as u8, "after SWITCH_AND_EXIT")?;

    Ok(Outcome::Pass)
}

/// LOAD_SLOT of a flash slot that can't be served as the booted slot is fails,
/// and copies nothing.
pub fn load_fails_a_mismatched_slot(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    let Some((flash_slot, why)) = mismatched_flash_slot(bus) else {
        return Ok(no_mismatched_slot());
    };
    let addr = ctx.scratch_addr();
    let s = ctx.session();
    bus.enter_cmd_resp(&s)
        .map_err(|e| format!("ENTER_CMD_RESP: {e}"))?;

    let marker = bus.read(addr)? ^ 0xFF;
    bus.poke_slot_verified(&s, ctx.active_ram_slot, addr, marker)?;

    bus.expect_rejected(
        &s,
        group::MODIFY,
        modify::LOAD_SLOT,
        &[ctx.active_ram_slot, flash_slot],
    )
    .map_err(|e| {
        format!("LOAD_SLOT of flash slot {flash_slot}, which fails the check ({why:?}): {e}")
    })?;
    bus.expect_byte(addr, marker)
        .map_err(|e| format!("{e} — LOAD_SLOT of flash slot {flash_slot} failed but copied it"))?;
    expect_index(bus, NONE, "after SLOT_POKE and a failed LOAD_SLOT")?;

    Ok(Outcome::Pass)
}

/// LOAD_AND_EXIT of a flash slot that can't be served as the booted slot is
/// copies nothing, and the exit completes.
pub fn load_and_exit_fails_a_mismatched_slot(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    let Some((flash_slot, _)) = mismatched_flash_slot(bus) else {
        return Ok(no_mismatched_slot());
    };
    let addr = ctx.scratch_addr();
    let s = ctx.session();
    bus.enter_cmd_resp(&s)
        .map_err(|e| format!("ENTER_CMD_RESP: {e}"))?;

    let marker = bus.read(addr)? ^ 0xFF;
    bus.poke_slot_verified(&s, ctx.active_ram_slot, addr, marker)?;

    bus.send_cmd(
        s.command_page,
        group::CONTROL,
        control::LOAD_AND_EXIT,
        &[ctx.active_ram_slot, flash_slot],
    )?;
    // A command-mode poke is a fence only once the session has ended.
    bus.fence(ctx)
        .map_err(|e| format!("after LOAD_AND_EXIT of flash slot {flash_slot}: {e}"))?;
    bus.expect_byte(addr, marker).map_err(|e| {
        format!("{e} — LOAD_AND_EXIT of flash slot {flash_slot} failed the check but copied it")
    })?;

    Ok(Outcome::Pass)
}

/// SLOT_POKE to the RAM slot served records 0xFF.
pub fn poke_records_none(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    expect_index(bus, ctx.set_idx as u8, "at boot")?;
    let addr = ctx.scratch_addr();
    let value = bus.read(addr)? ^ 0xFF;
    bus.poke_verified(ctx, addr, value)?;
    expect_index(bus, NONE, "after SLOT_POKE to the RAM slot served")?;
    Ok(Outcome::Pass)
}

/// SLOT_POKE_ALL_BYTE to the RAM slot served records 0xFF.
pub fn poke_all_byte_records_none(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    expect_index(bus, ctx.set_idx as u8, "at boot")?;
    let value = bus.read(ctx.probe_addr())? ^ 0xFF;
    let page = ctx.command_page();
    bus.knock(page)?;
    bus.send_cmd(
        page,
        group::MODIFY,
        modify::SLOT_POKE_ALL_BYTE,
        &[value, ctx.active_ram_slot],
    )?;
    bus.await_byte(ctx.probe_addr(), value)?;
    expect_index(bus, NONE, "after SLOT_POKE_ALL_BYTE to the RAM slot served")?;
    Ok(Outcome::Pass)
}

/// Load a RAM slot, change it with `poke`, switch to it and require 0xFF.
fn poke_clears_the_record_with(
    bus: &mut Bus,
    ctx: &Ctx,
    poke: impl FnOnce(&mut Bus, &Session, u8, u32, u8) -> Result<(), String>,
) -> Result<Outcome, String> {
    let Some(target) = ctx.inactive_ram_slot() else {
        return Ok(needs_second_slot(ctx));
    };
    let addr = ctx.scratch_addr();
    let s = ctx.session();
    bus.enter_cmd_resp(&s)
        .map_err(|e| format!("ENTER_CMD_RESP: {e}"))?;

    bus.issue_cmd(
        &s,
        group::MODIFY,
        modify::LOAD_SLOT,
        &[target, ctx.boot_flash_slot()],
    )
    .map_err(|e| format!("LOAD_SLOT into RAM slot {target}: {e}"))?;
    let value = bus.read(addr)? ^ 0xFF;
    poke(bus, &s, target, addr, value)?;

    bus.send_cmd(
        s.command_page,
        group::MODIFY,
        modify::SWITCH_SLOT,
        &[target],
    )?;
    bus.await_byte(addr, value)
        .map_err(|e| format!("SWITCH_SLOT to RAM slot {target}: {e}"))?;
    expect_index(
        bus,
        NONE,
        "after SWITCH_SLOT to a RAM slot poked since it was loaded",
    )?;

    Ok(Outcome::Pass)
}

/// SLOT_POKE to the RAM slot loaded clears the record of it.
pub fn poke_clears_the_record(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    poke_clears_the_record_with(bus, ctx, |bus, s, slot, addr, value| {
        bus.poke_slot(s, slot, addr, value)
    })
}

/// SLOT_POKE_ALL_BYTE to the RAM slot loaded clears the record of it.
pub fn poke_all_byte_clears_the_record(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    poke_clears_the_record_with(bus, ctx, |bus, s, slot, _, value| {
        bus.issue_cmd(s, group::MODIFY, modify::SLOT_POKE_ALL_BYTE, &[value, slot])
            .map_err(|e| format!("SLOT_POKE_ALL_BYTE to RAM slot {slot}: {e}"))
    })
}

/// The most RAM slots the device lets a host name.  It stages an NV write in
/// RAM slots above these where it has enough of them.
const MAX_HOST_SLOTS: u32 = 170;

/// NV_POKE_BEGIN staging in the RAM slot loaded clears the record of it.
///
/// The device stages in the RAM slot the host names only where it doesn't have
/// enough RAM slots of its own.
pub fn nv_staging_clears_the_record(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    let Some(target) = ctx.inactive_ram_slot() else {
        return Ok(needs_second_slot(ctx));
    };
    let count = u32::from(ctx.ram_slot_count);
    let private = count.saturating_sub(MAX_HOST_SLOTS);
    if private > 0 && private >= ctx.nv_size.div_ceil(ctx.ram_slot_size) {
        return Ok(Outcome::Skip(
            "the device stages NV writes in RAM slots of its own".to_string(),
        ));
    }
    if ctx.ram_slot_size < ctx.nv_size {
        return Ok(Outcome::Skip(format!(
            "a {}-byte RAM slot can't stage the device's {}-byte NV storage",
            ctx.ram_slot_size, ctx.nv_size
        )));
    }

    let s = ctx.session();
    bus.enter_cmd_resp(&s)
        .map_err(|e| format!("ENTER_CMD_RESP: {e}"))?;
    bus.issue_cmd(
        &s,
        group::MODIFY,
        modify::LOAD_SLOT,
        &[target, ctx.boot_flash_slot()],
    )
    .map_err(|e| format!("LOAD_SLOT into RAM slot {target}: {e}"))?;
    bus.issue_cmd(&s, group::NV_STORAGE, nv::NV_POKE_BEGIN, &[target])
        .map_err(|e| format!("NV_POKE_BEGIN staging in RAM slot {target}: {e}"))?;
    bus.issue_cmd(&s, group::NV_STORAGE, nv::NV_POKE_DISCARD, &[])
        .map_err(|e| format!("NV_POKE_DISCARD: {e}"))?;

    bus.send_cmd(
        s.command_page,
        group::MODIFY,
        modify::SWITCH_SLOT,
        &[target],
    )?;
    await_active(bus, ctx, target)?;
    expect_index(
        bus,
        NONE,
        "after SWITCH_SLOT to a RAM slot NV_POKE_BEGIN staged in since it was loaded",
    )?;

    Ok(Outcome::Pass)
}

/// A session doesn't change the slot recorded, and GET_SERVED_SLOT_INFO reports
/// it in a session.  Each session ends with a different exit, and the next
/// entry proves the exit.
pub fn a_session_keeps_the_slot_recorded(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    let booted = ctx.set_idx as u8;
    let s = ctx.session();
    let region: Vec<u8> = (0..HDR_SIZE)
        .map(|i| bus.read(s.bch_start + i))
        .collect::<Result<_, _>>()?;

    let mut restore_args = region.clone();
    restore_args.push(HDR_SIZE as u8);
    let exits: [(&str, u8, Vec<u8>); 2] = [
        (
            "EXIT_CMD_RESP_SILENT",
            control::EXIT_CMD_RESP_SILENT,
            vec![],
        ),
        (
            "EXIT_CMD_RESP_RESTORE",
            control::EXIT_CMD_RESP_RESTORE,
            restore_args,
        ),
    ];

    bus.enter_cmd_resp(&s)
        .map_err(|e| format!("ENTER_CMD_RESP: {e}"))?;
    expect_index(bus, booted, "after ENTER_CMD_RESP")?;
    expect_served(
        bus,
        &s,
        ctx.boot_flash_slot(),
        ctx.active_ram_slot,
        "in a session",
    )?;
    bus.issue_cmd(&s, group::CONTROL, control::EXIT_CMD_RESP_ACK, &[])
        .map_err(|e| format!("EXIT_CMD_RESP_ACK: {e}"))?;
    expect_index(bus, booted, "after EXIT_CMD_RESP_ACK")?;

    for (name, cmd, args) in &exits {
        bus.enter_cmd_resp(&s)
            .map_err(|e| format!("ENTER_CMD_RESP before {name}: {e}"))?;
        bus.send_cmd(s.command_page, group::CONTROL, *cmd, args)?;
    }
    bus.enter_cmd_resp(&s)
        .map_err(|e| format!("ENTER_CMD_RESP after EXIT_CMD_RESP_RESTORE: {e}"))?;
    expect_index(
        bus,
        booted,
        "after EXIT_CMD_RESP_SILENT and EXIT_CMD_RESP_RESTORE",
    )?;

    bus.reset(ctx.command_page())?;
    bus.enter_cmd_resp(&s)
        .map_err(|e| format!("ENTER_CMD_RESP after RBCP_RESET: {e}"))?;
    expect_index(bus, booted, "after RBCP_RESET")?;

    Ok(Outcome::Pass)
}

/// SWITCH_SLOT in a session to the RAM slot loaded records the flash slot
/// loaded, and GET_SERVED_SLOT_INFO reports it.
pub fn switch_in_a_session_records_the_slot_loaded(
    bus: &mut Bus,
    ctx: &Ctx,
) -> Result<Outcome, String> {
    let Some(target) = ctx.inactive_ram_slot() else {
        return Ok(needs_second_slot(ctx));
    };
    served_unrecorded(bus, ctx)?;
    let s = ctx.session();
    bus.enter_cmd_resp(&s)
        .map_err(|e| format!("ENTER_CMD_RESP: {e}"))?;

    bus.issue_cmd(
        &s,
        group::MODIFY,
        modify::LOAD_SLOT,
        &[target, ctx.boot_flash_slot()],
    )
    .map_err(|e| format!("LOAD_SLOT into RAM slot {target}: {e}"))?;
    expect_served(
        bus,
        &s,
        NONE,
        ctx.active_ram_slot,
        "after LOAD_SLOT into another RAM slot",
    )?;

    // Sent rather than polled, as the back-channel moves to the new slot.
    bus.send_cmd(
        s.command_page,
        group::MODIFY,
        modify::SWITCH_SLOT,
        &[target],
    )?;
    await_active(bus, ctx, target)?;
    expect_index(
        bus,
        ctx.set_idx as u8,
        "after SWITCH_SLOT to the RAM slot loaded",
    )?;
    expect_served(
        bus,
        &s,
        ctx.boot_flash_slot(),
        target,
        "after SWITCH_SLOT to the RAM slot loaded",
    )?;

    Ok(Outcome::Pass)
}

/// LOAD_SLOT in a session into the RAM slot served records the flash slot
/// loaded, and GET_SERVED_SLOT_INFO reports it.
pub fn load_in_a_session_records_the_slot(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    served_unrecorded(bus, ctx)?;
    let s = ctx.session();
    bus.enter_cmd_resp(&s)
        .map_err(|e| format!("ENTER_CMD_RESP: {e}"))?;

    bus.issue_cmd(
        &s,
        group::MODIFY,
        modify::LOAD_SLOT,
        &[ctx.active_ram_slot, ctx.boot_flash_slot()],
    )
    .map_err(|e| format!("LOAD_SLOT into the RAM slot served: {e}"))?;
    expect_index(
        bus,
        ctx.set_idx as u8,
        "after LOAD_SLOT into the RAM slot served",
    )?;
    expect_served(
        bus,
        &s,
        ctx.boot_flash_slot(),
        ctx.active_ram_slot,
        "after LOAD_SLOT into the RAM slot served",
    )?;

    Ok(Outcome::Pass)
}

/// SLOT_POKE in a session to the RAM slot served records 0xFF, as it changes
/// ROM content.
pub fn poke_in_a_session_records_none(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    let s = ctx.session();
    bus.enter_cmd_resp(&s)
        .map_err(|e| format!("ENTER_CMD_RESP: {e}"))?;
    expect_served(
        bus,
        &s,
        ctx.boot_flash_slot(),
        ctx.active_ram_slot,
        "in a session",
    )?;

    let addr = ctx.scratch_addr();
    let value = bus.read(addr)? ^ 0xFF;
    bus.poke_slot(&s, ctx.active_ram_slot, addr, value)?;
    expect_served(
        bus,
        &s,
        NONE,
        ctx.active_ram_slot,
        "after SLOT_POKE to the RAM slot served",
    )?;

    Ok(Outcome::Pass)
}

/// Load a RAM slot in a session, end the session, let another plugin record
/// 0xFF, then switch to the RAM slot loaded in a new session.  The device
/// records the flash slot it loaded there, because it doesn't watch for another
/// plugin's changes, so the value can be out of date.
fn an_outside_change_keeps_the_record_for(
    bus: &mut Bus,
    ctx: &Ctx,
    target: u8,
) -> Result<Outcome, String> {
    let s = ctx.session();
    bus.enter_cmd_resp(&s)
        .map_err(|e| format!("ENTER_CMD_RESP: {e}"))?;
    bus.issue_cmd(
        &s,
        group::MODIFY,
        modify::LOAD_SLOT,
        &[target, ctx.boot_flash_slot()],
    )
    .map_err(|e| format!("LOAD_SLOT into RAM slot {target}: {e}"))?;
    bus.issue_cmd(&s, group::CONTROL, control::EXIT_CMD_RESP_ACK, &[])
        .map_err(|e| format!("EXIT_CMD_RESP_ACK: {e}"))?;

    let r = bus.emu().set_rom_slot_index(NONE);
    if r != OraResult::Ok {
        return Err(format!(
            "the other plugin's SET_ROM_SLOT_INDEX returned {r:?}"
        ));
    }

    bus.enter_cmd_resp(&s)
        .map_err(|e| format!("ENTER_CMD_RESP after the other plugin's change: {e}"))?;
    let active = match bus.emu().get_active_ram_slot() {
        (OraResult::Ok, Some(slot)) => slot,
        other => return Err(format!("reading the active RAM slot returned {other:?}")),
    };
    if active == target {
        bus.issue_cmd(&s, group::MODIFY, modify::SWITCH_SLOT, &[target])
            .map_err(|e| format!("SWITCH_SLOT to RAM slot {target}: {e}"))?;
    } else {
        // Sent rather than polled, as the back-channel moves to the new slot.
        bus.send_cmd(
            s.command_page,
            group::MODIFY,
            modify::SWITCH_SLOT,
            &[target],
        )?;
        await_active(bus, ctx, target)?;
    }
    // The switch has completed, so this is its record.
    expect_index(
        bus,
        ctx.set_idx as u8,
        "after SWITCH_SLOT to a RAM slot loaded before another plugin's change",
    )?;

    Ok(Outcome::Pass)
}

/// Another plugin's record doesn't clear the device's, for a RAM slot it isn't
/// serving.
pub fn an_outside_change_keeps_the_record(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    let Some(target) = ctx.inactive_ram_slot() else {
        return Ok(needs_second_slot(ctx));
    };
    an_outside_change_keeps_the_record_for(bus, ctx, target)
}

/// Another plugin's record doesn't clear the device's, for the RAM slot it is
/// serving.
pub fn an_outside_change_on_the_slot_served_keeps_the_record(
    bus: &mut Bus,
    ctx: &Ctx,
) -> Result<Outcome, String> {
    an_outside_change_keeps_the_record_for(bus, ctx, ctx.active_ram_slot)
}
