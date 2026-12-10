// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! One ROM Plugin API Tester
//!
//! Tests elements of the One ROM "ORA" plugin API, in particular focusing on
//! the RAM slot reading, reprogramming and switching, validating the slot
//! contents via both the APIs and the PIO serving.
//!
//! # Environment variables
//!
//! | Variable     | Required | Description                                     |
//! |--------------|----------|-------------------------------------------------|
//! | `BOARD`      | yes      | Board name, e.g. `fire-24-a`                   |
//! | `CONFIG`     | yes      | Path to the firmware config JSON file           |
//! | `BASE_DIR`   | no       | Project root for resolving relative paths       |
//! | `ONEROM_LOG` | no       | Set to `1` to enable firmware logging to stdout |
//! | `RUST_LOG`   | no       | Tester log level (default: `warn`)              |
//!
//! Exits 0 on all tests passed, 1 on any failure or boot error.
//!
//! # Per-slot operation
//!
//! Every `Single` flash slot in the config is exercised in turn.  The firmware
//! is rebooted with `sel_image` set to the slot's [`flash_slot`] number,
//! making it the active boot image, and the full test suite is run against it.
//! Multi/Banked slots boot the same way but run only the GPIO classification
//! test — their serving is covered by the separate pio-tester, while their
//! GPIO layout is not reachable from a Single slot.  Plugin slots are skipped.
//!
//! A slot that boots into standby is checked for undriven data pins, then
//! standby is turned off ahead of the serving tests.  A slot without an image
//! serves RAM slot 0's contents at boot and is checked against them.

use std::process;

use onerom_config::hw::Board;
use onerom_fw_emulator::Emulator;
use onerom_fw_tester::jumpers::Jumpers;
use onerom_fw_tester::timing;
use onerom_gen::{ChipSetType, Config};

#[cfg(test)]
mod ci_configs;
mod report;
mod setup;
mod tests;

use report::ApiReport;
use setup::setup;

// ── RAM slot choreography ─────────────────────────────────────────────────────
//
// These are RAM serving slots (distinct from flash slots).  The flash slot
// under test is the per-iteration `set_idx`, so it needs no constant.

/// The RAM slot populated and served at boot — active on entry to each slot's
/// suite, regardless of which image was selected.
const BOOT_SLOT: u8 = 0;

/// A non-active scratch RAM slot used to exercise reprogram and copy into a
/// slot that is not currently being served.
const SCRATCH_SLOT: u8 = 1;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let board_str = std::env::var("BOARD").expect("BOARD env var must be set (e.g. fire-24-a)");
    let board =
        Board::try_from_str(&board_str).unwrap_or_else(|| panic!("Unknown board '{}'", board_str));
    let log_enabled = std::env::var("ONEROM_LOG")
        .map(|v| v == "1")
        .unwrap_or(false);

    let config_path = std::env::var("CONFIG")
        .expect("CONFIG env var must be set to the firmware config JSON path");
    let base_dir_str = std::env::var("BASE_DIR").unwrap_or_else(|_| ".".to_string());
    let base_dir = std::fs::canonicalize(&base_dir_str)
        .unwrap_or_else(|e| panic!("Cannot resolve BASE_DIR '{}': {}", base_dir_str, e));
    let config_file = base_dir.join(&config_path);
    let config_json = std::fs::read_to_string(&config_file)
        .unwrap_or_else(|e| panic!("Failed to read config '{}': {}", config_file.display(), e));
    let config: Config = serde_json::from_str(&config_json)
        .unwrap_or_else(|e| panic!("Failed to parse config '{}': {}", config_path, e));

    let mut report = ApiReport::new(&board_str, &config_path);

    // Sel values beyond this wrap to a lower image, so the slot under test
    // would not be the slot exercised.
    let jumpers = Jumpers::new(board, &config);
    let max_images = jumpers.images();

    for (idx, chip_set) in config.chip_sets.iter().enumerate() {
        if idx < plugin_sets(&config) {
            report.skip_slot(idx, None, "a plugin");
            continue;
        }
        let image = flash_slot(&config, idx);
        let sel = image as u8;
        if image >= max_images {
            report.skip_slot(
                idx,
                Some(sel),
                "not selectable — board has too few sel pins",
            );
            continue;
        }
        let label = chip_set
            .chips
            .first()
            .map(|c| c.chip_type.resolved().name().to_string())
            .unwrap_or_else(|| "<no chip>".to_string());
        match chip_set.set_type {
            ChipSetType::Single => {
                report.begin_slot(idx, sel, &label);
                run_slot(
                    &mut report,
                    board,
                    &jumpers,
                    &config,
                    &base_dir,
                    log_enabled,
                    idx,
                );
            }
            // Multi and Banked slots are not exercised for serving here — the
            // pio-tester covers that — but their GPIO layout is what makes
            // them interesting to the GPIO classification: X pins are folded
            // into the address span and the chip-select range sits inside it.
            // So they boot and run that one test.
            ChipSetType::Multi | ChipSetType::Banked => {
                let kind = if chip_set.set_type == ChipSetType::Multi {
                    "Multi"
                } else {
                    "Banked"
                };
                let label = format!("{label} ({kind}, GPIO classification only)");
                report.begin_slot(idx, sel, &label);
                run_slot_gpio_only(
                    &mut report,
                    board,
                    &jumpers,
                    &config,
                    &base_dir,
                    log_enabled,
                    idx,
                );
            }
            // `ChipSetType` is `#[non_exhaustive]`; a new kind of set needs a
            // decision on how it is exercised rather than being skipped.
            ref other => panic!("plugin-api-tester has no handling for chip set type {other:?}"),
        }
    }

    report.print();
    process::exit(if report.all_passed() { 0 } else { 1 });
}

