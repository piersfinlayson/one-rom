// Function prototypes

// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

#ifndef FUNCTIONS_H
#define FUNCTIONS_H

#include <stdint.h>
#include <stdarg.h>
//#include "enums.h"
#include "onerom_metadata.h"
#include "api.h"

// main.c
int firmware_main(void);

// utils.c
uint32_t check_sel_pins(uint32_t *sel_mask);
void process_firmware_overrides(const onerom_rom_slot_t *slot);
uint8_t metadata_valid(void);
void update_runtime_from_metadata(void);
void limp_mode(limp_mode_pattern_t pattern);
void copy_func_to_ram(void (*fn)(void), uint32_t ram_addr, size_t size);
void execute_ram_func(uint32_t ram_addr);
void delay(volatile uint32_t count);
uint8_t get_rom_slot_index(uint32_t sel_pins, uint32_t sel_mask, uint8_t plugins);
uint8_t rom_slot_in_flash(const onerom_rom_slot_t *slot);
void preload_rom_image();
void set_firmware_states(uint32_t states);

// log.c
#if defined(BOOT_LOGGING)
void log_init();
void log_roms();
// The format attributes are what make a bad LOG()/ERR() call a build error
// rather than a puzzling line in the log.  See firmware/test/README.md and
// ci/check-log-formats.sh for the conversions this formatter supports; the
// compiler checks argument types, that script checks for conversions we
// deliberately do not implement.
void do_log(const char *, ...) __attribute__((format(printf, 1, 2)));
void err_log(const char *, ...) __attribute__((format(printf, 1, 2)));
#endif // BOOT_LOGGING
void do_log_v(const char* msg, va_list *args)
    __attribute__((format(printf, 1, 0)));
void do_err_log_prefix();
#if defined(DEBUG_LOGGING)
void do_debug_log_prefix();
#endif // DEBUG_LOGGING

// rp235x.c external functions
//
// If adding a new platform, these are the functions you need to implement,
// plus those in include/*inlines.h
void platform_specific_init(void);
void setup_vbus_interrupt(void);
void vbus_connect_handler(void);
void setup_clock(void);
void setup_initial_gpios(void);
void setup_mco(void);
uint32_t setup_sel_pins(uint8_t reserved, uint64_t *sel_mask, uint64_t *flip_bits);
uint64_t get_sel_value(uint64_t sel_mask, uint64_t flip_bits);
void disable_sel_pins(uint8_t reserved);
void disable_swd(void);
void setup_status_led(void);
void blink_pattern(uint32_t on_time, uint32_t off_time, uint8_t repeats);
void enter_bootloader(void);
uint8_t rom_reboot(uint8_t bootloader, uint32_t delay_ms);
void platform_logging(void);
void setup_usb_controller(void);
void usb_controller_out_of_reset(void);
void usb_controller_reset_and_release(void);
void setup_usb_pll(void);
void setup_clk_peri(void);
void setup_timer0(void);
void setup_adc(void);
void setup_status_led(void);
void blink_pattern(uint32_t on_time, uint32_t off_time, uint8_t repeats);
uint16_t otp_read_ecc(uint16_t row);
const char *otp_ecc_bytes(uint16_t row);
uint32_t otp_read_raw(uint16_t row);
void otp_lock(void);

// otp.c
uint8_t otp_commissioning_value(uint16_t key, uint16_t *row_out, uint16_t *len_out);
uint8_t otp_commissioning_instance(uint16_t *row_out, uint16_t *len_out);
uint8_t otp_commissioned_board(uint16_t *row_out, uint16_t *len_out);
uint8_t otp_chip_id_byte(uint32_t index, uint8_t *byte_out);
uint8_t otp_board_mismatch(const char *hw_rev);
void otp_flash_sizes(onerom_flash_size_t *cs0, onerom_flash_size_t *cs1);
uint32_t flash_size_bytes(onerom_flash_size_t size);
onerom_board_size_t otp_board_size(void);

// pio.c
extern int pio(void);

// Start or stop the state machines set in sms. The others are unchanged.
void pio_enable_sms(uint8_t block, uint8_t sms);
void pio_disable_sms(uint8_t block, uint8_t sms);

// Run instr on a state machine at once, whether or not it is enabled.
void pio_sm_exec(uint8_t block, uint8_t sm, uint16_t instr);

void pio_set_gpiobase(uint8_t block, ora_pio_gpiobase_t gpio_base);
void pio_gpio_to_block(uint8_t gpio, uint8_t block);

// plugin.c

// The plugin call, declared here because the firmware also calls it.
ora_result_t ora_claim_pio(uint32_t *block,
                           uint32_t *sm,
                           uint32_t *first_instr,
                           uint32_t num_instrs,
                           ora_pio_gpiobase_t gpio_base,
                           uint32_t flags);

void pio_release(uint8_t block, uint8_t sm, uint8_t first_instr, uint8_t num_instrs);
uint8_t addr_monitor_pio_record(uint8_t addr_monitor_pio);
uint8_t usb_reserve(const ora_plugin_header_t *header, ora_plugin_type_t plugin);
uint8_t usb_reserved_by(ora_plugin_type_t plugin);

