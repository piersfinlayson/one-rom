// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! One ROM RBCP Tester
//!
//! Runs the host-control plugin's own C source natively against the firmware
//! emulator, driving it over emulated ROM bus cycles as a real host would.
//! The plugin is neither reimplemented nor stubbed: this is the same source
//! that is cross-compiled for the device, linked against the same plugin API.
//!
//! # Suites
//!
//! Scenarios are grouped into suites, which answer different questions:
//!
//! - `conformance` — does the device obey the RBCP specification?  One group
//!   of scenarios per specification section, each asserting what the spec
//!   requires rather than what this implementation happens to do.
//! - `extensions` — does the device obey host-control's EXTENSIONS.md?
//! - `host` — does `onerom-rbcp-host`, the host One ROM Lab uses, work
//!   against the device?
//! - `integration` — does a realistic application work end to end?  Whole
//!   flows, modelled on the specification's worked example and the 6502
//!   reference host.
//!
//! Further suites are a table entry.
//!
//! # Environment variables
//!
//! | Variable     | Required | Description                                     |
//! |--------------|----------|-------------------------------------------------|
//! | `BOARD`      | yes      | Board name, e.g. `fire-24-a`                    |
//! | `CONFIG`     | yes      | Path to the firmware config JSON file           |
//! | `BASE_DIR`   | no       | Project root for resolving relative paths       |
//! | `ONEROM_LOG` | no       | Set to `1` to enable firmware logging to stdout |
//! | `RUST_LOG`   | no       | Tester log level (default: `warn`)              |
//!
//! # Arguments
//!
//! `--suite <name>` runs one suite; `--scenario <substr>` runs only scenarios
//! whose name contains the substring.  Both default to everything.
//!
//! A scenario that does not apply to the device under test — the RAM slot
//! count and slot size vary with the ROM type and the board — reports `SKIP`
//! with its reason rather than passing vacuously.
//!
//! Exits 0 if every scenario that ran passed, 1 otherwise.

use std::path::{Path, PathBuf};

use onerom_config::chip::ChipType;
use onerom_config::hw::Board;
use onerom_fw_emulator::{Emulator, OraResult, ffi as fw_ffi};
use onerom_fw_tester::min_cs_act;
use onerom_fw_tester::pin_cache::PinCache;
use onerom_fw_tester::{geometry, timing};
use onerom_gen::{ChipSetConfig, Config};
use onerom_metadata::USER_PLUGIN_RAM_BASE_ADDR_ORA_V2;
use onerom_plugin_tester::run::{Filters, Tally, suite_header};
use onerom_plugin_tester::{ffi, harness::Plugin};

unsafe extern "C" {
    /// Clear the plugin's claims and the firmware's claim table, as a reboot
    /// does.  Declared here because only this tester's shim defines it.
    fn rbcp_host_test_reset_plugin();

    /// Put the shim's metadata stand-in in front of the firmware's metadata
    /// calls, with an array key and its elements, or remove it with a count of
    /// 0.  Declared here because only this tester's shim defines it.
    fn rbcp_host_test_metadata_stand_in(key: u32, elems: *const u32, count: u32);

    /// Set the flags and the boot slot the plugin's entry arguments contain.
    /// Declared here because only this tester's shim defines it.
    fn rbcp_host_test_entry_args(flags: u8, boot_slot: u8);
}

mod driver;
mod lab_host;
mod suites;

use driver::{Bus, CsCycles};

/// Address of the plugin's capture ring. Must be a multiple of its size.
const RING_BASE: u32 = USER_PLUGIN_RAM_BASE_ADDR_ORA_V2;

/// Everything a scenario needs to know about the device it is talking to,
/// beyond the bus itself.
pub struct Ctx {
    pub config: Config,
    pub base_dir: PathBuf,
    pub board: Board,
    /// Index into the configuration's chip sets of the set being served, which
    /// is the firmware's own slot numbering and counts plugin slots.
    pub set_idx: usize,
    /// How many chip sets ahead of the ROM slots hold a plugin.
    pub plugin_sets: usize,
    pub chip_type: ChipType,
    /// Low address lines the device does not observe.
    pub unobserved: u8,
    /// Size of a RAM slot, in bytes.
    pub ram_slot_size: u32,
    /// Number of RAM slots the device has.
    pub ram_slot_count: u8,
    /// The RAM slot being served when the scenario starts.
    pub active_ram_slot: u8,
    /// Size of the device's dedicated NV storage, in bytes.
    pub nv_size: u32,
    /// The served slot's CS monitor.
    pub monitor: Monitor,
}

