// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

#pragma once
#include <stdint.h>
#include <epio.h>

void *ffi_runtime_info_ptr(void);
uint32_t ffi_runtime_info_size(void);
void *ffi_system_plugin_context(void);
void *ffi_user_plugin_context(void);
uint8_t ffi_limp_mode(void);
uint8_t ffi_pios_enabled(void);
uint8_t ffi_image_sel(void);
uint8_t ffi_board_size(void);
onerom_data_slew_drive_t ffi_runtime_data_slew_drive(void);

// Plugin launch is compiled out of a test build, so a test sets
// FIRMWARE_STATE_PLUGINS_STARTED itself.
uint32_t ffi_firmware_states(void);
void ffi_set_plugins_started(void);

// The firmware flags in runtime info, as onerom_firmware_flag_t bits.
uint8_t ffi_firmware_flags(void);
void ffi_set_firmware_flags(uint8_t flags);
uint16_t ffi_usb_dpram_pool_offset(void);
uint16_t ffi_log_channel_claims(void);
uint16_t ffi_dma_channel_claims(void);
void ffi_set_dma_channel_claims(uint16_t claims);
uint8_t ffi_hw_claims(void);
void ffi_set_hw_claims(uint8_t claims);
uint32_t ffi_pio_instr_claims(uint8_t block);
void ffi_set_pio_instr_claims(uint8_t block, uint32_t claims);
uint16_t ffi_pio_block_claims(void);
void ffi_set_pio_block_claims(uint16_t claims);
uint8_t ffi_rgb_led_pio(void);
void ffi_set_rgb_led_pio(uint8_t pio);
uint8_t ffi_addr_monitor_pio(void);
void ffi_poison_unclaimed_pio(uint8_t irq);
int8_t ffi_unclaimed_pio_written(uint8_t irq);

// The GPIO claims in runtime info, bit N for GPIO N.
uint64_t ffi_gpio_claims(void);
void ffi_set_gpio_claims(uint64_t claims);
uint8_t ffi_hw_claims2(void);
void ffi_set_hw_claims2(uint8_t claims);
uint8_t ffi_timer_alarm_claims(void);
void ffi_set_timer_alarm_claims(uint8_t claims);
uint32_t ffi_spinlock_claims(void);
void ffi_set_spinlock_claims(uint32_t claims);
uint16_t ffi_pwm_slice_claims(void);
void ffi_set_pwm_slice_claims(uint16_t claims);

// A plugin's interrupt claims in runtime info, bit N for interrupt N.
uint64_t ffi_irq_claims(ora_plugin_type_t plugin);
void ffi_set_irq_claims(ora_plugin_type_t plugin, uint64_t claims);

// Calls usb_reserve() for plugin with a header containing only properties1, and
// returns its result.
uint8_t ffi_usb_reserve(ora_plugin_type_t plugin, uint8_t properties1);

// The generation recorded in the metadata header, and a way to change it.
//
// On a device the two differ routinely - see firmware/src/utils.c.  A host
// build compiles both from one tree and only ever sees them agree, so these
// let a test put a different generation in front of the firmware before it
// boots.
uint32_t ffi_metadata_generation(void);
void ffi_set_metadata_generation(uint32_t generation);

// Get and set metadata header fields.  A value stays set across boots, so a
// test must restore the original.
void ffi_set_boot_slot_override(uint8_t boot_slot);
void ffi_set_turbo_boot(uint8_t turbo_boot);
onerom_data_slew_drive_t ffi_data_slew_drive(void);
void ffi_set_data_slew_drive(onerom_data_slew_drive_t data_slew_drive);

// A ROM slot's address in a device's flash, a way to move it, its size, and
// whether it lies within the flash at the chip sizes OTP configures.
//
// A host build's slot data is a host pointer, so the firmware reads a slot's
// flash address from a table in gen-config.c - see test/stub_rp235x_inlines.h.
// A test that moves a slot plays the CLI's part, which writes a device's
// metadata.  The address outlives a boot, so the test puts it back.  `index`
// is the firmware's ROM slot index, plugin slots included.
uint32_t ffi_rom_slot_flash_addr(uint8_t index);
void ffi_set_rom_slot_flash_addr(uint8_t index, uint32_t addr);
uint32_t ffi_rom_slot_size(uint8_t index);
uint8_t ffi_rom_slot_in_flash(uint8_t index);