/// How many of `config`'s chip sets hold a plugin.  The plugin sets come first.
pub(crate) fn plugin_sets(config: &Config) -> usize {
    config
        .chip_sets
        .iter()
        .take_while(|set| {
            set.chips
                .first()
                .is_some_and(|chip| chip.chip_type.resolved().is_plugin())
        })
        .count()
}

/// Chip set `set_idx`'s flash slot number with plugins excluded, which is also
/// the image select value that boots it.
///
/// `set_idx` indexes the config's chip sets and the firmware's ROM slots, both
/// of which count the plugin sets.
pub(crate) fn flash_slot(config: &Config, set_idx: usize) -> usize {
    set_idx - plugin_sets(config)
}

/// Run `test_gpio_set_x_pin` where the slot serves through a dual-wired X pin.
fn add_gpio_set_x_pin(report: &mut ApiReport, emulator: &Emulator, board: Board) {
    let gpios = tests::gpio::serving_x_pin_gpios(emulator, board);
    if gpios.is_empty() {
        report.skip(
            "gpio_set_x_pin",
            "the slot doesn't serve through a dual-wired X pin",
        );
    } else {
        report.add(
            "gpio_set_x_pin",
            tests::gpio::test_gpio_set_x_pin(emulator, &gpios),
        );
    }
}

/// Run `test_gpio_claims_x_pin` where the board has a dual-wired X pin.
fn add_gpio_claims_x_pin(report: &mut ApiReport, emulator: &Emulator, board: Board) {
    if tests::claim::dual_wired_x_pins(board).is_empty() {
        report.skip(
            "gpio_claims_x_pin",
            "the board has no X pin wired to two GPIOs",
        );
    } else {
        report.add(
            "gpio_claims_x_pin",
            tests::claim::test_gpio_claims_x_pin(emulator, board),
        );
    }
}

/// Boot the firmware with chip set `set_idx` selected and run only the GPIO
/// classification test against it.
///
/// Used for Multi and Banked slots, whose serving is covered by the pio-tester
/// but whose GPIO layout — X pins folded into the address span, the
/// chip-select range inside it — is not reachable from a Single slot.  No epio
/// setup is needed: the classification is derived from the slot configuration
/// and the GPIO setup boot performed, both complete before any cycle runs.
fn run_slot_gpio_only(
    report: &mut ApiReport,
    board: Board,
    jumpers: &Jumpers,
    config: &Config,
    base_dir: &std::path::Path,
    log_enabled: bool,
    set_idx: usize,
) {
    let sel = flash_slot(config, set_idx) as u8;
    let (emulator, fw_version) = setup(board, jumpers, log_enabled, sel);

    report.add(
        "gpio_use",
        tests::gpio::test_gpio_use(&emulator, config, board, fw_version, base_dir, set_idx),
    );
    add_gpio_set_x_pin(report, &emulator, board);
    add_gpio_claims_x_pin(report, &emulator, board);
    report.skip(
        "serving and slot tests",
        "serving of a Multi/Banked slot is covered by the pio-tester",
    );
}

