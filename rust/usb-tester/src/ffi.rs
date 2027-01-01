// Copyright (c) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Declarations for the host shim (`csrc/usb_shim.c`).
//!
//! The shim supplies the plugin with the parts of its device environment that
//! do not exist in a host process: tinyusb, picoboot, and an entry point.
//! These are the controls it offers a scenario on top of that.
//!
//! The harness's own entry points — `ora_host_test_run_plugin`,
//! `ora_host_test_set_yield_hook`, `ora_host_test_plugin_version` and
//! `ora_host_test_withhold_api` — are declared by `onerom-plugin-tester` and
//! resolved against this crate's shim at the final link.

unsafe extern "C" {
    /// How much the modelled CDC endpoint holds before it is full.  Room comes
    /// back as the harness takes bytes.
    pub fn usb_host_test_set_tx_capacity(capacity: u32);

    /// Whether the bus is ready, as `tud_ready` reports it.
    /// `tud_cdc_n_connected` also requires DTR.
    pub fn usb_host_test_set_connected(connected: u8);

    /// Raise or drop DTR, through the plugin's own line-state callback.
    pub fn usb_host_test_set_dtr(dtr: u8);

    /// Copy out what has been flushed to the endpoint, and drop what was
    /// copied.  Returns the number of bytes written.
    pub fn usb_host_test_take_tx(buf: *mut u8, max_len: u32) -> u32;

    /// Bytes flushed and not yet taken.
    pub fn usb_host_test_tx_pending() -> u32;

    /// The CDC interfaces written to since the plugin was reset, bit N for
    /// interface N.
    pub fn usb_host_test_tx_itfs() -> u8;

    /// Queue bytes from the terminal.  They enter the endpoint's FIFO a packet
    /// at a time, as the plugin empties it.  Returns how many were queued.
    pub fn usb_host_test_push_rx(buf: *const u8, len: u32) -> u32;

    /// Bytes the terminal sent that the plugin has not yet read, in the FIFO
    /// or waiting behind it.
    pub fn usb_host_test_rx_waiting() -> u32;

    /// Drop everything the terminal sent.
    pub fn usb_host_test_clear_rx();

    /// Call the plugin's `dispatch` with a command packet built as it would
    /// arrive on the wire.  Returns a `pb_status_t`, or -1 if the plugin
    /// registered no handler.
    pub fn usb_host_test_dispatch(
        cmd_id: u8,
        cmd_size: u8,
        transfer_len: u32,
        args: *const u8,
    ) -> i32;

    /// Call the plugin's `fill` for the command the last dispatch described.
    pub fn usb_host_test_fill(buf: *mut u8, max_len: u32, written: *mut u32, done: *mut u8) -> i32;

    /// The magic the plugin registered its commands under.
    pub fn usb_host_test_custom_magic() -> u32;

    /// Bit 0 set if a dispatch handler was registered, bit 1 if a fill one was.
    pub fn usb_host_test_custom_handlers() -> u8;

    /// Route a read through the plugin's ops table, prepare first.
    pub fn usb_host_test_read(addr: u32, buf: *mut u8, len: u32) -> i32;

    /// Route a write through the plugin's ops table, prepare first.
    pub fn usb_host_test_write(addr: u32, buf: *const u8, len: u32) -> i32;

    /// Returns the plugin's response to a flash erase. Nothing is erased.
    pub fn usb_host_test_erase_prepare(addr: u32, size: u32) -> i32;

    /// Clear the plugin's own state and the log channels it held, as a device
    /// does by entering a plugin with its .bss zeroed.
    pub fn usb_host_test_reset_plugin();

    /// The `ORA_ENTRY_FLAG_` values the plugin starts with.
    pub fn usb_host_test_set_entry_flags(flags: u8);

    pub fn stub_usb_dpram() -> *mut u8;

    pub fn usb_host_test_tinyusb_inits() -> u32;

    /// How many of the plugin's tinyusb initialisations reset the USB
    /// controller.
    pub fn usb_host_test_controller_resets() -> u32;

    /// Whether the shim's picoboot handler claims a control request before the
    /// plugin's own sees it.
    pub fn usb_host_test_set_picoboot_claims_control(claims: u8);

    /// Call the plugin's `tud_vendor_control_xfer_cb` with an assembled
    /// request.  Returns whether the plugin claimed it.
    pub fn usb_host_test_vendor_control(
        stage: u8,
        bm_request_type: u8,
        b_request: u8,
        w_index: u16,
    ) -> bool;

    /// How many buffers the plugin has offered through `tud_control_xfer`.
    pub fn usb_host_test_control_xfer_count() -> u32;

    /// What the last offer carried.  Returns the length the plugin declared,
    /// which may exceed `max_len`.
    pub fn usb_host_test_take_control_xfer(buf: *mut u8, max_len: u32) -> u32;

    /// How many `ORA_ID_SET_IRQ_ENABLED` calls the plugin has made.
    pub fn usb_host_test_irq_enabled_calls() -> u32;

    /// The last `ORA_ID_SET_IRQ_ENABLED` call's interrupt, enable argument and
    /// result, as `irq | (enable << 8) | (result << 16)`.
    pub fn usb_host_test_last_irq_enabled() -> u32;

    /// The plugin header's `properties1`.
    pub fn usb_host_test_header_properties1() -> u8;

    /// Calls the plugin header's `irq_handler` as the firmware does.
    pub fn usb_host_test_header_irq(irq: u8);

    /// How many times the stand-in for dcd_rp2040's `dcd_int_handler()` has
    /// run.
    pub fn usb_host_test_dcd_int_handler_calls() -> u32;

    /// Enables or disables the USB controller interrupt through the plugin, as
    /// tinyusb's dcd_rp2040 driver does.
    pub fn usb_host_test_enable_usb_irq(enabled: u8);
}

