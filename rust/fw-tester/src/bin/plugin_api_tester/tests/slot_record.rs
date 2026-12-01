// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Tests for the flash slot One ROM records as served:
//! `ORA_ID_SET_ROM_SLOT_INDEX` and `ORA_ID_SET_ACTIVE_RAM_SLOT_EXT`.
//!
//! A record sets `ORA_METADATA_KEY_ROM_SLOT_INDEX` and nothing else.  The
//! serving configuration the plugin API reads is `current_rom_slot`, which
//! boot sets and no call changes, and `boot_slot_index` doesn't change either.
//!
//! Flash slots here count the plugin slots, as the ROM slot index does.  Each
//! test records the booted slot again before it returns.

use onerom_fw_emulator::{
    Emulator, ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS, OraResult, RomSlotSetup, ffi,
};
use onerom_gen::Config;
use onerom_metadata::{ONEROM_FIRMWARE_OVERRIDES_SIZE, RomSlotType};

use super::reprogram::{chip_config_at, has_image};
use onerom_fw_tester::oracle;

/// The plugin slot types.
pub(crate) const PLUGIN_TYPES: [u8; 3] = [
    RomSlotType::RomSlotTypePluginSystem as u8,
    RomSlotType::RomSlotTypePluginUser as u8,
    RomSlotType::RomSlotTypePluginPio as u8,
];

/// The slot fields a record changes, and the active RAM slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Record {
    active_ram_slot: Option<u8>,
    rom_slot_index: u32,
    boot_slot_index: u8,
    current_rom_slot: Option<u8>,
}

impl Record {
    /// This record after `flash_slot` is recorded.
    pub(crate) fn after(self, flash_slot: u8) -> Self {
        Self {
            rom_slot_index: flash_slot.into(),
            ..self
        }
    }

    pub(crate) fn with_active(self, ram_slot: u8) -> Self {
        Self {
            active_ram_slot: Some(ram_slot),
            ..self
        }
    }
}

pub(crate) fn record(emu: &Emulator) -> Result<Record, String> {
    let rom_slot_index =
        match emu.get_metadata_uint(ffi::ora_metadata_key_t_ORA_METADATA_KEY_ROM_SLOT_INDEX) {
            (OraResult::Ok, Some(value)) => value,
            (result, _) => return Err(format!("ROM_SLOT_INDEX got {result:?}")),
        };
    Ok(Record {
        active_ram_slot: emu.get_active_ram_slot().1,
        rom_slot_index,
        boot_slot_index: emu.boot_slot_index(),
        current_rom_slot: emu.current_rom_slot(),
    })
}

pub(crate) fn expect_record(emu: &Emulator, want: Record, when: &str) -> Result<(), String> {
    let got = record(emu)?;
    if got == want {
        Ok(())
    } else {
        Err(format!("{when}: got {got:?}, want {want:?}"))
    }
}

fn expect_result(got: OraResult, want: OraResult, what: &str) -> Result<(), String> {
    if got == want {
        Ok(())
    } else {
        Err(format!("{what}: got {got:?}, want {want:?}"))
    }
}

/// Record the booted slot again and check the record is `boot`.
pub(crate) fn record_boot_slot(emu: &Emulator, set_idx: usize, boot: Record) -> Result<(), String> {
    expect_result(
        emu.set_rom_slot_index(set_idx as u8),
        OraResult::Ok,
        "recording the booted slot again",
    )?;
    expect_record(emu, boot, "after recording the booted slot again")
}

/// Run `body`, then record the booted slot again.  Returns `body`'s error
/// where it has one.
fn restoring(
    emu: &Emulator,
    set_idx: usize,
    boot: Record,
    body: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let result = body();
    result.and(record_boot_slot(emu, set_idx, boot))
}

/// The ROM slots a record accepts, the booted one first.
fn rom_slots(emu: &Emulator, config: &Config, set_idx: usize) -> Vec<u8> {
    let count = emu.get_flash_slot_count(0);
    std::iter::once(set_idx as u8)
        .chain((crate::plugin_sets(config) as u8..count).filter(|&i| usize::from(i) != set_idx))
        .collect()
}