/// Boot the firmware with chip set `set_idx` selected, then run the full test
/// suite against that flash slot.
///
/// The `Emulator` (and its epio handle) is created here and dropped when this
/// function returns, before the next slot boots.  `set_host_sram_ptr` is left
/// pointing at the freed epio buffer in the gap between drop and the next
/// `setup_epio`; this is safe only because boot populates the firmware's real
/// SRAM directly and nothing calls `sram_to_host` before the next `setup_epio`
/// re-points it.
fn run_slot(
    report: &mut ApiReport,
    board: Board,
    jumpers: &Jumpers,
    config: &Config,
    base_dir: &std::path::Path,
    log_enabled: bool,
    set_idx: usize,
) {
    let sel = flash_slot(config, set_idx) as u8;

    // These tests boot on their own, so they run before the suite's shared
    // boot.
    report.add(
        "metadata_board_size",
        tests::info::test_metadata_board_size(board, jumpers, log_enabled, sel),
    );
    report.add(
        "standby_boot",
        tests::standby::test_standby_boot(board, jumpers, log_enabled, set_idx, sel),
    );

    let (mut emulator, fw_version) = setup(board, jumpers, log_enabled, sel);

    let boot_image = match tests::reprogram::boot_image(&emulator, config, base_dir, set_idx) {
        Ok(image) => image,
        Err(e) => {
            report.add("boot_image", Err(e));
            return;
        }
    };
    let has_image = tests::reprogram::has_image(config, set_idx);

    // Info
    report.add(
        "device_version",
        tests::info::test_device_version(&emulator, &fw_version),
    );
    report.add(
        "metadata_str",
        tests::info::test_metadata_str(&emulator, config),
    );
    report.add(
        "metadata_uint",
        tests::info::test_metadata_uint(&emulator, config, board),
    );
    report.add(
        "metadata_flash_sizes",
        tests::info::test_metadata_flash_sizes(&emulator, board),
    );
    report.add(
        "metadata_chip_id",
        tests::info::test_metadata_chip_id(&emulator),
    );
    report.add(
        "metadata_clk_peri_hz",
        tests::info::test_metadata_clk_peri_hz(&emulator),
    );
    report.add(
        "commissioning_value",
        tests::commissioning::test_commissioning_value(&emulator),
    );
    report.add(
        "commissioning_instance",
        tests::commissioning::test_commissioning_instance(&emulator),
    );
    report.add(
        "metadata_uint_at",
        tests::info::test_metadata_uint_at(&emulator, config, board, fw_version, base_dir),
    );
    report.add(
        "compile_options",
        tests::info::test_compile_options(&emulator, base_dir),
    );
    report.add(
        "plugin_uptime_ms",
        tests::time::test_plugin_uptime_ms(&emulator),
    );
    report.add(
        "plugin_uptime_raw_read",
        tests::time::test_plugin_uptime_raw_read(&emulator),
    );
    report.add("reboot_modes", tests::reboot::test_reboot_modes(&emulator));
    report.add("reboot_delay", tests::reboot::test_reboot_delay(&emulator));
    report.add(
        "reboot_rejects",
        tests::reboot::test_reboot_rejects(&emulator),
    );
    report.add(
        "reboot_bootrom_fails",
        tests::reboot::test_reboot_bootrom_fails(&emulator),
    );
    report.add(
        "reboot_bootsel",
        tests::reboot::test_reboot_bootsel(&emulator),
    );

    // Platform: memory, clocks, peripherals and the cooperative yield.
    report.add(
        "no_allocator",
        tests::platform::test_no_allocator(&emulator),
    );
    report.add("alloc_mem", tests::platform::test_alloc_mem(&emulator));
    report.add("peer_data", tests::peer::test_peer_data(&emulator));
    report.add("hw_claims", tests::claim_hw::test_hw_claims(&emulator));
    report.add("irq_claims", tests::claim_hw::test_irq_claims(&emulator));
    report.add(
        "set_irq_enabled",
        tests::claim_hw::test_set_irq_enabled(&emulator),
    );
    report.add(
        "usb_reservation",
        tests::claim_hw::test_usb_reservation(&emulator),
    );
    report.add(
        "pio_claims",
        tests::claim::test_pio_claims(&emulator, tests::led::has_rgb(&emulator)),
    );
    if tests::led::has_rgb(&emulator) {
        report.add("pio_led_claim", tests::claim::test_pio_led_claim(&emulator));
    } else {
        report.skip("pio_led_claim", "board has no RGB LED");
    }
    report.add(
        "peripheral_and_irq_calls",
        tests::platform::test_peripheral_and_irq_calls(&emulator, tests::gpio::max_gpios(board)),
    );
    report.add("yield", tests::platform::test_yield(&emulator));

    // Firmware states. The wait test runs last because it sets
    // PLUGINS_STARTED.
    report.add(
        "firmware_states_after_boot",
        tests::state::test_states_after_boot(&emulator),
    );
    report.add(
        "firmware_state_unknown",
        tests::state::test_unknown_state(&emulator),
    );
    report.add(
        "firmware_state_null_out",
        tests::state::test_null_states_out(&emulator),
    );
    report.add(
        "firmware_state_reserved_flags",
        tests::state::test_reserved_flags(&emulator),
    );
    report.add("firmware_state_wait", tests::state::test_wait(&emulator));

    // Lookup
    report.add(
        "lookup_coverage",
        tests::lookup::test_lookup_coverage(&emulator, base_dir),
    );
    report.add(
        "gpio_uses_fit_usb_entry",
        tests::gpio::test_gpio_uses_fit_usb_entry(base_dir),
    );

    // Plugin context
    report.add(
        "plugin_context",
        tests::context::test_plugin_context(&emulator),
    );
    report.add(
        "plugin_context_third_type",
        tests::context::test_plugin_context_third_type(&emulator),
    );

    // Logging
    report.add(
        "log_write_claim",
        tests::log::test_write_claim_excludes_other_plugin(&emulator),
    );
    report.add(
        "log_claims_independent",
        tests::log::test_read_and_write_claims_are_independent(&emulator),
    );
    report.add(
        "log_close_write_keeps_bytes",
        tests::log::test_close_write_leaves_unread_bytes(&emulator),
    );
    report.add(
        "log_query_needs_no_claim",
        tests::log::test_query_needs_no_claim(&emulator),
    );
    report.add(
        "log_absent_channel",
        tests::log::test_absent_channel_is_rejected(&emulator),
    );
    report.add(
        "log_claims_in_runtime_info",
        tests::log::test_claims_are_in_runtime_info(&emulator),
    );
    report.add(
        "log_ring_set_buffer_refusals",
        tests::log::test_ring_set_buffer_refusals(&emulator),
    );
    report.add(
        "log_channel_1_independent",
        tests::log::test_channel_1_is_independent(&emulator),
    );
    report.add(
        "log_ring_refuses_past_table",
        tests::log::test_ring_refuses_a_channel_past_the_table(&emulator),
    );
    report.add(
        "log_write_read_edges",
        tests::log::test_write_and_read_edges(&emulator),
    );
    report.add(
        "log_err_claims_nothing",
        tests::log::test_err_log_claims_nothing(&emulator),
    );
    report.add(
        "log_null_arguments",
        tests::log::test_null_arguments_and_unheld_close(&emulator),
    );
    report.add(
        "log_categories",
        tests::log::test_log_categories(&emulator, config, log_enabled),
    );

    // GPIO
    report.add(
        "gpio_use",
        tests::gpio::test_gpio_use(&emulator, config, board, fw_version, base_dir, set_idx),
    );
    report.add("gpio_set", tests::gpio::test_gpio_set(&emulator, board));
    add_gpio_set_x_pin(report, &emulator, board);
    match tests::gpio::first_input_forced(&emulator, board) {
        Some(gpio) => report.add(
            "gpio_set_input_forced",
            tests::gpio::test_gpio_set_input_forced(&emulator, gpio),
        ),
        None => report.skip("gpio_set_input_forced", "the slot forces no GPIO's input"),
    }
    report.add(
        "is_pin_output",
        tests::gpio::test_is_pin_output(&emulator, board),
    );
    report.add(
        "gpio_claims",
        tests::claim::test_gpio_claims(&emulator, board),
    );
    add_gpio_claims_x_pin(report, &emulator, board);

    // Mapping
    report.add(
        "chip_size",
        tests::mapping::test_chip_size(&emulator, config, set_idx),
    );
    report.add(
        "addr_mapping",
        tests::mapping::test_addr_mapping(&emulator, config, set_idx),
    );
    report.add(
        "data_mapping",
        tests::mapping::test_data_mapping(&emulator, config),
    );
    report.add(
        "data_pin_nums",
        tests::mapping::test_data_pin_nums(&emulator, config, board, fw_version, base_dir, set_idx),
    );

    // Slots
    report.add(
        "flash_slot_count",
        tests::slots::test_flash_slot_count(&emulator, config),
    );
    report.add(
        "flash_slot_info",
        tests::slots::test_flash_slot_info(&emulator, config),
    );
    report.add(
        "flash_slot_ext_info",
        tests::slots::test_flash_slot_ext_info(&emulator, config),
    );
    report.add(
        "flash_slot_addr",
        tests::slots::test_flash_slot_addr(&emulator, config, board, fw_version, base_dir),
    );
    report.add(
        "flash_slot_addr_on_cs1",
        tests::slots::test_flash_slot_addr_on_cs1(&emulator, board),
    );
    report.add(
        "flash_slot_addr_no_image",
        tests::slots::test_flash_slot_addr_no_image(&emulator),
    );
    report.add(
        "check_flash_slot_config",
        tests::check_slot::test_check_flash_slot_config(
            &emulator, config, board, fw_version, base_dir, set_idx,
        ),
    );
    report.add(
        "check_flash_slot_refusals",
        tests::check_slot::test_check_flash_slot_refusals(&emulator, config, set_idx),
    );
    report.add(
        "check_flash_slot_setups",
        tests::check_slot::test_check_flash_slot_setups(&emulator, config, set_idx),
    );
    report.add(
        "check_flash_slot_erased",
        tests::check_slot::test_check_flash_slot_erased(&emulator, config, set_idx),
    );
    report.add(
        "ram_slot_count",
        tests::slots::test_ram_slot_count(&emulator, config, board, fw_version, base_dir, set_idx),
    );
    report.add(
        "ram_slot_info",
        tests::slots::test_ram_slot_info(&emulator, config, board, fw_version, base_dir, set_idx),
    );
    report.add(
        "active_ram_slot",
        tests::slots::test_active_ram_slot(&emulator, BOOT_SLOT),
    );
    report.add(
        "active_ram_slot_refusals",
        tests::slots::test_active_ram_slot_refusals(&emulator, BOOT_SLOT),
    );
    report.add(
        "record_after_boot",
        tests::slot_record::test_record_after_boot(&emulator, set_idx, BOOT_SLOT),
    );
    report.add(
        "set_rom_slot_index",
        tests::slot_record::test_set_rom_slot_index(&emulator, config, set_idx),
    );
    report.add(
        "set_rom_slot_index_refusals",
        tests::slot_record::test_set_rom_slot_index_refusals(&emulator),
    );
    report.add(
        "no_current_rom_slot",
        tests::slot_record::test_no_current_rom_slot(&emulator),
    );
    if has_image {
        report.add(
            "read_initial_slot",
            tests::slots::test_read_initial_slot(&emulator, &boot_image, BOOT_SLOT),
        );
    } else {
        report.skip("read_initial_slot", "the set doesn't have an image to load");
    }

    // Set up epio before any reprogram so that the PIO path can be verified
    // against the unmodified oracle image in the boot slot.  epio_from_apio()
    // is called here while the apio state is clean (no pending EXEC
    // instructions from pio_switch_rom_region).
    let word_size = config
        .chip_sets
        .get(set_idx)
        .and_then(|s| s.chips.first())
        .map(|c| {
            if c.chip_type.resolved().bit_modes().contains(&16) {
                16u8
            } else {
                8u8
            }
        })
        .unwrap_or(8);
    emulator.poison_unclaimed_pio();
    emulator.setup_epio(word_size);
    emulator.step_cycles(timing::CYCLES_BEFORE_START);

    // This test turns standby off for a slot that boots in standby, so it runs
    // before the serving tests.
    report.add(
        "standby_from_config",
        tests::standby::test_standby_from_config(&emulator, config, board, set_idx),
    );

    // PIO baseline: verify the PIO serves the oracle image correctly before
    // any reprogram or slot switch.  If this fails the PIO path itself is
    // broken; subsequent PIO verify failures are not caused by our changes.
    report.add(
        "initial_pio_verify",
        tests::reprogram::test_initial_pio_verify(&emulator, config, board, set_idx, &boot_image),
    );
    report.add(
        "noop_switch_pio_verify",
        tests::reprogram::test_noop_switch_pio_verify(
            &emulator,
            config,
            board,
            BOOT_SLOT,
            set_idx,
            &boot_image,
        ),
    );

    // Standby
    report.add(
        "standby_invalid_arg",
        tests::standby::test_standby_invalid_arg(&emulator),
    );
    report.add(
        "standby_same_state",
        tests::standby::test_standby_same_state(&emulator),
    );
    report.add(
        "standby_undriven_then_serves",
        tests::standby::test_standby_undriven_then_serves(
            &emulator,
            config,
            board,
            set_idx,
            &boot_image,
        ),
    );
    report.add(
        "standby_with_cs_held",
        tests::standby::test_standby_with_cs_held(&emulator, config, board, set_idx, &boot_image),
    );

    // Reprogram / copy (no epio sync needed — sram_to_host writes directly into
    // epio's buffer via set_host_sram_ptr, so epio stays in sync).  The flash
    // slot copied is the booted image (set_idx), so its bytes match the RAM
    // region's chip type.
    report.add(
        "reprogram_reject_active",
        tests::reprogram::test_reprogram_reject_active(&emulator, BOOT_SLOT),
    );

    // reprogram_active_round_trip targets the active slot, which always exists,
    // so it runs regardless of slot count.  The remaining three need a second
    // RAM slot (SCRATCH_SLOT); when the region is large enough that only one
    // slot fits (e.g. a 512KB served region → 1 slot), they are skipped rather
    // than failing on a slot that legitimately does not exist.
    report.add(
        "reprogram_active_round_trip",
        tests::reprogram::test_reprogram_active_round_trip(&emulator, config, BOOT_SLOT, set_idx),
    );

    if emulator.get_ram_slot_count() > SCRATCH_SLOT {
        report.add(
            "reprogram_round_trip",
            tests::reprogram::test_reprogram_round_trip(&emulator, config, SCRATCH_SLOT, set_idx),
        );
        report.add(
            "copy_flash_to_ram",
            tests::reprogram::test_copy_flash_to_ram(
                &emulator,
                config,
                base_dir,
                set_idx,
                SCRATCH_SLOT,
            ),
        );
        report.add(
            "copy_flash_refusals",
            tests::reprogram::test_copy_flash_refusals(
                &emulator,
                config,
                board,
                fw_version,
                base_dir,
                set_idx,
                SCRATCH_SLOT,
            ),
        );
        report.add(
            "switch_active_slot",
            tests::reprogram::test_switch_active_slot(&emulator, SCRATCH_SLOT),
        );
    } else {
        let reason = "requires a second RAM slot (region size leaves only one)";
        report.skip("reprogram_round_trip", reason);
        report.skip("copy_flash_to_ram", reason);
        report.skip("copy_flash_refusals", reason);
        report.skip("switch_active_slot", reason);
    }

    // PIO verification after reprogram / copy.  Each test sets its own target
    // slot active before serving, so these are order-independent.
    report.add(
        "reprogram_pio_verify",
        tests::reprogram::test_reprogram_pio_verify(
            &emulator,
            config,
            board,
            BOOT_SLOT,
            set_idx,
            &boot_image,
        ),
    );
    if has_image {
        report.add(
            "copy_flash_pio_verify",
            tests::reprogram::test_copy_flash_pio_verify(
                &emulator, config, board, base_dir, set_idx, BOOT_SLOT,
            ),
        );
    } else {
        report.skip(
            "copy_flash_pio_verify",
            "the set doesn't have an image in flash",
        );
    }
    report.add(
        "standby_ram_slots",
        tests::standby::test_standby_ram_slots(
            &emulator,
            config,
            board,
            set_idx,
            BOOT_SLOT,
            SCRATCH_SLOT,
        ),
    );

    report.add(
        "standby_ram_slot_ext",
        tests::standby::test_standby_ram_slot_ext(
            &emulator,
            config,
            board,
            set_idx,
            &boot_image,
            BOOT_SLOT,
            SCRATCH_SLOT,
        ),
    );

    // Recorded slots.  These switch the RAM slot served, so they run with epio.
    report.add(
        "set_active_ram_slot_ext",
        tests::slot_record::test_set_active_ram_slot_ext(
            &emulator,
            config,
            set_idx,
            BOOT_SLOT,
            SCRATCH_SLOT,
        ),
    );
    report.add(
        "set_active_ram_slot_ext_refusals",
        tests::slot_record::test_set_active_ram_slot_ext_refusals(
            &emulator,
            BOOT_SLOT,
            SCRATCH_SLOT,
        ),
    );
    report.add(
        "record_ignores_setup",
        tests::slot_record::test_record_ignores_setup(&emulator, config, set_idx, BOOT_SLOT),
    );
    report.add(
        "check_flash_slot_after_record",
        tests::check_slot::test_check_flash_slot_after_record(
            &emulator, config, board, fw_version, base_dir, set_idx, BOOT_SLOT,
        ),
    );
    report.add(
        "layout_after_record_none",
        tests::slot_record::test_layout_after_record_none(&emulator, config, set_idx, BOOT_SLOT),
    );
    report.add(
        "layout_with_plugin_slots",
        tests::slot_record::test_layout_with_plugin_slots(&emulator, config, set_idx, BOOT_SLOT),
    );
    report.add(
        "other_calls_keep_record",
        tests::slot_record::test_other_calls_keep_record(
            &emulator,
            config,
            set_idx,
            BOOT_SLOT,
            SCRATCH_SLOT,
        ),
    );

    // LEDs, last.  Setting the RGB LED claims a PIO state machine, which
    // extends the same apio configuration the serving tests above read, so they
    // run first and this cannot move anything underneath them.
    report.add("led_presence", tests::led::test_led_presence(&emulator));
    report.add(
        "led_size_contract",
        tests::led::test_led_size_contract(&emulator),
    );
    report.add("led_rejects", tests::led::test_led_rejects(&emulator));
    report.add("led_defaults", tests::led::test_led_defaults(&emulator));
    report.add(
        "led_status_channel",
        tests::led::test_led_status_channel(&emulator),
    );
    report.add(
        "led_hold_restores",
        tests::led::test_led_hold_restores(&emulator),
    );
    report.add(
        "led_hold_at_the_wrap",
        tests::led::test_led_hold_at_the_wrap(&emulator),
    );
    report.add(
        "led_flame_advances",
        tests::led::test_led_flame_advances(&emulator),
    );

    if tests::led::has_rgb(&emulator) {
        report.add(
            "led_park_with_status_led_off",
            tests::led::test_led_park_with_status_led_off(&emulator),
        );
        report.add(
            "led_rgb_defaults",
            tests::led::test_led_rgb_defaults(&emulator),
        );
    } else {
        report.skip("led_rgb_defaults", "board has no RGB LED");
    }

    // Last, so it covers everything above.
    report.add(
        "unclaimed_pio",
        match emulator.unclaimed_pio_used() {
            Some(block) => Err(format!(
                "the firmware wrote or ran an unclaimed instruction in PIO block {block}"
            )),
            None => Ok(()),
        },
    );

    // `emulator` dropped here; Drop impl frees the epio handle before the next
    // slot boots.
}
