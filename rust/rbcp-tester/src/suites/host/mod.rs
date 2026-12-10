// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Host scenarios: does `onerom-rbcp-host` work against the device?
//!
//! One ROM Lab uses that crate to query a One ROM in its socket. These
//! scenarios run it here over emulated bus cycles, so it is tested without
//! hardware.

use std::ops::Range;

use onerom_fw_emulator::{OraResult, ffi};
use onerom_rbcp_host::{Config, Error, Session, command_mode, group, modify, read};

use crate::Scenario;
use crate::driver::{Bus, POLL_LIMIT};
use crate::{Ctx, Outcome};

mod lab;

pub static SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "host.identity",
        spec_ref: "onerom-rbcp-host: enter, GET_DEVICE_TYPE, GET_DEVICE_VERSION, GET_BOOT_SLOT_INFO, restore_and_exit",
        run: identity,
    },
    Scenario {
        name: "host.restore_on_drop",
        spec_ref: "onerom-rbcp-host: a session dropped without restore_and_exit",
        run: restore_on_drop,
    },
    Scenario {
        name: "host.frame",
        spec_ref: "onerom-rbcp-host: a frame's response data, a frame the device refuses, \
                   then restore_header_and_exit",
        run: frame,
    },
    Scenario {
        name: "host.send_frame",
        spec_ref: "onerom-rbcp-host: SWITCH_SLOT sent without waiting, then leave_open",
        run: send_frame,
    },
    Scenario {
        name: "host.command_mode",
        spec_ref: "onerom-rbcp-host: LOAD_SLOT then SWITCH_SLOT in command mode",
        run: command_mode_load_and_switch,
    },
    Scenario {
        name: "host.lab_bus_timing",
        spec_ref: "One ROM Lab's host bus: each line and R's sample at the burst's cycle",
        run: lab::bus_timing,
    },
    Scenario {
        name: "host.lab_c64_read",
        spec_ref: "One ROM Lab's host bus, c64 profile: a ROM read returns the ROM's data",
        run: lab::c64_read,
    },
    Scenario {
        name: "host.lab_c64_identity",
        spec_ref: "One ROM Lab's host bus, c64 profile: the identity query works unless the \
                   CS monitor captures the glitches",
        run: lab::c64_identity,
    },
    Scenario {
        name: "host.lab_enter_never_completed",
        spec_ref: "One ROM Lab's host bus, a glitch in front of ENTER_CMD_RESP's A7: enter \
                   fails as never completed and the back-channel is restored",
        run: lab::enter_never_completed,
    },
];

/// The tester's bus as `onerom-rbcp-host` reads it.
///
/// The crate's reads can't fail, so the first failure is kept here and
/// reported once the crate returns.
struct HostBus<'a, 'b> {
    bus: &'a mut Bus<'b>,
    error: Option<String>,
}

impl onerom_rbcp_host::Bus for HostBus<'_, '_> {
    fn read(&mut self, addr: u32) -> u8 {
        self.bus.read(addr).unwrap_or_else(|e| {
            self.error.get_or_insert(e);
            0xFF
        })
    }
}

impl HostBus<'_, '_> {
    fn check(&mut self) -> Result<(), String> {
        self.error.take().map_or(Ok(()), Err)
    }
}

fn config(ctx: &Ctx) -> Config {
    Config {
        command_page: ctx.command_page(),
        bch_start: ctx.bch_start(),
        bch_size: ctx.bch_size(),
        unobserved: ctx.unobserved,
        poll_limit: POLL_LIMIT,
    }
}

/// The identity query One ROM Lab makes, then a check that the session left
/// the image as it found it.
fn identity(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    let region = ctx.bch_start()..ctx.bch_start() + u32::from(ctx.bch_size());
    let before = read_region(bus, region.clone())?;
    let firmware_version = bus.device_version()?;

    let mut host = HostBus { bus, error: None };
    let mut session = Session::enter(&mut host, config(ctx)).map_err(|e| format!("enter: {e}"))?;

    let device_type = session
        .get_device_type()
        .map_err(|e| format!("GET_DEVICE_TYPE: {e}"))?;
    if device_type.as_bytes() != b"One ROM" {
        return Err(format!("device type {:?}", device_type.as_bytes()));
    }

    let version = session
        .get_device_version()
        .map_err(|e| format!("GET_DEVICE_VERSION: {e}"))?;
    if version.as_bytes() != firmware_version.as_bytes() {
        return Err(format!(
            "device version {:?}, firmware reports {firmware_version:?}",
            String::from_utf8_lossy(version.as_bytes())
        ));
    }

    let boot = session
        .get_boot_slot_info()
        .map_err(|e| format!("GET_BOOT_SLOT_INFO: {e}"))?;
    let want = (Some(ctx.boot_flash_slot()), Some(ctx.active_ram_slot));
    if (boot.flash_slot, boot.ram_slot) != want {
        return Err(format!("boot slot {boot:?}, expected {want:?}"));
    }

    session
        .restore_and_exit()
        .map_err(|e| format!("restore_and_exit: {e}"))?;
    host.check()?;

    expect_region(bus, region, &before, "restore_and_exit")
}

/// The back-channel region read over the bus.
fn read_region(bus: &mut Bus, region: Range<u32>) -> Result<Vec<u8>, String> {
    region.map(|a| bus.read(a)).collect()
}

