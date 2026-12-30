// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Tests for the data pins' drive strength and slew rate.
//!
//! - Every combination, set globally and per slot.
//! - A per-slot value overrides the global value, which overrides the default.
//!   Drive strength and slew rate are independent.
//! - An unrecognised value results in the default.
//! - Metadata older than the settings results in the defaults.
//! - The settings are applied when One ROM boots into standby.
//!
//! Each boot checks every data pin and the values in runtime info. Before the
//! serving setup every GPIO is set to the opposite of the expected values, so a
//! value left over from the initial GPIO setup fails.

use onerom_config::hw::Board;
use onerom_fw_emulator::{Emulator, OraResult};
use onerom_fw_tester::geometry::chip_substitution;
use onerom_fw_tester::jumpers::Jumpers;
use onerom_fw_tester::pin_cache::PinCache;
use onerom_gen::Config;
use onerom_metadata::{
    DataDrive, DataSlew, OverrideState, onerom_data_slew_drive_t, onerom_override_states_t,
};

use crate::report::TestReport;

/// The slot every test boots.
const SLOT: u8 = 0;

/// Metadata values for the slew rate and drive strength. 0 is not set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Setting {
    slew: u8,
    drive: u8,
}

const NOT_SET: Setting = Setting { slew: 0, drive: 0 };

const SLOW: u8 = DataSlew::DataSlewSlow as u8;
const FAST: u8 = DataSlew::DataSlewFast as u8;
const MA2: u8 = DataDrive::DataDrive2ma as u8;
const MA4: u8 = DataDrive::DataDrive4ma as u8;
const MA8: u8 = DataDrive::DataDrive8ma as u8;
const MA12: u8 = DataDrive::DataDrive12ma as u8;

const fn setting(slew: u8, drive: u8) -> Setting {
    Setting { slew, drive }
}

/// A pin's drive strength and slew rate in the RP2350's pad register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pad {
    /// 0 to 3 for 2mA, 4mA, 8mA and 12mA.
    drive: u8,
    fast: bool,
}

const DEFAULT: Pad = Pad {
    drive: 2,
    fast: true,
};

impl Pad {
    /// Both values changed.
    fn opposite(self) -> Self {
        Self {
            drive: 3 - self.drive,
            fast: !self.fast,
        }
    }
}

/// Check runtime info holds `want`.
fn check_runtime(emulator: &Emulator, want: Pad) -> Result<(), String> {
    let slew = if want.fast { FAST } else { SLOW };
    let want = (slew << onerom_data_slew_drive_t::DATA_SLEW_DRIVE_SLEW_SHIFT)
        | ((want.drive + MA2) << onerom_data_slew_drive_t::DATA_SLEW_DRIVE_DRIVE_SHIFT);
    let found = emulator.runtime_data_slew_drive();
    if found == want {
        Ok(())
    } else {
        Err(format!("runtime info holds {found:#x}, not {want:#x}"))
    }
}

struct Tester {
    board: Board,
    jumpers: u8,
    data_gpios: Vec<u8>,
}

pub fn run(board: Board, config: &Config, report: &mut TestReport) {
    let chip = &config.chip_sets[usize::from(SLOT)].chips[0];
    let requested = chip.chip_type.resolved();
    let chip_type = chip_substitution(board, requested).unwrap_or(requested);
    let tester = Tester {
        board,
        jumpers: Jumpers::new(board, config).for_image(SLOT).0,
        data_gpios: PinCache::build(chip_type, chip, board).data_gpios,
    };
    let global = Emulator::data_slew_drive();

    let width = chip_type.bit_modes().iter().copied().max();
    report.add_check(
        "data pins: the test covers the chip's data width",
        if Some(tester.data_gpios.len()) == width.map(usize::from) {
            Ok(())
        } else {
            Err(format!("{:?} for a width of {width:?}", tester.data_gpios))
        },
    );
    report.add_check("data pins: every combination", tester.combinations());
    report.add_check("data pins: slot, global, default", tester.precedence());
    report.add_check("data pins: unrecognised values", tester.unrecognised());
    report.add_check("data pins: older metadata", tester.older_metadata());
    report.add_check("data pins: standby", tester.standby());

    Emulator::set_boot_pads(None);
    Emulator::set_data_slew_drive(global);
    Emulator::restore_rom_slots();
}