// The descriptor callbacks tinyusb fetches from the plugin.
//
// Each returns a pointer to a block that states its own length — byte 0 for the
// device and string descriptors, `wTotalLength` at offset 2 for the
// configuration and BOS.  A scenario reads that length and takes that many
// bytes, which is what a host does, and so is what makes a descriptor lying
// about its own length a failure rather than something the harness quietly
// corrects.
unsafe extern "C" {
    pub fn tud_descriptor_device_cb() -> *const u8;
    pub fn tud_descriptor_configuration_cb(index: u8) -> *const u8;
    pub fn tud_descriptor_bos_cb() -> *const u8;
    pub fn tud_descriptor_string_cb(index: u8, langid: u16) -> *const u16;
}

// How long two of those descriptors really are.
//
// Each declares its own length in a `wTotalLength` the host trusts, so the
// declared length cannot check itself — and the true size is a `sizeof` only the
// plugin's own file can take.  These are compiled into the plugin under
// `ORA_HOST_TEST` for that reason alone.
unsafe extern "C" {
    pub fn onerom_usb_test_configuration_desc_size() -> u32;
    pub fn onerom_usb_test_bos_desc_size() -> u32;
}

// The plugin's own peer data, compiled into the plugin under `ORA_HOST_TEST`.
// A host build's address doesn't fit the header's 32-bit `peer_data`.
unsafe extern "C" {
    pub fn onerom_usb_test_peer_data() -> *const u32;
}