// The firmware's check of the plugin in ROM slot `index`, as boot and launch
// run it.  The test configs don't have plugin slots, so a test runs the check
// on a ROM slot it has moved.
uint8_t ffi_check_plugin_valid(
    uint8_t index,
    ora_plugin_type_t expected_type,
    uint8_t plugin_index
);

// ROM slots 0 and 1 as a system plugin and a user plugin with their headers in
// host memory, and the metadata's own slots put back.
//
// The plugin slots read their flash addresses from the metadata's table so the
// metadata must have at least two slots.  current_rom_slot points into the
// metadata's own table, which this doesn't touch.
void ffi_install_plugin_slots(void);
void ffi_restore_rom_slots(void);

// The changes below last until ffi_restore_rom_slots(), and each adds to
// those before it.  The first copies the ROM slot table to host memory with a
// spare entry past the last, which starts as a copy of the slot
// current_rom_slot points at.  The slot count doesn't include it, so only
// ffi_set_current_rom_slot() and ffi_set_boot_slot_index() reach it.
// `index` counts the plugin slots and may be the spare.

// ROM slot `index` with `states` as its firmware overrides' override_states.
// The slot's other overrides are kept.  A slot without overrides gains
// overrides with only override_states set.
void ffi_set_rom_slot_override_states(uint8_t index, uint8_t states);

// ROM slot `index` as ROM slot `from` is, pointing to the same structures.
void ffi_copy_rom_slot(uint8_t index, uint8_t from);

void ffi_set_rom_slot_no_image(uint8_t index);
void ffi_set_rom_slot_size(uint8_t index, uint32_t size);
void ffi_set_rom_slot_rom_count(uint8_t index, uint8_t rom_count);
void ffi_set_rom_slot_type(uint8_t index, uint8_t slot_type);

// Set what ROM slot `index` points to, copied from `len` bytes.  NULL `bytes`
// sets a NULL pointer.  An algorithm structure, from onerom_alg_config_t's
// `part`th pointer, is its size plus the parameters its param_len counts.
void ffi_set_rom_slot_overrides(uint8_t index, const uint8_t *bytes, uint16_t len);
void ffi_set_rom_slot_alg_part(uint8_t index, uint8_t part, const uint8_t *bytes,
                               uint16_t len);
void ffi_set_rom_slot_pin_map(uint8_t index, uint8_t rom, const uint8_t *bytes,
                              uint16_t len);

// Store ROM slot `index`'s NULL firmware overrides and algorithm structures as
// erased flash, 0xFFFFFFFF, which the firmware also reads as absent.  The
// readers below can't read the slot afterwards.
void ffi_set_rom_slot_erased(uint8_t index);

// ROM slot `index`'s fields and what it points to, as the setters above take
// them.  Those copying to `out` return the bytes copied, 0 for a NULL pointer.
#define FFI_ROM_SLOT_BYTES_MAX 512
uint8_t ffi_rom_slot_has_image(uint8_t index);
uint8_t ffi_rom_slot_rom_count(uint8_t index);
uint8_t ffi_rom_slot_type(uint8_t index);
uint16_t ffi_rom_slot_overrides(uint8_t index, uint8_t out[FFI_ROM_SLOT_BYTES_MAX]);
uint16_t ffi_rom_slot_alg_part(uint8_t index, uint8_t part,
                               uint8_t out[FFI_ROM_SLOT_BYTES_MAX]);
uint16_t ffi_rom_slot_pin_map(uint8_t index, uint8_t rom,
                              uint8_t out[FFI_ROM_SLOT_BYTES_MAX]);

// As ffi_install_plugin_slots(), keeping the metadata's other slots.  The
// metadata must have at least three slots.
void ffi_overlay_plugin_slots(void);