/// The served slot's CS monitor, as the firmware sets it up.
#[derive(Debug, Clone)]
pub struct Monitor {
    /// The CS algorithm, from the slot's metadata, or why it isn't known.
    pub cs: Result<min_cs_act::Cs, String>,
    /// The minimum CS-active time in PIO cycles, where the slot has one.
    pub min_cycles: Option<u32>,
    /// The clock the slot runs at.
    pub mhz: u16,
}

impl Ctx {
    /// The chip sets a host is offered as flash slots.
    ///
    /// A host is never offered a plugin slot, so an RBCP flash slot number
    /// indexes this tail rather than the whole table.
    pub fn flash_sets(&self) -> &[ChipSetConfig] {
        &self.config.chip_sets[self.plugin_sets..]
    }

    /// The flash slot number a host is given for the set the device booted.
    pub fn boot_flash_slot(&self) -> u8 {
        (self.set_idx - self.plugin_sets) as u8
    }

    /// Bytes of the active RAM slot the host can reach over the bus.
    ///
    /// Not the whole slot, which holds whole banks where the ROM served is
    /// smaller.  The host drives that ROM's address lines and no more, so a
    /// read above this aliases below it, and a scenario reading back what it
    /// wrote stays under this rather than under [`Ctx::ram_slot_size`].  A
    /// device-side read, as SLOT_PEEK makes, reaches the whole slot.
    pub fn addressable(&self) -> u32 {
        self.ram_slot_size.min(self.chip_type.size_bytes() as u32)
    }

    /// A command page clear of the back-channel, mirroring the reference
    /// host's layout: page 0 for signalling, the back-channel above it.
    pub fn command_page(&self) -> u16 {
        0
    }

    /// Back-channel start: the first byte address above the command page, so
    /// that back-channel polling never looks like command signalling.  Always
    /// 4-byte aligned, as the specification requires.
    pub fn bch_start(&self) -> u32 {
        0x100u32 << self.unobserved
    }

    pub fn bch_size(&self) -> u16 {
        512
    }

    /// The byte a command-mode scenario arms and then reads its verdict from.
    ///
    /// Sited immediately above the back-channel: clear of the command page, so
    /// reading it is never mistaken for command signalling, and clear of the
    /// region itself, so a probe and a command-response session can coexist.
    /// See [`Bus::arm_probe`].
    pub fn probe_addr(&self) -> u32 {
        self.bch_start() + u32::from(self.bch_size())
    }

    /// The byte the fence writes to.
    ///
    /// Must be distinct from [`Ctx::probe_addr`], or the fence would overwrite
    /// the very value the verdict discriminates on.
    ///
    /// Deliberately the *adjacent* byte, so that on a word-organised ROM the
    /// probe and the fence fall in the same word, one in each half.  A pair
    /// four bytes apart would leave both on even offsets, and every command
    /// mode scenario would then pass without ever reading an odd byte —
    /// exactly the gap that hid a broken 8-bit read path.  It also asserts the
    /// device writes the slot a byte at a time, rather than disturbing the
    /// neighbouring half of the word.
    pub fn fence_addr(&self) -> u32 {
        self.probe_addr() + 1
    }

    /// A valid page that is *not* the command page.
    ///
    /// Used to send command bytes the device must ignore while it is filtering
    /// on the command page.  Page 1 is where the back-channel already lives,
    /// so it is known to be within range of every ROM the tester runs against.
    pub fn other_page(&self) -> u16 {
        1
    }

    /// A byte a scenario may write to without disturbing the probe or fence.
    ///
    /// Sited past both, so a scenario needing a second observable write — the
    /// Command Framing scenarios need two pokes in flight — has somewhere to
    /// put it.
    pub fn scratch_addr(&self) -> u32 {
        self.fence_addr() + 3
    }

