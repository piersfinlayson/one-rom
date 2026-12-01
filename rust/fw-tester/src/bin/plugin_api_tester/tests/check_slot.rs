// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Tests for `ORA_ID_CHECK_FLASH_SLOT`, which compares a flash slot with the
//! booted slot.
//!
//! The config's slots are checked against what the metadata the generator
//! builds for the config says.  The refusals and mismatches the config
//! doesn't have are built in the ROM slot table: a candidate slot is changed
//! one field at a time, against a reference slot in the table's spare that
//! `current_rom_slot` is pointed at.  The candidate may be the booted slot.
//! Everything is put back after each check.

use std::path::Path;

use onerom_config::fw::FirmwareVersion;
use onerom_config::hw::Board;
use onerom_fw_emulator::{
    Emulator, ORA_FLASH_SLOT_FLAG_EXCLUDE_NON_PLUGINS, ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS,
    OraResult, RomSlotSetup,
};
use onerom_gen::Config;
use onerom_metadata::{
    FLASH_CS1_BASE_ADDR, MaybeKnown, ONEROM_FIRMWARE_OVERRIDES_SIZE, OneromMetadataHeader,
    OneromRomSlot, Pointer, RomSlotType,
};

use super::reprogram::has_image;
use super::slot_record::{
    PLUGIN_TYPES, built_slot, expect_record, record, region_size, set_up_differently,
};

fn is_plugin(slot: &OneromRomSlot) -> bool {
    matches!(
        slot.slot_type,
        MaybeKnown::Known(
            RomSlotType::RomSlotTypePluginSystem
                | RomSlotType::RomSlotTypePluginUser
                | RomSlotType::RomSlotTypePluginPio
        )
    )
}

/// What the call returns for `slot` with `booted` the booted slot.
fn expected(slot: &OneromRomSlot, booted: &OneromRomSlot) -> OraResult {
    let pin_maps = |s: &OneromRomSlot| {
        s.roms
            .iter()
            .take(usize::from(s.rom_count))
            .map(|rom| rom.pin_map.clone())
            .collect::<Vec<_>>()
    };
    if is_plugin(slot) || slot.data == Pointer::Null {
        OraResult::InvalidSlot
    } else if slot.size != booted.size {
        OraResult::InvalidSize
    } else if slot.rom_count != booted.rom_count
        || slot.firmware_overrides != booted.firmware_overrides
        || slot.alg != booted.alg
        || pin_maps(slot) != pin_maps(booted)
    {
        OraResult::TypeMismatch
    } else {
        OraResult::Ok
    }
}

/// Check every slot of the config under each filter against the generator's
/// metadata, and an index past the last under each filter.  Returns the
/// errors and how many slots can be served as the booted slot is.
fn check_config(
    emu: &Emulator,
    header: &OneromMetadataHeader,
    set_idx: usize,
) -> Result<(Vec<String>, usize), String> {
    let booted = header
        .rom_slots
        .get(set_idx)
        .ok_or_else(|| format!("the metadata doesn't have ROM slot {set_idx}"))?;
    let mut errors = Vec::new();
    let mut servable = 0;

    for (label, flags) in [
        ("all slots", 0),
        ("EXCLUDE_PLUGINS", ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS),
        (
            "EXCLUDE_NON_PLUGINS",
            ORA_FLASH_SLOT_FLAG_EXCLUDE_NON_PLUGINS,
        ),
    ] {
        let slots: Vec<_> = header
            .rom_slots
            .iter()
            .filter(|slot| match flags {
                ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS => !is_plugin(slot),
                ORA_FLASH_SLOT_FLAG_EXCLUDE_NON_PLUGINS => is_plugin(slot),
                _ => true,
            })
            .collect();
        for (index, slot) in slots.iter().enumerate() {
            let want = expected(slot, booted);
            let got = emu.check_flash_slot(index as u8, flags);
            if got != want {
                errors.push(format!("{label} slot {index}: got {got:?}, want {want:?}"));
            }
            if flags == ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS && got == OraResult::Ok {
                servable += 1;
            }
        }
        for index in [slots.len() as u8, u8::MAX] {
            let got = emu.check_flash_slot(index, flags);
            if got != OraResult::InvalidSlot {
                errors.push(format!(
                    "{label} slot {index}, past the last: got {got:?}, want InvalidSlot"
                ));
            }
        }
    }
    Ok((errors, servable))
}