// piorom.c
extern int piorom2(void);

// Turn standby on (1) or off (0), setting or clearing FIRMWARE_FLAG_STANDBY.
// Requesting the current state does nothing.
void pio_set_standby(uint8_t standby);
extern int pioram(
    const onerom_info_t *info,
    onerom_runtime_info_t *runtime,
    uint32_t ram_table_addr
);
extern ora_result_t pio_setup_address_monitor(
    volatile uint32_t *ring_buf,
    uint8_t ring_entries_log2,
    ora_monitor_mode_t mode,
    uint8_t data_size,
    const ora_address_monitor_options_t *options
);
// One ROM's LED engine, in src/piodma/pioled.c.  Drives the status LED and the
// RGB LED, including any repetition a mode calls for, so a caller sets a mode
// once and does not tick it.  ora_led_set and ora_led_get forward here.
ora_result_t pio_led_set(const ora_led_request_t *req);
ora_result_t pio_led_get(uint8_t led, ora_led_state_t *state_out);

// Put the status LED where the configuration says, once serving is ready.
//
// Through the engine rather than straight at the pin: the engine owns both
// LEDs, and one that learned the LED's state only when something first asked it
// to change would start out believing a lit LED was dark - which it would then
// report, and restore a beacon to.  Nothing is scheduled here, so this reads no
// clock and touches no timer.
void pio_led_boot(void);

void pio_led_launch(void);

// Advance every LED whose mode repeats and end any hold that has expired.
// Called from the TIMER0 alarm 1 handler, which it re-arms for whichever LED
// next needs attention.
void pio_led_frame(void);

#if defined(TEST_BUILD)
// Start the engine cold.  Its channels are ordinary statics, which a host does
// not clear between boots the way a device's power-on does.
void pio_led_reset(void);

// When the engine next wants a frame, in the milliseconds ora_get_plugin_uptime_ms
// reports.  Returns 0 when no LED is animating and no hold is running, and
// leaves ms_out alone.  A device reaches the same moment through TIMER0 alarm 1.
uint8_t pio_led_next_deadline(uint32_t *ms_out);

// The last colour the engine handed to the RGB LED, as the 24-bit green, red,
// blue value the chip reads, with how many it has sent written to count_out.
// Brightness and any fade are already applied, so this is what the LED shows.
uint32_t pio_led_last_pixel(uint32_t *count_out);
#endif // TEST_BUILD

uint32_t pio_map_addr_to_phys(const onerom_rom_slot_t *slot, uint32_t logical_addr);
uint32_t pio_map_data_to_phys(const onerom_rom_slot_t *slot, uint32_t logical_data);
ora_result_t pio_demangle_addr(
    const onerom_rom_slot_t *slot,
    uint32_t physical_addr,
    uint32_t *logical_addr_out,
    uint8_t check_control_pins
);
ora_result_t pio_demangle_observed_addr(
    const onerom_rom_slot_t *slot,
    uint32_t physical_addr,
    uint32_t *logical_addr_out,
    uint8_t check_control_pins
);
ora_result_t pio_get_unobserved_addr_bits(
    const onerom_rom_slot_t *slot,
    uint8_t *bits_out
);
uint8_t pio_demangle_data(
    const onerom_rom_slot_t *slot,
    uint8_t physical_data
);
ora_result_t pio_init_knock(
    const uint32_t *knock_seq,
    uint8_t knock_len,
    uint8_t knock_bits,
    uint8_t data_size,
    ora_knock_t *knock
);
ora_result_t pio_wait_for_knock(
    const ora_knock_t *knock,
    volatile uint32_t *ring_buf,
    uint8_t ring_entries_log2,
    uint32_t flags,
    uint32_t *payload_out,
    uint8_t payload_len,
    volatile uint32_t *start_pos,
    volatile uint32_t **next_read_out
);
ora_result_t pio_reprogram_ram_rom_slot(
    uint8_t slot,
    uint32_t offset,
    const uint8_t *data,
    uint32_t len,
    uint8_t allow_active
);
ora_result_t pio_start_address_monitor(void);
volatile uint32_t * volatile *pio_get_address_monitor_ring_write_pos(void);
ora_result_t pio_get_new_rom_ram_region(uint32_t *addr_out, uint32_t *size_out);
uint8_t pio_get_effective_addr_pins(void);
uint32_t pio_get_rom_region_size(void);
ora_result_t pio_switch_rom_region(uint32_t new_region_addr);
ora_result_t pio_read_ram_rom_slot(
    const onerom_rom_slot_t *rom_slot,
    uint8_t   ram_slot,
    uint32_t  offset,
    uint8_t  *buf,
    uint32_t  len
);
uint8_t pio_get_active_ram_slot(void);
ora_result_t pio_get_gpio_use(
    const onerom_rom_slot_t *slot,
    uint8_t gpio,
    uint8_t *use_out
);