    /// A RAM slot that is not the one being served, if the device has one.
    ///
    /// Setup, not an assertion: a scenario needs *some* slot it may name, and
    /// the next index round is one.  It is deliberately the lowest such index
    /// rather than anything derived from what the device advertises — a plugin
    /// may offer a host fewer slots than the firmware has, and predicting how
    /// many would be mirroring the plugin rather than testing it.  Which slots
    /// a host may actually name is asserted over the bus, in the Read group.
    pub fn inactive_ram_slot(&self) -> Option<u8> {
        (self.ram_slot_count > 1).then(|| (self.active_ram_slot + 1) % self.ram_slot_count)
    }

    pub fn session(&self) -> driver::Session {
        driver::Session {
            command_page: self.command_page(),
            bch_start: self.bch_start(),
            bch_size: self.bch_size(),
            complete: driver::DEFAULT_COMPLETE,
            status_ok: driver::DEFAULT_STATUS_OK,
        }
    }
}

/// How a scenario ended.
///
/// Re-exported so a scenario reaches it as `crate::Outcome`, alongside the
/// [`Ctx`] it is handed.  Which scenarios skip is a property of the
/// configuration under test — RAM slot count and slot size vary with the ROM
/// type and the board — so the judgement belongs to the scenario, at the point
/// it discovers it, rather than to a table written in advance.
pub use onerom_plugin_tester::run::Outcome;

pub type ScenarioFn = fn(&mut Bus, &Ctx) -> Result<Outcome, String>;

pub struct Scenario {
    /// Dotted name, filtered on by `--scenario`.
    pub name: &'static str,
    /// The specification section this asserts, or a one-line description of
    /// the flow for an integration scenario.
    pub spec_ref: &'static str,
    pub run: ScenarioFn,
}

pub struct Suite {
    pub name: &'static str,
    pub blurb: &'static str,
    pub scenarios: &'static [Scenario],
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let filters = Filters::from_args();

    let board_str = std::env::var("BOARD").expect("BOARD env var must be set (e.g. fire-24-a)");
    let board =
        Board::try_from_str(&board_str).unwrap_or_else(|| panic!("Unknown board '{board_str}'"));
    let log_enabled = std::env::var("ONEROM_LOG")
        .map(|v| v == "1")
        .unwrap_or(false);
    let config_path = std::env::var("CONFIG").expect("CONFIG env var must be set");
    let base_dir_str = std::env::var("BASE_DIR").unwrap_or_else(|_| ".".to_string());
    let base_dir = std::fs::canonicalize(&base_dir_str)
        .unwrap_or_else(|e| panic!("Cannot resolve BASE_DIR '{base_dir_str}': {e}"));
    let config_json = std::fs::read_to_string(base_dir.join(&config_path))
        .unwrap_or_else(|e| panic!("Failed to read config '{config_path}': {e}"));
    let config: Config = serde_json::from_str(&config_json)
        .unwrap_or_else(|e| panic!("Failed to parse config '{config_path}': {e}"));

    let modes = modes_to_run(&config);
    let monitor = monitor(&config, board, &base_dir, log_enabled)
        .unwrap_or_else(|e| panic!("Failed to work out the chip select timing: {e}"));
    let slot = Slot {
        cs: cs_cycles(&monitor)
            .unwrap_or_else(|e| panic!("Failed to work out the chip select timing: {e}")),
        monitor,
    };

    let mut tally = Tally::new();

    for suite in suites::SUITES {
        if !filters.suite_matches(suite.name) {
            continue;
        }
        let selected: Vec<&Scenario> = suite
            .scenarios
            .iter()
            .filter(|s| filters.scenario_matches(s.name))
            .collect();
        if selected.is_empty() {
            continue;
        }

        suite_header(suite.name, suite.blurb);
        for sc in selected {
            // A chip the host can read either as bytes or as words has to obey
            // the protocol both ways, and which applies is the host's wiring
            // rather than anything the device chooses — so every scenario runs
            // once per mode the chip supports, as the PIO tester does.
            for &mode in modes {
                let label = format!("{} [{mode}-bit]", sc.name);
                let result = run_scenario(sc, board, &config, &base_dir, log_enabled, mode, &slot);
                tally.record(&label, sc.spec_ref, result);
            }
        }
    }