// Runtime info's boot slot index, and current_rom_slot as an index in the ROM
// slot table or 0xFF for NULL.  ffi_restore_rom_slots() puts current_rom_slot
// back to what it was before the slots were changed.
uint8_t ffi_boot_slot_index(void);
void ffi_set_boot_slot_index(uint8_t index);
uint8_t ffi_current_rom_slot(void);
void ffi_set_current_rom_slot(uint8_t index);

// Write a valid header to plugin slot `index` with its entry point at device
// address `entry`.
void ffi_set_plugin_header(
    uint8_t index,
    uint32_t entry,
    uint8_t overrides1,
    uint8_t properties1
);

// Set a field of the header ffi_set_plugin_header() wrote.
void ffi_set_plugin_boot_slot_addr(uint8_t index, uint32_t addr);
void ffi_set_plugin_usb_controller_dpram_size(uint8_t index, uint16_t size);
void ffi_set_plugin_channel_sizes(uint8_t index, uint16_t channel_2,
                                  uint16_t channel_3);
void ffi_set_plugin_peer_data(uint8_t index, uint32_t addr);
void ffi_set_plugin_magic(uint8_t index, uint32_t magic);
void ffi_set_plugin_api_version(uint8_t index, uint32_t api_version);
void ffi_set_plugin_min_fw_version(
    uint8_t index,
    uint16_t major,
    uint16_t minor,
    uint16_t patch
);

// The filename is NULL until set.  It outlives a boot, so a test puts it back.
void ffi_set_plugin_filename(uint8_t index, const char *filename);

// Reduce the slot count after ffi_install_plugin_slots() or
// ffi_overlay_plugin_slots(), until ffi_restore_rom_slots().
void ffi_set_rom_slot_count(uint8_t count);

uint8_t ffi_user_plugin_to_start(void);

uint8_t ffi_system_plugin_to_launch(void);
uint8_t ffi_user_plugin_to_launch(uint8_t system_launched);

// The RTT control block's up[index].  Returns 0 if its buffer is NULL.
typedef struct ffi_rtt_up_t {
    uint8_t is_usb_dpram_log;
    uint32_t size;
    uint32_t write_offset;
    uint32_t read_offset;
} ffi_rtt_up_t;
uint8_t ffi_rtt_up(uint8_t index, ffi_rtt_up_t *out);

// Write and read One ROM's log.  LOG() writes to stdout in a test build.
uint32_t ffi_log_write(const uint8_t *buf, uint32_t len);
uint32_t ffi_log_read(uint8_t *buf, uint32_t max_len);

// The serving algorithms and address window of the slot One ROM serves with,
// which current_rom_slot points at.
//
// A test needs the address state machine's sampled pin window to know whether a
// chip select transition changes the SRAM index (window covers it) or only
// gates the data output drivers (it does not) — the two have very different
// CS-to-valid-data costs.  Reported from the live slot config rather than
// re-derived host side, so it cannot drift from what the firmware is running.
typedef struct ffi_serving_alg_t {
    uint8_t addr_alg;       // onerom_alg_addr_t
    uint8_t cs_alg;         // onerom_alg_cs_t
    uint8_t data_alg;       // onerom_alg_data_t
    uint8_t addr_window_base;   // first GPIO the address SM samples
    uint8_t addr_window_pins;   // how many GPIOs it samples
} ffi_serving_alg_t;

// Returns 1 and fills `out` where One ROM has a serving configuration, 0
// otherwise.
uint8_t ffi_serving_alg(ffi_serving_alg_t *out);
void ffi_epio_setup_sram(epio_t *epio);
void ffi_epio_setup_dma_chain(epio_t *epio, uint8_t word_size);

// epio_update_from_apio(), first stopping in epio each state machine the
// firmware has stopped.  epio_update_from_apio() only starts state machines.
void ffi_epio_update_from_apio(epio_t *epio);
void ffi_epio_arm_monitor(epio_t *epio);
void ffi_led_frame(void);
uint32_t ffi_led_last_pixel(uint32_t *count_out);
uint8_t ffi_led_next_deadline(uint32_t *ms_out);
void ffi_led_reset(void);
void ffi_set_logging(uint8_t enabled);