/// Check every slot of the config under each filter against the generator's
/// metadata, and an index past the last under each filter.
pub fn test_check_flash_slot_config(
    emu: &Emulator,
    config: &Config,
    board: Board,
    fw_version: FirmwareVersion,
    base_dir: &Path,
    set_idx: usize,
) -> Result<(), String> {
    let header = onerom_fw_tester::geometry::build_header(config, board, fw_version, base_dir)?;
    let (errors, servable) = check_config(emu, &header, set_idx)?;
    if errors.is_empty() {
        println!("  {servable} flash slot(s) can be served as slot {set_idx} is");
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Record another ROM slot with `ORA_ID_SET_ACTIVE_RAM_SLOT_EXT` and check
/// again.  The answers are still against the booted slot, which is the slot
/// One ROM serves with whatever is recorded.
///
/// - Each other ROM slot of the booted slot's size, and the config's slots
///   checked against the generator's metadata.
/// - A slot set up as the booted slot is but differently, which is
///   `TypeMismatch` while the booted slot answers as before.
///
/// The record keeps RAM slot `boot_ram` active.  The booted slot is recorded
/// again after.
pub fn test_check_flash_slot_after_record(
    emu: &Emulator,
    config: &Config,
    board: Board,
    fw_version: FirmwareVersion,
    base_dir: &Path,
    set_idx: usize,
    boot_ram: u8,
) -> Result<(), String> {
    let header = onerom_fw_tester::geometry::build_header(config, board, fw_version, base_dir)?;
    let boot = record(emu)?;
    let region = region_size(emu)?;
    let booted = set_idx as u8;
    let plugins = crate::plugin_sets(config) as u8;
    let mut errors = Vec::new();

    let others: Vec<u8> = (plugins..emu.get_flash_slot_count(0))
        .filter(|&i| i != booted && Emulator::rom_slot_size(i) == region)
        .collect();
    for &other in &others {
        let got = emu.set_active_ram_slot_ext(boot_ram, other, 0);
        if got != OraResult::Ok {
            errors.push(format!("recording ROM slot {other}: got {got:?}"));
            continue;
        }
        let (slot_errors, _) = check_config(emu, &header, set_idx)?;
        errors.extend(
            slot_errors
                .into_iter()
                .map(|e| format!("with ROM slot {other} recorded, {e}")),
        );
    }

    // The booted slot answers as it did before the record, which is
    // InvalidSlot where it doesn't have an image.
    let booted_answer = emu.check_flash_slot(booted - plugins, ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS);
    let built = built_slot(emu, config, set_idx, set_up_differently);
    if let Some(slot) = built {
        let recorded = emu.set_active_ram_slot_ext(boot_ram, slot, 0);
        let checks = [
            (
                booted,
                emu.check_flash_slot(booted - plugins, ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS),
                booted_answer,
            ),
            (
                slot,
                emu.check_flash_slot(slot - plugins, ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS),
                OraResult::TypeMismatch,
            ),
        ];
        let again = emu.set_active_ram_slot_ext(boot_ram, booted, 0);
        Emulator::restore_rom_slots();
        if recorded != OraResult::Ok {
            errors.push(format!(
                "recording ROM slot {slot} set up differently: got {recorded:?}"
            ));
        }
        for (checked, got, want) in checks {
            if got != want {
                errors.push(format!(
                    "with ROM slot {slot} set up differently recorded, slot {checked}: got \
                     {got:?}, want {want:?}"
                ));
            }
        }
        if again != OraResult::Ok {
            errors.push(format!("recording ROM slot {set_idx} again: got {again:?}"));
        }
    }

    let got = emu.set_active_ram_slot_ext(boot_ram, booted, 0);
    if got != OraResult::Ok {
        errors.push(format!("recording ROM slot {set_idx} again: got {got:?}"));
    }
    if let Err(e) = expect_record(emu, boot, "after recording the booted slot again") {
        errors.push(e);
    }

    if errors.is_empty() {
        println!(
            "  answers against slot {set_idx} with {} other slot(s) of its size and {} \
             built slot recorded",
            others.len(),
            usize::from(built.is_some())
        );
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// A candidate slot set up as the booted slot is, and a reference copy of the
/// booted slot for the spare.
struct Bench {
    /// The candidate's ROM slot index, counting plugin slots.
    rom_slot: u8,
    /// The candidate's flash slot index with plugins excluded.
    flash_slot: u8,
    spare: u8,
    candidate: RomSlotSetup,
    reference: RomSlotSetup,
}

/// The candidate is the booted slot where it has an image, or the first slot
/// that does.  It keeps its own data and ROM info.
fn bench(emu: &Emulator, config: &Config, set_idx: usize) -> Result<Bench, String> {
    let set = if has_image(config, set_idx) {
        set_idx
    } else {
        (crate::plugin_sets(config)..config.chip_sets.len())
            .find(|&i| has_image(config, i))
            .ok_or("the config doesn't have a flash slot with an image")?
    };
    let reference = Emulator::rom_slot_setup(set_idx as u8);
    let mut candidate = Emulator::rom_slot_setup(set as u8);
    candidate.size = reference.size;
    candidate.rom_count = reference.rom_count;
    candidate.firmware_overrides = reference.firmware_overrides.clone();
    candidate.alg_parts = reference.alg_parts.clone();
    candidate.pin_maps = reference.pin_maps.clone();
    Ok(Bench {
        rom_slot: set as u8,
        flash_slot: crate::flash_slot(config, set) as u8,
        spare: emu.get_flash_slot_count(0),
        candidate,
        reference,
    })
}

/// How a case calls the candidate.
#[derive(Clone, Copy)]
enum Index {
    /// By flash slot, plugins excluded.
    Flash,
    /// By ROM slot, every slot counted.
    Rom,
}

impl Bench {
    /// Install `reference` in the spare and `candidate` in the candidate's
    /// slot, point `current_rom_slot` at the spare and check the candidate.
    /// Returns the result and whether the candidate was inside the flash.
    fn check(
        &self,
        emu: &Emulator,
        reference: &RomSlotSetup,
        candidate: &RomSlotSetup,
        index: Index,
    ) -> (OraResult, bool) {
        self.check_erased(emu, reference, candidate, index, [false, false])
    }

    /// As [`Self::check`], with the reference's and then the candidate's
    /// absent structures stored as erased flash where `erased` says.
    fn check_erased(
        &self,
        emu: &Emulator,
        reference: &RomSlotSetup,
        candidate: &RomSlotSetup,
        index: Index,
        erased: [bool; 2],
    ) -> (OraResult, bool) {
        Emulator::set_rom_slot_setup(self.spare, reference);
        Emulator::set_rom_slot_setup(self.rom_slot, candidate);
        if erased[0] {
            Emulator::set_rom_slot_erased(self.spare);
        }
        if erased[1] {
            Emulator::set_rom_slot_erased(self.rom_slot);
        }
        let in_flash = Emulator::rom_slot_in_flash(self.rom_slot);
        // SAFETY: the spare is in the table until the restore below, which
        // points current_rom_slot back at the metadata's own slot.
        unsafe { emu.set_current_rom_slot(self.spare) };
        let got = match index {
            Index::Flash => {
                emu.check_flash_slot(self.flash_slot, ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS)
            }
            Index::Rom => emu.check_flash_slot(self.rom_slot, 0),
        };
        Emulator::restore_rom_slots();
        (got, in_flash)
    }

    /// Check one case inside the flash.
    fn case(
        &self,
        emu: &Emulator,
        label: &str,
        reference: &RomSlotSetup,
        candidate: &RomSlotSetup,
        index: Index,
        want: OraResult,
    ) -> Result<(), String> {
        let (got, in_flash) = self.check(emu, reference, candidate, index);
        if !in_flash {
            Err(format!(
                "{label}: ROM slot {} is outside the flash at {} bytes",
                self.rom_slot, candidate.size
            ))
        } else if got != want {
            Err(format!("{label}: got {got:?}, want {want:?}"))
        } else {
            Ok(())
        }
    }
}

/// Every way `ORA_ID_CHECK_FLASH_SLOT` refuses a slot, each on a candidate
/// that is otherwise the booted slot's copy, which the call accepts.
///
/// - `InvalidSlot` for a plugin slot of each type, a slot without an image
///   and a slot outside the flash.
/// - `InvalidSize` for a slot half the size.
///
/// A slot past the last is in `test_check_flash_slot_config`.
pub fn test_check_flash_slot_refusals(
    emu: &Emulator,
    config: &Config,
    set_idx: usize,
) -> Result<(), String> {
    let bench = bench(emu, config, set_idx)?;
    let reference = &bench.reference;
    let mut errors = Vec::new();
    let mut case = |label: &str, candidate: &RomSlotSetup, index, want| {
        if let Err(e) = bench.case(emu, label, reference, candidate, index, want) {
            errors.push(e);
        }
    };

    case(
        "the booted slot's copy",
        &bench.candidate,
        Index::Flash,
        OraResult::Ok,
    );
    for slot_type in PLUGIN_TYPES {
        let mut candidate = bench.candidate.clone();
        candidate.slot_type = slot_type;
        case(
            &format!("plugin type {slot_type}"),
            &candidate,
            Index::Rom,
            OraResult::InvalidSlot,
        );
    }
    let mut candidate = bench.candidate.clone();
    candidate.image = false;
    case(
        "without an image",
        &candidate,
        Index::Flash,
        OraResult::InvalidSlot,
    );
    let mut candidate = bench.candidate.clone();
    candidate.size /= 2;
    case(
        "half the size",
        &candidate,
        Index::Flash,
        OraResult::InvalidSize,
    );

    // On chip select 1 of an M board, which unwritten OTP is.
    let addr = Emulator::rom_slot_flash_addr(bench.rom_slot);
    Emulator::clear_otp();
    Emulator::set_rom_slot_flash_addr(bench.rom_slot, FLASH_CS1_BASE_ADDR);
    let (got, _) = bench.check(emu, reference, &bench.candidate, Index::Flash);
    Emulator::set_rom_slot_flash_addr(bench.rom_slot, addr);
    if got != OraResult::InvalidSlot {
        errors.push(format!("outside the flash: got {got:?}, want InvalidSlot"));
    }

    if errors.is_empty() {
        println!(
            "  ROM slot {} as plugin types, without an image, half the size and outside the flash",
            bench.rom_slot
        );
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

fn flipped(bytes: &[u8], at: usize) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    bytes[at] ^= 0x01;
    bytes
}

/// A `onerom_alg_pull_config_t` or `onerom_alg_override_config_t` with one
/// parameter.
fn gpio_list(param: u8) -> Option<Vec<u8>> {
    Some(vec![1, param])
}

/// `ORA_ID_CHECK_FLASH_SLOT` compares the candidate's serving setup with the
/// reference's byte for byte, each structure at its own address.
///
/// - `Ok` for a copy, and for matching firmware overrides and GPIO lists the
///   booted slot may not have.
/// - `TypeMismatch` for each difference on its own: the ROM count, firmware
///   overrides present on one side only or differing, each structure
///   `onerom_alg_config_t` points to differing, a GPIO list on one side only
///   or with a differing parameter, a differing parameter where the booted
///   slot has one, and a pin map.
pub fn test_check_flash_slot_setups(
    emu: &Emulator,
    config: &Config,
    set_idx: usize,
) -> Result<(), String> {
    const OVERRIDES: usize = ONEROM_FIRMWARE_OVERRIDES_SIZE;
    let bench = bench(emu, config, set_idx)?;
    let mut errors = Vec::new();
    let mut cases = 0;
    let mut run = |label: String, reference: &RomSlotSetup, candidate: &RomSlotSetup, want| {
        if let Err(e) = bench.case(emu, &label, reference, candidate, Index::Flash, want) {
            errors.push(e);
        }
        cases += 1;
    };
    let ok = OraResult::Ok;
    let mismatch = OraResult::TypeMismatch;
    let base_ref = &bench.reference;
    let base = &bench.candidate;

    run("a copy".to_string(), base_ref, base, ok);

    let mut candidate = base.clone();
    candidate.rom_count += 1;
    run("one more ROM".to_string(), base_ref, &candidate, mismatch);

    let overrides = base_ref
        .firmware_overrides
        .clone()
        .unwrap_or_else(|| vec![0; OVERRIDES]);
    let (mut with, mut without) = (base_ref.clone(), base_ref.clone());
    with.firmware_overrides = Some(overrides.clone());
    without.firmware_overrides = None;
    let mut candidate_with = base.clone();
    candidate_with.firmware_overrides = Some(overrides.clone());
    let mut candidate_without = base.clone();
    candidate_without.firmware_overrides = None;
    let mut candidate_differs = base.clone();
    candidate_differs.firmware_overrides = Some(flipped(&overrides, OVERRIDES - 1));
    run(
        "matching firmware overrides".to_string(),
        &with,
        &candidate_with,
        ok,
    );
    run(
        "firmware overrides on the candidate only".to_string(),
        &without,
        &candidate_with,
        mismatch,
    );
    run(
        "firmware overrides on the reference only".to_string(),
        &with,
        &candidate_without,
        mismatch,
    );
    run(
        "differing firmware overrides".to_string(),
        &with,
        &candidate_differs,
        mismatch,
    );

    // The cs, address, data and DMA structures, which a ROM slot always has.
    // param_len is the second byte of each and the last byte before the
    // parameters is never param_len.
    for part in 0..4 {
        let Some(bytes) = &base_ref.alg_parts[part] else {
            return Err(format!(
                "the booted slot doesn't have algorithm structure {part}"
            ));
        };
        let param_len = usize::from(bytes[1]);
        let size = bytes.len() - param_len;
        let mut candidate = base.clone();
        candidate.alg_parts[part] = Some(flipped(bytes, size - 1));
        run(
            format!("algorithm structure {part} differing"),
            base_ref,
            &candidate,
            mismatch,
        );
        if param_len > 0 {
            let mut candidate = base.clone();
            candidate.alg_parts[part] = Some(flipped(bytes, bytes.len() - 1));
            run(
                format!("algorithm structure {part}'s last parameter differing"),
                base_ref,
                &candidate,
                mismatch,
            );
        }
    }

    // The GPIO pull and override lists, either of which can be NULL.
    for (part, name) in [(4, "pull"), (5, "override")] {
        let (mut absent, mut present) = (base_ref.clone(), base_ref.clone());
        absent.alg_parts[part] = None;
        present.alg_parts[part] = gpio_list(0x00);
        let mut candidate_absent = base.clone();
        candidate_absent.alg_parts[part] = None;
        let mut candidate_present = base.clone();
        candidate_present.alg_parts[part] = gpio_list(0x00);
        let mut candidate_differs = base.clone();
        candidate_differs.alg_parts[part] = gpio_list(0x01);
        run(
            format!("matching GPIO {name} lists"),
            &present,
            &candidate_present,
            ok,
        );
        run(
            format!("a GPIO {name} list on the candidate only"),
            &absent,
            &candidate_present,
            mismatch,
        );
        run(
            format!("a GPIO {name} list on the reference only"),
            &present,
            &candidate_absent,
            mismatch,
        );
        run(
            format!("a GPIO {name} list parameter differing"),
            &present,
            &candidate_differs,
            mismatch,
        );
    }

    let mut candidate = base.clone();
    candidate.pin_maps[0] = flipped(&candidate.pin_maps[0], 0);
    run(
        "a pin map differing".to_string(),
        base_ref,
        &candidate,
        mismatch,
    );

    if errors.is_empty() {
        println!("  {cases} serving setups checked against slot {set_idx}'s");
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Firmware overrides and GPIO lists stored as erased flash are absent, as
/// NULL ones are, whichever side has them.  A structure present on one side
/// and erased on the other differs.
pub fn test_check_flash_slot_erased(
    emu: &Emulator,
    config: &Config,
    set_idx: usize,
) -> Result<(), String> {
    let bench = bench(emu, config, set_idx)?;
    let mut absent = bench.reference.clone();
    absent.firmware_overrides = None;
    absent.alg_parts[4] = None;
    absent.alg_parts[5] = None;
    let mut candidate = bench.candidate.clone();
    candidate.firmware_overrides = None;
    candidate.alg_parts[4] = None;
    candidate.alg_parts[5] = None;
    let mut present = candidate.clone();
    present.firmware_overrides = Some(vec![0; ONEROM_FIRMWARE_OVERRIDES_SIZE]);

    let cases: &[(&str, &RomSlotSetup, [bool; 2], OraResult)] = &[
        (
            "erased on the candidate",
            &candidate,
            [false, true],
            OraResult::Ok,
        ),
        (
            "erased on the reference",
            &candidate,
            [true, false],
            OraResult::Ok,
        ),
        ("erased on both", &candidate, [true, true], OraResult::Ok),
        (
            "overrides on the candidate, erased on the reference",
            &present,
            [true, false],
            OraResult::TypeMismatch,
        ),
    ];
    let mut errors = Vec::new();
    for (label, candidate, erased, want) in cases {
        let (got, _) = bench.check_erased(emu, &absent, candidate, Index::Flash, *erased);
        if got != *want {
            errors.push(format!("{label}: got {got:?}, want {want:?}"));
        }
    }
    if errors.is_empty() {
        println!("  {} cases", cases.len());
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}