/// Check the record boot leaves: the booted slot, with RAM slot `boot_ram`
/// active.
pub fn test_record_after_boot(emu: &Emulator, set_idx: usize, boot_ram: u8) -> Result<(), String> {
    let slot = set_idx as u8;
    let want = Record {
        active_ram_slot: Some(boot_ram),
        rom_slot_index: slot.into(),
        boot_slot_index: slot,
        current_rom_slot: Some(slot),
    };
    expect_record(emu, want, "after boot")?;
    println!("  ROM slot {slot} recorded");
    expect_entry_args(emu, slot)
}

/// A change to a ROM slot's setup, applied before the slot is built.
type SlotChange = dyn Fn(&mut RomSlotSetup);

/// Each plugin's entry args, as the firmware launches it after this boot,
/// have `boot_slot` set to the booted slot and `ORA_ENTRY_FLAG_BOOT_SLOT`.
fn expect_entry_args(emu: &Emulator, slot: u8) -> Result<(), String> {
    let flag = ffi::ORA_ENTRY_FLAG_BOOT_SLOT as u8;
    for (label, plugin_type) in [
        ("system", ffi::ora_plugin_type_t_ORA_PLUGIN_TYPE_SYSTEM),
        ("user", ffi::ora_plugin_type_t_ORA_PLUGIN_TYPE_USER),
    ] {
        let args = Emulator::plugin_entry_args(plugin_type, 0, emu.boot_slot_index());
        if args.boot_slot != slot || args.flags & flag == 0 {
            return Err(format!(
                "the {label} plugin's entry args: boot slot {}, flags {:#04x}, want boot slot {slot} \
                 with ORA_ENTRY_FLAG_BOOT_SLOT",
                args.boot_slot, args.flags
            ));
        }
    }
    println!("  Plugins launched with boot slot {slot}");
    Ok(())
}

/// Record every slot in the table, plugin slots among them, then 0xFF with
/// `ORA_ID_SET_ROM_SLOT_INDEX`.
///
/// Each sets the ROM slot index and nothing else: the active RAM slot, the
/// boot slot and `current_rom_slot` don't change.
pub fn test_set_rom_slot_index(
    emu: &Emulator,
    config: &Config,
    set_idx: usize,
) -> Result<(), String> {
    let boot = record(emu)?;
    let plugins = crate::plugin_sets(config) as u8;
    let slots: Vec<u8> = (0..emu.get_flash_slot_count(0)).chain([0xFF]).collect();
    restoring(emu, set_idx, boot, || {
        let mut want = boot;
        for &slot in &slots {
            expect_result(
                emu.set_rom_slot_index(slot),
                OraResult::Ok,
                &format!("recording {slot}"),
            )?;
            want = want.after(slot);
            expect_record(emu, want, &format!("after recording {slot}"))?;
        }
        println!(
            "  {} slot(s), {plugins} of them plugin slots, and 0xFF recorded",
            slots.len() - 1
        );
        Ok(())
    })
}

/// The size of the region One ROM serves, which is a RAM slot's.
pub(crate) fn region_size(emu: &Emulator) -> Result<u32, String> {
    match emu.get_ram_slot_info(0) {
        (OraResult::Ok, Some(info)) => Ok(info.size),
        (result, _) => Err(format!("RAM slot 0's info got {result:?}")),
    }
}

/// Set up the first ROM slot after the booted one as the booted slot is, with
/// `change` made, until [`Emulator::restore_rom_slots`].  It keeps its own
/// image, as the booted slot may not have one.  Returns its ROM slot index, or
/// `None` where the config has one ROM slot.
pub(crate) fn built_slot(
    emu: &Emulator,
    config: &Config,
    set_idx: usize,
    change: impl FnOnce(&mut RomSlotSetup),
) -> Option<u8> {
    let slot = *rom_slots(emu, config, set_idx).get(1)?;
    let booted = Emulator::rom_slot_setup(set_idx as u8);
    let mut setup = Emulator::rom_slot_setup(slot);
    setup.size = booted.size;
    setup.rom_count = booted.rom_count;
    setup.firmware_overrides = booted.firmware_overrides;
    setup.alg_parts = booted.alg_parts;
    setup.pin_maps = booted.pin_maps;
    change(&mut setup);
    Emulator::set_rom_slot_setup(slot, &setup);
    Some(slot)
}

