// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

// ORICP over the RP2350's I2C block, in Normal mode.  See I2C-PROTOCOL.md.

#if !defined(USB_I2C_H)
#define USB_I2C_H

#include <stdint.h>

// The device's 7-bit I2C address
#define USB_I2C_ADDRESS     0x4Fu

// How long a picoboot(x) command waiting on the host waits for an I2C
// transaction before it is aborted
#define USB_I2C_IDLE_ABORT_MS 1000u

// Set up the I2C slave on the two reserved image select pins.  Leaves I2C off
// where the pins, the hardware or USB DPRAM aren't available, and USB is
// unaffected.  Call after usb_picoboot_init().
void usb_i2c_init(void);

// Run the I2C instance's picoboot(x) and RBCP work.  Call from the main loop.
void usb_i2c_task(void);

// The I2C block's interrupt handler
void usb_i2c_irq(void);

#endif // USB_I2C_H