// plugin.c
uint8_t check_plugin_valid(
    const onerom_rom_slot_t *slot,
    const ora_plugin_type_t expected_type,
    uint8_t index
);
uint8_t initial_plugin_parse(uint8_t *disable_vbus_det, uint8_t *num_plugins);

const ora_plugin_header_t *system_plugin_to_start(void);
const ora_plugin_header_t *user_plugin_to_start(void);
uint8_t plugin_entry_flags(void);

uint8_t plugin_boot_slot(uint8_t num_plugins, uint8_t *slot_out);
uint8_t launch_usb_dpram(uint8_t entry_flags);
void plugin_entry_args(
    ora_plugin_type_t plugin_type,
    uint8_t entry_flags,
    uint8_t boot_slot,
    ora_entry_args_t *args_out
);
const ora_plugin_header_t *system_plugin_to_launch(void);
const ora_plugin_header_t *user_plugin_to_launch(uint8_t system_launched);
uint8_t launch_prepare(void);
#if defined(TEST_BUILD)
int other_core_yield_capability_from(uint32_t this_core);
#endif // TEST_BUILD
void ora_launch_plugins(void);
void irq_handler_timer0_irq_0(void);

// TIMER0 alarm 1, which the LED engine owns.  Alarm 0 is left to plugins.
void irq_handler_timer0_irq_1(void);
void irq_handler_usbctrl_irq(void);
void irq_handler_plugin(void);
void irq_handler_io_bank0(void);
ora_result_t ora_get_ram_slot_info(uint8_t ram_slot, uint32_t *addr_out, uint32_t *size_out, uint32_t *rom_type_out);
ora_result_t ora_get_active_ram_slot(uint8_t *ram_slot_out);
uint32_t ora_get_clkref_mhz(void);
uint32_t ora_get_sysclk_mhz(void);
uint32_t ora_get_plugin_uptime_ms(void);
uint64_t onerom_timer_us64(void);
#if !REAL_HARDWARE
uint8_t *sram_to_host(uint32_t addr);
// Sets the SRAM buffer pointer used by sram_to_host().  Call after
// epio_from_apio() with epio_get_sram_ptr() to unify the firmware's SRAM
// backing store with epio's, so subsequent firmware writes are immediately
// visible to the running epio simulation.
void set_host_sram_ptr(uint8_t *ptr);
// Reports every byte pio_reprogram_ram_rom_slot writes, physical address and
// physical data.  NULL until a harness installs one.
void set_host_sram_write_hook(void (*hook)(uint32_t addr, uint8_t val));
// Report one byte to that hook.  For the paths that write a slot without going
// through pio_reprogram_ram_rom_slot, which cannot reach the hook themselves.
void report_host_sram_write(uint32_t addr, uint8_t val);

// Address-monitor emulation seams (see pioplugin.c).  There are no DMA
// registers under emulation, so the firmware routes the address-monitor DMA
// configuration and ring-write-position reads through injected hooks that the
// test harness wires to epio's capture channel.
typedef void (*monitor_dma_configure_fn_t)(
    uint8_t src_block,
    uint8_t src_sm,
    void *ring_buf,
    uint8_t ring_size_log2,
    uint8_t data_size
);
// Sets the callback pio_setup_address_monitor_dma invokes with the block/SM/
// ring it chose, so the harness can configure epio's capture channel from the
// firmware's own choice.
void set_host_monitor_dma_configure(monitor_dma_configure_fn_t fn);
// Sets the slot the firmware reads the address-monitor ring write position
// from; point it at epio's live capture write pointer.
void set_host_monitor_write_slot(volatile uint32_t * volatile *slot);

// Generic test-yield hook.  The harness installs a callback here, which the
// firmware invokes at points where it would otherwise busy-wait on hardware
// the emulator drives, giving the harness a chance to advance the simulation.
//
// Only the hook itself is declared here, because the harness binds to the
// setter.  The ONEROM_TEST_YIELD() invocation is a macro, private to the
// source that busy-waits (pioplugin.c) — a seam used in one file does not
// belong in every translation unit, and a macro is guaranteed to vanish on a
// device build at any optimisation level, where an empty inline function is
// only expected to.
extern void (*onerom_test_yield_hook)(void);
void set_onerom_test_yield_hook(void (*hook)(void));

// Which plugin the logging API should treat an ORA call as coming from.
//
// On a device the calling core identifies the plugin, and a plugin can neither
// pass nor spoof it.  There is no SIO_CPUID under emulation, and the harness
// drives the firmware from one thread, so it says instead — which is also what
// lets a test act as both plugins in turn and check that a claim held by one
// keeps the other out.
void set_host_calling_plugin(ora_plugin_type_t plugin);
#endif // !REAL_HARDWARE

// pio/dma.c
void dma_init(void);
void dma_copy(
    uint32_t src_addr,
    uint32_t dst_addr,
    size_t size_words
);
uint32_t dma_copy_status(void);
#if REAL_HARDWARE
void irq_handler_dma_irq_0(void);
#endif // REAL_HARDWARE

#endif // FUNCTIONS_H