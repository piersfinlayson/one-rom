// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

// Types and controls the USB host shim shares with the Rust harness.

#if !defined(ORA_USB_SHIM_H)
#define ORA_USB_SHIM_H

#include <stdbool.h>
#include <stdint.h>

#include "picobootx.h"

// ---------------------------------------------------------------------------
// The CDC endpoint
//
// The plugin's log drain writes the banner and the forwarded log through six
// tinyusb calls, and every one of its interesting behaviours is a response to
// what the endpoint will take: a line resumed across passes, a banner regenerated
// from a cursor, a short write reported rather than swallowed.  So the endpoint
// is modelled with a settable capacity rather than one that always accepts, and
// what is flushed is kept for the harness to read.
// ---------------------------------------------------------------------------

// Most bytes the modelled endpoint can hold before a flush.  64 is a full speed
// CDC IN endpoint, which is what a device has.
#define USB_SHIM_TX_CAPACITY 64u

// How much the endpoint holds before it is full.  Set below the capacity to make
// the plugin resume a line it could not finish.  Room comes back as the harness
// takes bytes, so a scenario that never reads sees the endpoint fill and stay
// full, which is what a host that has stopped reading looks like.
void usb_host_test_set_tx_capacity(uint32_t capacity);

// Whether the bus is ready, which is what tud_ready reports.  False models a
// suspended or unconfigured bus, where a terminal is still attached but nothing
// can be sent.  tud_cdc_n_connected also requires DTR.
void usb_host_test_set_connected(uint8_t connected);

// Raise or drop DTR, which is a terminal opening or closing the port.  Calls
// the plugin's own tud_cdc_line_state_cb, so the transition is seen exactly as
// tinyusb would report it.
void usb_host_test_set_dtr(uint8_t dtr);

// Everything flushed to the endpoint since the last call, copied into buf.
// Returns the number of bytes written, and drops what it returned.
uint32_t usb_host_test_take_tx(uint8_t *buf, uint32_t max_len);

// Bytes waiting to be taken.
uint32_t usb_host_test_tx_pending(void);

// The CDC interfaces the plugin has written to since it was reset, bit N for
// interface N.
uint8_t usb_host_test_tx_itfs(void);

// ---------------------------------------------------------------------------
// picoboot
//
// picobootx is not compiled here — it has its own conformance suite, in its own
// repository.  What the shim keeps is the registration: the tables the plugin
// hands picoboot_init, so a scenario can call the plugin's handlers through the
// same pointers picoboot would, and assert what was registered as well as what
// the handlers do.
// ---------------------------------------------------------------------------

// The picoboot_ops_t the plugin registered, or NULL before usb_init has run.
const void *usb_host_test_picoboot_ops(void);

// The picoboot_custom_ops_t the plugin registered.
const void *usb_host_test_custom_ops(void);

// The context pointer the plugin registered, which its handlers are called with.
void *usb_host_test_picoboot_ctx(void);

// The chip ID the shim's picoboot_get_serial reports, as 16 hex digits.  A
// device reads this out of OTP, which does not exist here.
#define USB_SHIM_CHIP_ID 0x0123456789ABCDEFull

// Whether the shim's picoboot_control_xfer_cb claims the transfer.  The plugin
// offers every control request to picoboot before looking at it itself, so this
// is what lets a scenario check that ordering rather than assume it.
void usb_host_test_set_picoboot_claims_control(uint8_t claims);

// ---------------------------------------------------------------------------
// I2C - see usb_i2c_shim.c
// ---------------------------------------------------------------------------

// The plugin's register accesses and its USB DPRAM pointers.
uint32_t usb_host_test_reg_read(uint32_t addr);
void usb_host_test_reg_write(uint32_t addr, uint32_t val);
void *usb_host_test_dpram_ptr(uint32_t addr);

// The I2C block the plugin set up, 0 or 1, or -1 if it set up neither.
int usb_host_test_i2c_block(void);

// What the plugin last wrote to a configuration register of the I2C block, by
// offset.
uint32_t usb_host_test_i2c_reg(uint32_t offset);

// What the plugin last wrote to a GPIO's control register and its pad
// register, and the bits it has taken out of reset.
uint32_t usb_host_test_gpio_ctrl(uint8_t gpio);
uint32_t usb_host_test_gpio_pad(uint8_t gpio);
uint32_t usb_host_test_resets_cleared(void);

// Whether the I2C block's interrupt is asserted: enabled, with an unmasked
// cause.
bool usb_host_test_i2c_irq_pending(void);

// The host's side of the bus.  A push adds a byte the block received to its
// receive FIFO, first marking the byte after the address, and fails while the
// FIFO is full, which is the block holding SCL low.  A read request is the
// host clocking the next byte of a read, and take_tx returns that byte once
// the plugin has written it, or -1.
bool usb_host_test_i2c_push(uint8_t byte, bool first);
void usb_host_test_i2c_stop(void);
void usb_host_test_i2c_read_request(void);
bool usb_host_test_i2c_read_request_pending(void);
int usb_host_test_i2c_take_tx(void);