fn expect_region(
    bus: &mut Bus,
    region: Range<u32>,
    before: &[u8],
    after: &str,
) -> Result<Outcome, String> {
    for (addr, &want) in region.zip(before) {
        let got = bus.read(addr)?;
        if got != want {
            return Err(format!(
                "after {after} 0x{addr:06X} serves 0x{got:02X}, was 0x{want:02X}"
            ));
        }
    }
    Ok(Outcome::Pass)
}

/// A session dropped part way through, as a failure drops it, restores the
/// back-channel.
fn restore_on_drop(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    let region = ctx.bch_start()..ctx.bch_start() + u32::from(ctx.bch_size());
    let before = read_region(bus, region.clone())?;

    let mut host = HostBus { bus, error: None };
    let mut session = Session::enter(&mut host, config(ctx)).map_err(|e| format!("enter: {e}"))?;
    session
        .get_device_type()
        .map_err(|e| format!("GET_DEVICE_TYPE: {e}"))?;
    drop(session);
    host.check()?;

    expect_region(bus, region, &before, "dropping the session")
}

/// GET_BOOT_SLOT_INFO's response data, then SWITCH_SLOT to RAM slot 0xAA,
/// which the device refuses. restore_header_and_exit then puts the header
/// back.
fn frame(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    let header = ctx.bch_start()..ctx.bch_start() + onerom_rbcp_host::HDR_SIZE;
    let before = read_region(bus, header.clone())?;

    let mut host = HostBus { bus, error: None };
    let mut session = Session::enter(&mut host, config(ctx)).map_err(|e| format!("enter: {e}"))?;
    let mut data = [0u8; 4];
    session
        .frame(&[group::READ, read::GET_BOOT_SLOT_INFO], &mut data)
        .map_err(|e| format!("GET_BOOT_SLOT_INFO: {e}"))?;
    let want = [ctx.boot_flash_slot(), ctx.active_ram_slot, 0, 0];
    if data != want {
        return Err(format!(
            "GET_BOOT_SLOT_INFO's data {data:02X?}, expected {want:02X?}"
        ));
    }
    let refused = session.frame(&[group::MODIFY, modify::SWITCH_SLOT, 0xAA], &mut []);
    if refused != Err(Error::Failed) {
        return Err(format!(
            "SWITCH_SLOT to 0xAA returned {refused:?}, expected a failure"
        ));
    }
    session.restore_header_and_exit();
    host.check()?;

    expect_region(bus, header, &before, "restore_header_and_exit")
}

/// LOAD_SLOT of the booted flash slot into another RAM slot, then SWITCH_SLOT
/// to it sent without waiting. The device switches, and records the flash
/// slot as host-control's last load.
fn send_frame(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    let Some(target) = ctx.inactive_ram_slot() else {
        return Ok(Outcome::Skip("the config has one RAM slot".to_string()));
    };
    let mut host = HostBus { bus, error: None };
    let mut session = Session::enter(&mut host, config(ctx)).map_err(|e| format!("enter: {e}"))?;
    session
        .frame(
            &[
                group::MODIFY,
                modify::LOAD_SLOT,
                target,
                ctx.boot_flash_slot(),
            ],
            &mut [],
        )
        .map_err(|e| format!("LOAD_SLOT: {e}"))?;
    session.send_frame(&[group::MODIFY, modify::SWITCH_SLOT, target]);
    session.leave_open();
    host.check()?;

    await_served(
        bus,
        ctx,
        target,
        ctx.set_idx as u8,
        "SWITCH_SLOT sent without waiting",
    )
}

/// LOAD_SLOT of the booted flash slot into another RAM slot, then SWITCH_SLOT
/// to it, both in command mode.
fn command_mode_load_and_switch(bus: &mut Bus, ctx: &Ctx) -> Result<Outcome, String> {
    let Some(target) = ctx.inactive_ram_slot() else {
        return Ok(Outcome::Skip("the config has one RAM slot".to_string()));
    };
    let mut host = HostBus { bus, error: None };
    command_mode(
        &mut host,
        config(ctx),
        &[
            &[
                group::MODIFY,
                modify::LOAD_SLOT,
                target,
                ctx.boot_flash_slot(),
            ],
            &[group::MODIFY, modify::SWITCH_SLOT, target],
        ],
    );
    host.check()?;

    await_served(
        bus,
        ctx,
        target,
        ctx.set_idx as u8,
        "command mode's SWITCH_SLOT",
    )?;

    // The device is back in command mode: a session can be entered.
    let mut host = HostBus { bus, error: None };
    let session = Session::enter(&mut host, config(ctx)).map_err(|e| format!("enter: {e}"))?;
    session.restore_header_and_exit();
    host.check()?;
    Ok(Outcome::Pass)
}

/// Lets the device run until it serves `ram_slot` and records `index`.
fn await_served(
    bus: &mut Bus,
    ctx: &Ctx,
    ram_slot: u8,
    index: u8,
    after: &str,
) -> Result<Outcome, String> {
    let key = ffi::ora_metadata_key_t_ORA_METADATA_KEY_ROM_SLOT_INDEX;
    for _ in 0..POLL_LIMIT {
        let active = bus.emu().get_active_ram_slot().1;
        let recorded = bus.metadata_uint(key);
        if active == Some(ram_slot) && recorded == (OraResult::Ok, Some(u32::from(index))) {
            return Ok(Outcome::Pass);
        }
        bus.read(ctx.probe_addr())?;
    }
    let active = bus.emu().get_active_ram_slot().1;
    let recorded = bus.metadata_uint(key);
    Err(format!(
        "after {after} the device serves RAM slot {active:?} and records {recorded:?}, \
         expected RAM slot {ram_slot} and {index}"
    ))
}