impl Tester {
    /// Boot with `global` and `slot`, and check every data pin.
    fn boot(
        &self,
        global: Setting,
        slot: Setting,
        standby: bool,
        want: Pad,
    ) -> Result<Emulator, String> {
        let before = want.opposite();
        Emulator::set_boot_pads(Some((before.drive, before.fast)));
        Emulator::set_data_slew_drive(
            (global.slew << onerom_data_slew_drive_t::DATA_SLEW_DRIVE_SLEW_SHIFT)
                | (global.drive << onerom_data_slew_drive_t::DATA_SLEW_DRIVE_DRIVE_SHIFT),
        );
        let standby = if standby {
            OverrideState::OverrideStateOn
        } else {
            OverrideState::OverrideStateNotSet
        };
        Emulator::set_rom_slot_override_states(
            SLOT,
            ((standby as u8) << onerom_override_states_t::OVERRIDE_STANDBY_SHIFT)
                | (slot.slew << onerom_override_states_t::OVERRIDE_DATA_SLEW_SHIFT)
                | (slot.drive << onerom_override_states_t::OVERRIDE_DATA_DRIVE_SHIFT),
        );
        Emulator::set_rp_variant(self.board.rp_variant());
        Emulator::set_sel_image(self.jumpers);

        let mut emulator = Emulator::boot();
        let label = format!("global {global:?}, slot {slot:?}");
        if emulator.limp_mode() || !emulator.pios_enabled() {
            return Err(format!(
                "{label}: limp mode {} after boot",
                emulator.limp_mode_pattern()
            ));
        }
        emulator.setup_epio(8);
        self.check_pads(&emulator, want)
            .and_then(|()| check_runtime(&emulator, want))
            .map_err(|e| format!("{label}: {e}"))?;
        Ok(emulator)
    }

    fn check_pads(&self, emulator: &Emulator, want: Pad) -> Result<(), String> {
        for &gpio in &self.data_gpios {
            let pad = Pad {
                drive: emulator.gpio_drive(gpio),
                fast: emulator.gpio_slew_fast(gpio),
            };
            if pad != want {
                return Err(format!("data GPIO {gpio} is {pad:?}, not {want:?}"));
            }
        }
        Ok(())
    }

    fn check(&self, global: Setting, slot: Setting, want: Pad) -> Result<(), String> {
        self.boot(global, slot, false, want).map(drop)
    }

    fn combinations(&self) -> Result<(), String> {
        for (slew, fast) in [(SLOW, false), (FAST, true)] {
            for (drive, pad) in [(MA2, 0), (MA4, 1), (MA8, 2), (MA12, 3)] {
                let want = Pad { drive: pad, fast };
                self.check(setting(slew, drive), NOT_SET, want)?;
                self.check(NOT_SET, setting(slew, drive), want)?;
            }
        }
        Ok(())
    }

    fn precedence(&self) -> Result<(), String> {
        let global = setting(SLOW, MA4);
        let pad = |drive, fast| Pad { drive, fast };
        for (global, slot, want) in [
            (NOT_SET, NOT_SET, DEFAULT),
            (global, NOT_SET, pad(1, false)),
            (NOT_SET, global, pad(1, false)),
            (global, setting(FAST, MA12), pad(3, true)),
            // Each value alone, beside the global value for the other.
            (global, setting(FAST, 0), pad(1, true)),
            (global, setting(0, MA12), pad(3, false)),
            // Each value alone, beside the default for the other.
            (setting(SLOW, 0), NOT_SET, pad(DEFAULT.drive, false)),
            (setting(0, MA4), NOT_SET, pad(1, DEFAULT.fast)),
            (NOT_SET, setting(SLOW, 0), pad(DEFAULT.drive, false)),
            (NOT_SET, setting(0, MA4), pad(1, DEFAULT.fast)),
            // One from each.
            (setting(SLOW, 0), setting(0, MA4), pad(1, false)),
            (setting(0, MA4), setting(SLOW, 0), pad(1, false)),
        ] {
            self.check(global, slot, want)?;
        }
        Ok(())
    }

    /// Every undefined value that fits in the field.
    fn unrecognised(&self) -> Result<(), String> {
        for slew in FAST + 1..=3 {
            self.check(setting(slew, 0), NOT_SET, DEFAULT)?;
            self.check(NOT_SET, setting(slew, 0), DEFAULT)?;
        }
        for drive in MA12 + 1..=7 {
            self.check(setting(0, drive), NOT_SET, DEFAULT)?;
            self.check(NOT_SET, setting(0, drive), DEFAULT)?;
        }
        Ok(())
    }

    fn older_metadata(&self) -> Result<(), String> {
        /// The last metadata generation without the settings.
        const BEFORE: u32 = 5;
        let generation = Emulator::metadata_generation();
        Emulator::set_metadata_generation(BEFORE);
        let result = self.check(setting(SLOW, MA2), NOT_SET, DEFAULT);
        Emulator::set_metadata_generation(generation);
        result
    }

    fn standby(&self) -> Result<(), String> {
        let want = Pad {
            drive: 1,
            fast: false,
        };
        let emulator = self.boot(setting(SLOW, MA4), NOT_SET, true, want)?;
        let result = emulator.set_standby(0, 0);
        if result != OraResult::Ok {
            return Err(format!("set_standby(0) got {result:?}"));
        }
        self.check_pads(&emulator, want)
            .map_err(|e| format!("with standby turned off: {e}"))
    }
}