    tally.finish("rbcp", &format!("{board_str} / {config_path}"));
}

/// The image-select jumper value every scenario is run against.
const SEL_IMAGE: u8 = 0;

/// How many of the configuration's chip sets hold a plugin.
///
/// A plugin always comes before the ROM slots, so counting from the front is
/// the whole answer.
fn plugin_sets(config: &Config) -> usize {
    config
        .chip_sets
        .iter()
        .take_while(|s| {
            s.chips
                .first()
                .is_some_and(|c| c.chip_type.resolved().is_plugin())
        })
        .count()
}

/// The chip set the firmware serves at jumper [`SEL_IMAGE`].
///
/// The jumpers count only the ROM slots, so a jumper value is not a chip set
/// index.  Everything that needs the set under test asks here, so the two
/// cannot drift apart.
fn served_set(config: &Config) -> Option<&ChipSetConfig> {
    config
        .chip_sets
        .get(plugin_sets(config) + SEL_IMAGE as usize)
}

/// The bit modes every scenario is run in.
///
/// A chip the host can read either as bytes or as words has to obey the
/// protocol both ways, and which applies is the host's wiring — it drives
/// `BYTE#` — rather than anything the device chooses.  So each supported mode
/// gets its own pass, as the PIO tester does.
///
/// The exception is a set built with the `force_16_bit` firmware override: the
/// firmware then serves with a data algorithm that ignores `BYTE#` altogether,
/// so there is no 8-bit behaviour to test and an 8-bit pass would be asserting
/// against something the device was never asked to do.
fn modes_to_run(config: &Config) -> &'static [u8] {
    let Some(set) = served_set(config) else {
        return &[8];
    };
    let force_16_bit = set
        .firmware_overrides
        .as_ref()
        .and_then(|fw| fw.fire.as_ref())
        .map(|f| f.force_16_bit)
        .unwrap_or(false);
    if force_16_bit {
        return &[16];
    }
    set.chips
        .first()
        .map(|c| c.chip_type.resolved().bit_modes())
        .unwrap_or(&[8])
}

/// The width the firmware serves this set at, independent of the mode the host
/// is currently driving.
///
/// This is what [`Emulator::setup_epio`] wants, and it is *not* the bit mode
/// under test: a chip that can be read either way is always served by the
/// wider data path, and `BYTE#` selects a half of it at run time.  Passing the
/// mode here instead configures the DMA chain for narrow words and discards
/// the `BYTE#`/A-1 handling entirely — the device then serves the low half of
/// every word whatever the host asks for.
fn native_word_size(config: &Config) -> u8 {
    served_set(config)
        .and_then(|s| s.chips.first())
        .and_then(|c| c.chip_type.resolved().bit_modes().iter().max().copied())
        .unwrap_or(8)
}

/// The served slot's CS monitor.
fn monitor(
    config: &Config,
    board: Board,
    base_dir: &Path,
    log_enabled: bool,
) -> Result<Monitor, String> {
    let set = served_set(config).ok_or("config has no chip sets")?;
    let mhz = min_cs_act::slot_sysclk_mhz(set.firmware_overrides.as_ref());
    let cs = (|| -> Result<min_cs_act::Cs, String> {
        let version = geometry::firmware_version(board, log_enabled)?;
        let header = geometry::build_header(config, board, version, base_dir)?;
        let alg = header
            .rom_slots
            .get(plugin_sets(config) + SEL_IMAGE as usize)
            .and_then(|slot| slot.alg.as_ref())
            .ok_or("the metadata doesn't have the served slot's CS configuration")?;
        min_cs_act::Cs::from_metadata(&alg.alg_cs)
    })();
    Ok(Monitor {
        cs,
        min_cycles: min_cs_act::slot_min_cs_act_ns(config, set)
            .map(|ns| min_cs_act::min_cycles(ns, u32::from(mhz))),
        mhz,
    })
}