// The picobootx core for the I2C instance.
bool usb_host_test_pb_is_i2c(const pb_state_block_t *state);
void usb_host_test_pb_i2c_init(pb_state_block_t *state, pb_tctx_t transport);
void usb_host_test_pb_i2c_task(void);
void usb_host_test_pb_i2c_reset(void);
void usb_host_test_pb_i2c_abort(void);
uint32_t usb_host_test_pb_i2c_aborts(void);
const picoboot_status_t *usb_host_test_pb_i2c_status(void);

// Whether the plugin started an I2C instance.
bool usb_host_test_pb_i2c_present(void);

// Fail every command the I2C instance takes with INVALID_STATE, as when the
// USB instance holds the lock.
void usb_host_test_pb_set_busy_elsewhere(uint8_t busy);

// Commands the I2C instance has read, and resets it has had.
uint32_t usb_host_test_pb_i2c_commands(void);
uint32_t usb_host_test_pb_i2c_resets(void);

// Blocks of the current FLASH_ERASE erased, one each main loop pass.
uint32_t usb_host_test_pb_i2c_erase_blocks_done(void);

// The byte at offset i of every IN transfer, and the OUT data of the last
// command.
uint8_t usb_host_test_pb_in_byte(uint32_t i);
uint32_t usb_host_test_pb_i2c_take_out(uint8_t *buf, uint32_t max_len);

// A transmit abort, and whether one is still raised.
void usb_host_test_i2c_tx_abort(void);
bool usb_host_test_i2c_tx_abort_pending(void);

// Raise an interrupt from inside the I2C instance's next task, where the main
// loop has the I2C interrupts masked, and read what the handler did.
void usb_host_test_pb_i2c_irq_in_task(uint8_t irq);
bool usb_host_test_pb_i2c_irq_in_task_result(uint8_t *rx_before, uint8_t *rx_after,
                                             uint32_t *mask_after);

// The I2C transport's functions, called as picobootx calls them.
uint32_t usb_host_test_pb_i2c_rx_available(void);
uint32_t usb_host_test_pb_i2c_rx_read(uint8_t *buf, uint32_t len);
uint32_t usb_host_test_pb_i2c_tx_write(const uint8_t *buf, uint32_t len);

void usb_host_test_reset_i2c(void);

// Calls the plugin header's irq_handler as the firmware does.
void usb_host_test_header_irq(uint8_t irq);

// Resets of the USB instance.
uint32_t usb_host_test_usb_picoboot_resets(void);
uint32_t usb_host_test_usb_picoboot_aborts(void);
void usb_host_test_usb_phase(uint8_t phase);

// Fail ORA_ID_SET_IRQ_ENABLED for one interrupt.
void usb_host_test_fail_irq_enabled(uint8_t irq);

// Report pins in place of the config's reserved image select pins, or -1 for
// the config's.
void usb_host_test_set_reserved_sel_pins(int32_t pins);

// ---------------------------------------------------------------------------
// Control transfers
//
// A vendor control request is how Windows asks for the MS OS 2.0 descriptor,
// and the plugin answers by handing tinyusb a buffer to send.  Neither half
// exists here: there is no host to ask and no bus to send on.  So the shim
// drives the request from one side and records the answer on the other.
// ---------------------------------------------------------------------------

// Call the plugin's tud_vendor_control_xfer_cb with a request assembled as it
// arrives on the wire, and return what the plugin returned - true if it claimed
// the request, false to stall it.
//
// wValue and wLength are not passed because the plugin reads neither.
bool usb_host_test_vendor_control(uint8_t stage, uint8_t bm_request_type,
                                  uint8_t b_request, uint16_t w_index);

// How many times the plugin has offered a buffer through tud_control_xfer.
// Zero distinguishes a request the plugin declined from one it answered with
// nothing.
uint32_t usb_host_test_control_xfer_count(void);

// What the last tud_control_xfer was given.  Returns the length the plugin
// offered, and copies the first max_len bytes of it - so a caller that passed
// too small a buffer is told so by the return value rather than silently seeing
// a short descriptor.
uint32_t usb_host_test_take_control_xfer(uint8_t *buf, uint32_t max_len);

// ---------------------------------------------------------------------------
// Plugin entry
// ---------------------------------------------------------------------------

// The ORA_ENTRY_FLAG_ values the plugin starts with.  Zero after
// usb_host_test_reset_plugin().
void usb_host_test_set_entry_flags(uint8_t flags);

// How many times the plugin has initialised tinyusb, and how many of those
// reset the USB controller, since usb_host_test_reset_plugin().
uint32_t usb_host_test_tinyusb_inits(void);
uint32_t usb_host_test_controller_resets(void);

const volatile uint8_t *usb_host_test_dpram(void);

#endif // ORA_USB_SHIM_H