/// Set up a slot differently from the booted slot, with the size kept.  Its
/// firmware overrides change, which serving doesn't read after boot.
pub(crate) fn set_up_differently(setup: &mut RomSlotSetup) {
    match &mut setup.firmware_overrides {
        Some(bytes) => bytes[ONEROM_FIRMWARE_OVERRIDES_SIZE - 1] ^= 0x01,
        None => setup.firmware_overrides = Some(vec![0; ONEROM_FIRMWARE_OVERRIDES_SIZE]),
    }
}

/// Each record call with a slot built from the booted slot, half its size or
/// set up differently.  Both record, because the record describes the image
/// and not how One ROM serves it.
///
/// The booted slot is recorded again before the table is put back.
pub fn test_record_ignores_setup(
    emu: &Emulator,
    config: &Config,
    set_idx: usize,
    boot_ram: u8,
) -> Result<(), String> {
    let boot = record(emu)?;
    let booted = set_idx as u8;
    let calls: [(&str, &dyn Fn(u8) -> OraResult); 2] = [
        ("SET_ROM_SLOT_INDEX", &|slot| emu.set_rom_slot_index(slot)),
        ("SET_ACTIVE_RAM_SLOT_EXT", &|slot| {
            emu.set_active_ram_slot_ext(boot_ram, slot, 0)
        }),
    ];
    let changes: [(&str, &SlotChange); 2] = [
        ("half the size", &|s: &mut RomSlotSetup| s.size /= 2),
        ("set up differently", &set_up_differently),
    ];
    for (name, call) in calls {
        for (what, change) in &changes {
            let Some(slot) = built_slot(emu, config, set_idx, change) else {
                println!("  skipped: the config has one ROM slot");
                return Ok(());
            };
            let got = call(slot);
            let recorded = record(emu);
            let again = call(booted);
            Emulator::restore_rom_slots();
            expect_result(got, OraResult::Ok, &format!("{name} with {what}"))?;
            let want = boot.after(slot).with_active(boot_ram);
            if recorded? != want {
                return Err(format!(
                    "after {name} with {what} the record isn't {want:?}"
                ));
            }
            expect_result(again, OraResult::Ok, "recording the booted slot again")?;
            expect_record(
                emu,
                boot,
                &format!("after {name} and the booted slot again"),
            )?;
        }
    }
    println!("  half the size and set up differently both recorded, by each call");
    Ok(())
}