/// How long the host holds chip select each way for one read.  A served
/// slot's minimum CS-active time can lengthen the hold past
/// [`driver::CS_ACTIVE_CYCLES`], and the break so the CS monitor is sampling
/// for the next read in time.
fn cs_cycles(monitor: &Monitor) -> Result<CsCycles, String> {
    let Some(min_cycles) = monitor.min_cycles else {
        return Ok(CsCycles::DEFAULT);
    };
    let cs = monitor.cs.clone()?;
    Ok(CsCycles {
        active: driver::CS_ACTIVE_CYCLES.max(min_cs_act::access_cycles(cs, Some(min_cycles))),
        inactive: min_cs_act::break_cycles(cs, Some(min_cycles)),
    })
}

/// The served slot's bus timing.
struct Slot {
    cs: CsCycles,
    monitor: Monitor,
}

/// Why the RBCP driver cannot exercise a chip type, if it cannot.
///
/// A hand-maintained list keyed on the chip type, following the address
/// monitor tester's `monitor_skip_reason`: never inferred from a firmware or
/// plugin return value, so coverage is not silently dropped by a bug in the
/// thing under test.  Each entry is removed when the driver gains support, at
/// which point the cases start being exercised again.
fn rbcp_skip_reason(chip_type: ChipType) -> Option<&'static str> {
    let _ = chip_type;
    // Currently empty: the driver serves byte- and word-organised ROMs alike,
    // and runs every scenario in each bit mode the chip supports.  Kept so a
    // future limitation is recorded as a deliberate, reviewed skip rather than
    // a silent gap.
    None
}