// The I2C block, the GPIO and pad registers, and the picobootx core for the
// I2C instance, from `csrc/usb_i2c_shim.c`.
unsafe extern "C" {
    /// The I2C block the plugin set up, 0 or 1, or -1 if it set up neither.
    pub fn usb_host_test_i2c_block() -> i32;

    /// What the plugin last wrote to an I2C configuration register, by offset.
    pub fn usb_host_test_i2c_reg(offset: u32) -> u32;

    /// What the plugin last wrote to a GPIO's control and pad registers.
    pub fn usb_host_test_gpio_ctrl(gpio: u8) -> u32;
    pub fn usb_host_test_gpio_pad(gpio: u8) -> u32;

    /// The reset bits the plugin has cleared.
    pub fn usb_host_test_resets_cleared() -> u32;

    /// Whether the I2C interrupt is asserted.
    pub fn usb_host_test_i2c_irq_pending() -> bool;

    /// A byte the I2C block received.  False while the receive FIFO is full.
    pub fn usb_host_test_i2c_push(byte: u8, first: bool) -> bool;

    /// A stop condition.
    pub fn usb_host_test_i2c_stop();

    /// The host clocking the next byte of a read, and whether the plugin has
    /// yet to answer it.
    pub fn usb_host_test_i2c_read_request();
    pub fn usb_host_test_i2c_read_request_pending() -> bool;

    /// The byte the plugin wrote for the read, or -1.
    pub fn usb_host_test_i2c_take_tx() -> i32;

    /// Whether the plugin started an I2C instance of picobootx.
    pub fn usb_host_test_pb_i2c_present() -> bool;

    /// Fail every command the I2C instance takes with INVALID_STATE.
    pub fn usb_host_test_pb_set_busy_elsewhere(busy: u8);

    /// Commands the I2C instance has read, and resets it has had.
    pub fn usb_host_test_pb_i2c_commands() -> u32;
    pub fn usb_host_test_pb_i2c_resets() -> u32;
    pub fn usb_host_test_pb_i2c_aborts() -> u32;

    /// Blocks of the current FLASH_ERASE erased, one each main loop pass.
    pub fn usb_host_test_pb_i2c_erase_blocks_done() -> u32;

    /// The byte at offset `i` of every IN transfer.
    pub fn usb_host_test_pb_in_byte(i: u32) -> u8;

    /// The last command's OUT data.
    pub fn usb_host_test_pb_i2c_take_out(buf: *mut u8, max_len: u32) -> u32;
}

// Further controls for the I2C scenarios, from `csrc/usb_shim.c` and
// `csrc/usb_i2c_shim.c`.
unsafe extern "C" {
    /// A transmit abort, and whether one is still raised.
    pub fn usb_host_test_i2c_tx_abort();
    pub fn usb_host_test_i2c_tx_abort_pending() -> bool;

    /// Raise an interrupt from inside the I2C instance's next task, where the
    /// main loop has the I2C interrupts masked, and read what the handler did.
    pub fn usb_host_test_pb_i2c_irq_in_task(irq: u8);
    pub fn usb_host_test_pb_i2c_irq_in_task_result(
        rx_before: *mut u8,
        rx_after: *mut u8,
        mask_after: *mut u32,
    ) -> bool;

    /// The I2C transport's functions, called as picobootx calls them.
    pub fn usb_host_test_pb_i2c_rx_available() -> u32;
    pub fn usb_host_test_pb_i2c_rx_read(buf: *mut u8, len: u32) -> u32;
    pub fn usb_host_test_pb_i2c_tx_write(buf: *const u8, len: u32) -> u32;

    /// Resets of the USB instance.
    pub fn usb_host_test_usb_picoboot_resets() -> u32;
    pub fn usb_host_test_usb_picoboot_aborts() -> u32;
    pub fn usb_host_test_usb_phase(phase: u8);
    pub fn app_picoboot_rx_cb(available_bytes: u32);
    pub fn app_picoboot_tx_cb(sent_bytes: u32);

    /// Fail `ORA_ID_SET_IRQ_ENABLED` for one interrupt.
    pub fn usb_host_test_fail_irq_enabled(irq: u8);

    /// Report `pins` in place of the config's reserved image select pins, or
    /// -1 for the config's.
    pub fn usb_host_test_set_reserved_sel_pins(pins: i32);

    /// The plugin's bus reset callback, which tinyusb's driver calls.
    pub fn app_picoboot_reset_cb();
}