/// `ORA_ID_SET_ROM_SLOT_INDEX` refuses a slot past the last and changes
/// nothing.  Every other slot records, so there is nothing else to refuse.
pub fn test_set_rom_slot_index_refusals(emu: &Emulator) -> Result<(), String> {
    let boot = record(emu)?;
    let count = emu.get_flash_slot_count(0);
    let mut errors = Vec::new();

    for slot in [count, 0xFE] {
        let what = format!("slot {slot}, past the last");
        if let Err(e) = expect_result(emu.set_rom_slot_index(slot), OraResult::InvalidSlot, &what)
            .and_then(|()| expect_record(emu, boot, &format!("after {what}")))
        {
            errors.push(e);
        }
    }

    if errors.is_empty() {
        println!("  refusals change nothing");
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Switch and record with `ORA_ID_SET_ACTIVE_RAM_SLOT_EXT`.
///
/// - Another RAM slot, where there is one, and another ROM slot
///   `ORA_ID_CHECK_FLASH_SLOT` accepts, where there is one.
/// - The boot RAM slot and 0xFF.
/// - The boot RAM slot and the booted slot, which is the boot record.
pub fn test_set_active_ram_slot_ext(
    emu: &Emulator,
    config: &Config,
    set_idx: usize,
    boot_ram: u8,
    scratch_ram: u8,
) -> Result<(), String> {
    let boot = record(emu)?;
    let other_ram = if emu.get_ram_slot_count() > scratch_ram {
        scratch_ram
    } else {
        boot_ram
    };
    let plugins = crate::plugin_sets(config) as u8;
    let other_slot = rom_slots(emu, config, set_idx)
        .into_iter()
        .skip(1)
        .find(|&slot| {
            emu.check_flash_slot(slot - plugins, ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS)
                == OraResult::Ok
        })
        .unwrap_or(set_idx as u8);

    // The last call puts back the boot record.
    let result = (|| -> Result<(), String> {
        let mut want = boot;
        for (ram_slot, flash_slot) in [
            (other_ram, other_slot),
            (boot_ram, 0xFF),
            (boot_ram, set_idx as u8),
        ] {
            let what = format!("RAM slot {ram_slot} and flash slot {flash_slot}");
            expect_result(
                emu.set_active_ram_slot_ext(ram_slot, flash_slot, 0),
                OraResult::Ok,
                &what,
            )?;
            want = want.after(flash_slot).with_active(ram_slot);
            expect_record(emu, want, &format!("after {what}"))?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = make_boot_active(emu, boot_ram);
        let _ = emu.set_rom_slot_index(set_idx as u8);
    }
    result?;
    println!("  RAM slot {other_ram} with ROM slot {other_slot}, then 0xFF, then the boot record");
    Ok(())
}

fn make_boot_active(emu: &Emulator, boot_ram: u8) -> Result<(), String> {
    expect_result(
        emu.set_active_ram_slot(boot_ram),
        OraResult::Ok,
        &format!("making RAM slot {boot_ram} active again"),
    )
}

/// Every way `ORA_ID_SET_ACTIVE_RAM_SLOT_EXT` refuses, each leaving the active
/// RAM slot and the ROM slot index as they were.
///
/// - Flags other than zero.
/// - A flash slot past the last.
/// - A RAM slot past the last.
///
/// Each refused call uses a RAM slot and flash slot other than those
/// recorded, where the config has them, so a partial change shows.
pub fn test_set_active_ram_slot_ext_refusals(
    emu: &Emulator,
    boot_ram: u8,
    scratch_ram: u8,
) -> Result<(), String> {
    let boot = record(emu)?;
    let ram_count = emu.get_ram_slot_count();
    let other_ram = if ram_count > scratch_ram {
        scratch_ram
    } else {
        boot_ram
    };
    let count = emu.get_flash_slot_count(0);
    let mut errors = Vec::new();
    let mut check = |got: OraResult, want: OraResult, what: String| {
        if let Err(e) = expect_result(got, want, &what)
            .and_then(|()| expect_record(emu, boot, &format!("after {what}")))
        {
            errors.push(e);
        }
    };

    for flags in [1, 0x8000_0000, u32::MAX] {
        check(
            emu.set_active_ram_slot_ext(other_ram, 0xFF, flags),
            OraResult::InvalidArg,
            format!("flags {flags:#x}"),
        );
    }
    for flash_slot in [count, 0xFE] {
        check(
            emu.set_active_ram_slot_ext(other_ram, flash_slot, 0),
            OraResult::InvalidSlot,
            format!("flash slot {flash_slot}, past the last"),
        );
    }
    for ram_slot in [ram_count, 0xFF] {
        check(
            emu.set_active_ram_slot_ext(ram_slot, 0xFF, 0),
            OraResult::InvalidSlot,
            format!("RAM slot {ram_slot}, past the last"),
        );
    }

    if errors.is_empty() {
        println!("  refusals change nothing");
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// What the calls that read the serving configuration return.
#[derive(Debug, PartialEq, Eq)]
struct LayoutReads {
    addrs: Vec<u32>,
    data: Vec<u8>,
    ram_slots: Vec<(u32, u32, u32)>,
    image: Vec<u8>,
}

fn layout_reads(emu: &Emulator, ram_slot: u8, size: usize) -> Result<LayoutReads, String> {
    let addrs = std::iter::once(0)
        .chain((0..u32::BITS).map(|bit| 1u32 << bit))
        .chain(std::iter::once(size as u32 - 1))
        .filter(|&addr| (addr as usize) < size)
        .map(|addr| emu.map_addr_to_phys(addr))
        .collect();
    let data = (0..=u8::MAX).map(|d| emu.map_data_to_phys(d)).collect();
    let ram_slots = (0..emu.get_ram_slot_count())
        .map(|slot| match emu.get_ram_slot_info(slot) {
            (OraResult::Ok, Some(info)) => Ok((info.addr, info.size, info.rom_type)),
            (result, _) => Err(format!("RAM slot {slot}'s info got {result:?}")),
        })
        .collect::<Result<_, _>>()?;
    let mut image = vec![0; size];
    expect_result(
        emu.read_ram_rom_slot(ram_slot, 0, &mut image),
        OraResult::Ok,
        &format!("reading RAM slot {ram_slot}"),
    )?;
    Ok(LayoutReads {
        addrs,
        data,
        ram_slots,
        image,
    })
}

/// Reprogram the start of `ram_slot`, read it back and put it back.
fn reprogram_round_trip(emu: &Emulator, ram_slot: u8) -> Result<(), String> {
    const LEN: usize = 16;
    let mut saved = [0; LEN];
    expect_result(
        emu.read_ram_rom_slot(ram_slot, 0, &mut saved),
        OraResult::Ok,
        "reading the bytes to reprogram",
    )?;
    let pattern: Vec<u8> = saved.iter().map(|b| !b).collect();
    expect_result(
        emu.reprogram_ram_rom_slot(ram_slot, 0, &pattern, true),
        OraResult::Ok,
        "reprogramming",
    )?;
    let mut got = [0; LEN];
    let read = emu.read_ram_rom_slot(ram_slot, 0, &mut got);
    let put_back = emu.reprogram_ram_rom_slot(ram_slot, 0, &saved, true);
    expect_result(read, OraResult::Ok, "reading the bytes reprogrammed")?;
    expect_result(put_back, OraResult::Ok, "putting the bytes back")?;
    if got[..] != pattern[..] {
        return Err(format!("reprogrammed {pattern:02X?}, read {got:02X?}"));
    }
    Ok(())
}

/// Record 0xFF with each call, and check the calls that read the serving
/// configuration answer as before: address and data mapping, the RAM slots'
/// info, a read of the active RAM slot and a reprogram of it.
pub fn test_layout_after_record_none(
    emu: &Emulator,
    config: &Config,
    set_idx: usize,
    boot_ram: u8,
) -> Result<(), String> {
    let boot = record(emu)?;
    let size = oracle::served_size(chip_config_at(config, set_idx)?.chip_type.resolved());
    let before = layout_reads(emu, boot_ram, size)?;

    let calls: [(&str, &dyn Fn() -> OraResult); 2] = [
        ("SET_ROM_SLOT_INDEX", &|| emu.set_rom_slot_index(0xFF)),
        ("SET_ACTIVE_RAM_SLOT_EXT", &|| {
            emu.set_active_ram_slot_ext(boot_ram, 0xFF, 0)
        }),
    ];
    for (name, call) in calls {
        restoring(emu, set_idx, boot, || {
            expect_result(call(), OraResult::Ok, &format!("{name} with 0xFF"))?;
            expect_record(emu, boot.after(0xFF), &format!("after {name} with 0xFF"))?;
            let after = layout_reads(emu, boot_ram, size)?;
            if after != before {
                return Err(format!(
                    "after {name} with 0xFF the serving configuration reads differ"
                ));
            }
            reprogram_round_trip(emu, boot_ram).map_err(|e| format!("after {name} with 0xFF: {e}"))
        })?;
    }
    println!("  slot {set_idx}'s serving configuration read after a record of 0xFF");
    Ok(())
}

/// With the plugin slots installed over slots 0 and 1, the calls that read the
/// serving configuration answer as before, and the record comes back after.
///
/// `current_rom_slot` points into the metadata's own slot table, which
/// installing the plugin slots doesn't touch.
pub fn test_layout_with_plugin_slots(
    emu: &Emulator,
    config: &Config,
    set_idx: usize,
    boot_ram: u8,
) -> Result<(), String> {
    if emu.get_flash_slot_count(0) < 2 {
        println!("  skipped: the config has one ROM slot");
        return Ok(());
    }
    let boot = record(emu)?;
    let size = oracle::served_size(chip_config_at(config, set_idx)?.chip_type.resolved());
    let before = layout_reads(emu, boot_ram, size)?;
    Emulator::install_plugin_slots();
    let during = layout_reads(emu, boot_ram, size);
    Emulator::restore_rom_slots();
    if during? != before {
        return Err("with the plugin slots installed the layout reads differ".to_string());
    }
    expect_record(emu, boot, "after the plugin slots are put back")?;
    println!("  slot {set_idx}'s serving configuration read with the plugin slots installed");
    Ok(())
}

/// Copy, switch and reprogram, each leaving the ROM slot index recorded.
///
/// 0xFF is recorded first, so a call writing any slot shows.  The copy is of
/// the first flash slot that copies, into another RAM slot where there is one,
/// and the RAM slot's bytes are put back.
pub fn test_other_calls_keep_record(
    emu: &Emulator,
    config: &Config,
    set_idx: usize,
    boot_ram: u8,
    scratch_ram: u8,
) -> Result<(), String> {
    let boot = record(emu)?;
    let target = if emu.get_ram_slot_count() > scratch_ram {
        scratch_ram
    } else {
        boot_ram
    };
    let size = oracle::served_size(chip_config_at(config, set_idx)?.chip_type.resolved());
    let mut saved = vec![0; size];
    expect_result(
        emu.read_ram_rom_slot(target, 0, &mut saved),
        OraResult::Ok,
        &format!("saving RAM slot {target}"),
    )?;

    let mut copied = None;
    let result = restoring(emu, set_idx, boot, || {
        expect_result(
            emu.set_rom_slot_index(0xFF),
            OraResult::Ok,
            "recording 0xFF",
        )?;
        let want = boot.after(0xFF);

        let flash_count = emu.get_flash_slot_count(ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS);
        copied = (0..flash_count).find(|&flash_slot| {
            emu.copy_flash_slot_to_ram_slot(
                flash_slot,
                ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS,
                target,
                0,
            ) == OraResult::Ok
        });
        expect_record(emu, want, "after a copy")?;

        expect_result(
            emu.set_active_ram_slot(target),
            OraResult::Ok,
            &format!("making RAM slot {target} active"),
        )?;
        expect_record(emu, want.with_active(target), "after a switch")?;
        make_boot_active(emu, boot_ram)?;

        expect_result(
            emu.reprogram_ram_rom_slot(target, 0, &saved, true),
            OraResult::Ok,
            &format!("reprogramming RAM slot {target}"),
        )?;
        expect_record(emu, want, "after a reprogram")
    });
    result?;

    match copied {
        Some(flash_slot) => println!(
            "  copy of flash slot {flash_slot}, switch and reprogram keep ROM slot index 0xFF"
        ),
        None if has_image(config, set_idx) => {
            return Err(format!("flash slot {set_idx} doesn't copy"));
        }
        None => println!("  switch and reprogram keep ROM slot index 0xFF (no flash slot copies)"),
    }
    Ok(())
}

/// Without a serving configuration no GPIO serves.  `current_rom_slot` is
/// written directly, since no plugin API call clears it, and put back.
///
/// Checks the data GPIOs serve before and after.
pub fn test_no_current_rom_slot(emu: &Emulator) -> Result<(), String> {
    let serving = (1u32 << ffi::ora_gpio_use_t_ORA_GPIO_USE_SERVING_READ)
        | (1u32 << ffi::ora_gpio_use_t_ORA_GPIO_USE_SERVING_DRIVEN);
    let mut pins = [0u8; 16];
    let count = emu.get_data_pin_nums(&mut pins, 16);
    let pins = &pins[..usize::from(count).min(pins.len())];
    let serves = |gpio: u8| match emu.gpio_query(gpio) {
        (OraResult::Ok, info) => Ok(info.uses & serving != 0),
        (result, _) => Err(format!("GPIO {gpio}'s query got {result:?}")),
    };
    let check = |want: bool, when: &str| -> Result<(), String> {
        for &gpio in pins {
            if serves(gpio)? != want {
                return Err(format!(
                    "{when}: data GPIO {gpio} {} serving",
                    if want { "isn't" } else { "is" }
                ));
            }
        }
        Ok(())
    };

    check(true, "with the serving configuration")?;
    let current = emu.current_rom_slot().unwrap_or(0xFF);
    // SAFETY: 0xFF is none, and the slot goes straight back.
    unsafe { emu.set_current_rom_slot(0xFF) };
    let result = check(false, "without a serving configuration");
    unsafe { emu.set_current_rom_slot(current) };
    result?;
    check(true, "with the serving configuration put back")?;
    println!(
        "  {} data GPIO(s) serve only with a serving configuration",
        pins.len()
    );
    Ok(())
}