/// Boot the firmware, start the plugin, and run one scenario against it.
///
/// Every scenario gets a fresh boot and a fresh entry into the plugin, so no
/// scenario can be influenced by another's leftover state: the firmware's RAM
/// is restored to its cold-boot image, and re-entering the plugin re-runs its
/// own initialisation.
fn run_scenario(
    sc: &Scenario,
    board: Board,
    config: &Config,
    base_dir: &Path,
    log_enabled: bool,
    word_size: u8,
    slot: &Slot,
) -> Result<Outcome, String> {
    let plugin_sets = plugin_sets(config);
    let set_idx = plugin_sets + SEL_IMAGE as usize;
    let chip = served_set(config)
        .and_then(|s| s.chips.first())
        .ok_or("config has no chip sets")?;
    let chip_type = chip.chip_type.resolved();

    if let Some(reason) = rbcp_skip_reason(chip_type) {
        return Ok(Outcome::Skip(format!("{} — {reason}", chip_type.name())));
    }

    // OTP is process-global in the emulator and survives a reboot, so what one
    // scenario wrote would still be there for the next.  Cleared before boot
    // as the firmware reads OTP while booting.
    Emulator::clear_otp();

    Emulator::set_logging(log_enabled);
    Emulator::set_rp_variant(board.rp_variant());
    Emulator::set_sel_image(SEL_IMAGE);
    let mut emu = Emulator::boot();

    if emu.sel_image() != SEL_IMAGE {
        return Err(format!(
            "firmware selected image {}, not {SEL_IMAGE}",
            emu.sel_image()
        ));
    }
    if emu.limp_mode() {
        return Err("firmware entered limp mode".to_string());
    }

    emu.setup_epio(native_word_size(config));
    emu.arm_monitor();

    let ring = emu.sram_host_ptr(RING_BASE);
    // SAFETY: `ring` is within epio's SRAM and outlives the plugin.
    unsafe { ffi::ora_host_test_set_ring_buf(ring) };

    // Set for every scenario, almost always to nothing: the shim's list is
    // process-global, so leaving it alone would carry one scenario's withheld
    // calls into the next.
    let withheld = suites::withheld_api(sc.name);
    // SAFETY: the slice outlives the call, which copies what it needs.
    unsafe { ffi::ora_host_test_withhold_api(withheld.as_ptr(), withheld.len() as u32) };

    // Set for every scenario for the same reason.
    let elems = suites::metadata_stand_in(sc.name);
    // SAFETY: the slice outlives the call, which copies it.
    unsafe {
        rbcp_host_test_metadata_stand_in(
            suites::extensions::device_info::STAND_IN_KEY,
            elems.as_ptr(),
            elems.len() as u32,
        )
    };

    // Set for every scenario for the same reason.
    let args = suites::entry_args(sc.name);
    let booted =
        match emu.get_metadata_uint(fw_ffi::ora_metadata_key_t_ORA_METADATA_KEY_ROM_SLOT_INDEX) {
            (OraResult::Ok, Some(index)) => index as u8,
            (r, _) => return Err(format!("reading ROM_SLOT_INDEX returned {r:?}")),
        };
    let boot_slot = match args.boot_slot {
        suites::BootSlot::Booted => booted,
        suites::BootSlot::NextFlashSlot => booted.wrapping_add(1),
        suites::BootSlot::Index(index) => index,
    };
    let flags = if args.boot_slot_flag {
        fw_ffi::ORA_ENTRY_FLAG_BOOT_SLOT as u8
    } else {
        0
    };
    // SAFETY: no plugin is running.
    unsafe { rbcp_host_test_entry_args(flags, boot_slot) };

    // SAFETY: `emu` outlives `plugin`, which is dropped at the end of this fn.
    // Before the plugin starts, so every scenario claims from a clean table.
    // SAFETY: no plugin is running.
    unsafe { rbcp_host_test_reset_plugin() };

    let plugin = unsafe { Plugin::start(&emu)? };

    let (r, unobserved) = emu.get_unobserved_addr_bits();
    if r != OraResult::Ok {
        return Err(format!("get_unobserved_addr_bits returned {r:?}"));
    }

    let (r, slot_info) = emu.get_ram_slot_info(0);
    let ram_slot_size = match (r, slot_info) {
        (OraResult::Ok, Some(info)) => info.size,
        _ => return Err(format!("get_ram_slot_info returned {r:?}")),
    };

    let (r, active_ram_slot) = emu.get_active_ram_slot();
    let active_ram_slot = match (r, active_ram_slot) {
        (OraResult::Ok, Some(slot)) => slot,
        _ => return Err(format!("get_active_ram_slot returned {r:?}")),
    };

    // Erase the device's NV storage.
    //
    // On a device this is a reserved flash sector, and the specification says
    // that "before having been written by any host, the entire NV storage on
    // any device is initialized to 0xFF".  In this process it is an ordinary
    // object in the shim, which zero-initialises and — unlike the firmware's
    // RAM, which the emulator restores from its cold-boot image — survives a
    // reboot, so what one scenario committed would still be there for the
    // next.  Erasing it here gives every scenario the same starting point a
    // device gives a host that has never written to it.
    //
    // SAFETY: the plugin is parked at a yield, so nothing else is reading it.
    let nv_size = unsafe { ffi::ora_host_test_nv_storage_size() };
    // SAFETY: the shim's region is `nv_size` bytes and outlives the scenario.
    unsafe { std::ptr::write_bytes(ffi::ora_host_test_nv_storage(), 0xFF, nv_size as usize) };
    // The shim's record of what the plugin asked the flash hardware to do is
    // process-global for the same reason, so it starts each scenario empty.
    // SAFETY: as above.
    unsafe { ffi::ora_host_test_reset_flash_log() };

    let ctx = Ctx {
        config: config.clone(),
        base_dir: base_dir.to_path_buf(),
        board,
        set_idx,
        plugin_sets,
        chip_type,
        unobserved,
        ram_slot_size,
        ram_slot_count: emu.get_ram_slot_count(),
        active_ram_slot,
        nv_size,
        monitor: slot.monitor.clone(),
    };

    let cache = PinCache::build(chip_type, chip, board);
    let mut bus = Bus::new(
        &emu, &plugin, &cache, chip_type, unobserved, word_size, slot.cs,
    );

    // Settle before the first access, as the other testers do.
    emu.step_cycles(timing::CYCLES_BEFORE_START);

    (sc.run)(&mut bus, &ctx)
}
