// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

// The USB plugin's picobootx implementation.  This
// - plumbs in picobootx to the plugin itself
// - provides USB plugin specific picoboot protocol handling.

#define USB_PICOBOOTX_IMPL

#include "usb_plugin.h"
#include "picobootx.h"
#include "picobootx_impl.h"
#include "picobootx_tinyusb.h"
#include "usb_picobootx.h"
#include "usb_rom.h"
#include "usb_custom_pbx.h"

// Picboot state block.  Statically allocated here, but it is possible to
// allocate it at initialization dynamically if needed.
static uint32_t picoboot_state_buf[PICOBOOT_STATE_SIZE / 4];
#define picoboot_state ((pb_state_block_t *)picoboot_state_buf)

// The time of the last bulk transfer or phase change, and the current phase.
// A command waiting on the host is aborted if neither happens for
// USB_PICOBOOT_IDLE_ABORT_MS.
static uint32_t usb_last_activity_ms;
static uint8_t usb_phase;

static void usb_activity(void) {
    usb_last_activity_ms = context.get_plugin_uptime_ms();
}

// Callbacks from the picoboot tinyusb vendor driver, which need to have
// picoboot_state passed in.  They just forward to the picoboot library
// callbacks.
void app_picoboot_rx_cb(uint32_t available_bytes) {
    usb_activity();
    picoboot_rx_cb(picoboot_state, available_bytes);
}
void app_picoboot_tx_cb(uint32_t sent_bytes) {
    usb_activity();
    picoboot_tx_cb(picoboot_state, sent_bytes);
}

// The USB instance's transport: picobootx's tinyusb transport, with the phase
// recorded on the way through, which is how the timeout knows a command is
// waiting on the host.
static uint32_t t_rx_available(pb_tctx_t t) {
    (void)t;
    return picoboot_tinyusb->rx_available(&picoboot_tinyusb);
}
static uint32_t t_rx_read(pb_tctx_t t, void *buf, uint32_t len) {
    (void)t;
    return picoboot_tinyusb->rx_read(&picoboot_tinyusb, buf, len);
}
static void t_rx_clear(pb_tctx_t t) {
    (void)t;
    picoboot_tinyusb->rx_clear(&picoboot_tinyusb);
}
static void t_phase(pb_tctx_t t, pb_phase_t phase) {
    (void)t;
    usb_phase = (uint8_t)phase;
    usb_activity();
    picoboot_tinyusb->phase(&picoboot_tinyusb, phase);
}
static uint32_t t_tx_available(pb_tctx_t t) {
    (void)t;
    return picoboot_tinyusb->tx_available(&picoboot_tinyusb);
}
static uint32_t t_tx_write(pb_tctx_t t, const void *buf, uint32_t len) {
    (void)t;
    return picoboot_tinyusb->tx_write(&picoboot_tinyusb, buf, len);
}
static void t_tx_flush(pb_tctx_t t) {
    (void)t;
    picoboot_tinyusb->tx_flush(&picoboot_tinyusb);
}
static void t_tx_clear(pb_tctx_t t) {
    (void)t;
    picoboot_tinyusb->tx_clear(&picoboot_tinyusb);
}
static bool t_tx_pending(pb_tctx_t t) {
    (void)t;
    return picoboot_tinyusb->tx_pending(&picoboot_tinyusb);
}
static bool t_send_ack(pb_tctx_t t) {
    (void)t;
    return picoboot_tinyusb->send_ack(&picoboot_tinyusb);
}
static bool t_is_stalled(pb_tctx_t t) {
    (void)t;
    return picoboot_tinyusb->is_stalled(&picoboot_tinyusb);
}
static void t_set_stalled(pb_tctx_t t, bool stalled) {
    (void)t;
    picoboot_tinyusb->set_stalled(&picoboot_tinyusb, stalled);
}

static const picoboot_transport_t k_usb_transport = {
    .rx_available = t_rx_available,
    .rx_read      = t_rx_read,
    .rx_clear     = t_rx_clear,
    .phase        = t_phase,
    .tx_available = t_tx_available,
    .tx_write     = t_tx_write,
    .tx_flush     = t_tx_flush,
    .tx_clear     = t_tx_clear,
    .tx_pending   = t_tx_pending,
    .send_ack     = t_send_ack,
    .is_stalled   = t_is_stalled,
    .set_stalled  = t_set_stalled,
};
static const picoboot_transport_t *const usb_transport = &k_usb_transport;

// A bus reset, a detach or a change of configuration.  The host can't send
// INTERFACE_RESET once it has gone, and this releases the lock a command it
// abandoned holds.
void app_picoboot_reset_cb(void) {
    picoboot_reset(picoboot_state);
}

// This callback is tud_vendor_control_xfer_cb, which is implemented by the
// application, and also needs to call into picoboot.
bool app_picoboot_control_xfer_cb(
    uint8_t rhport,
    uint8_t stage,
    tusb_control_request_t const *request
) {
    return picoboot_control_xfer_cb(picoboot_state, rhport, stage, request);
}

// Picoboot callback operations to provide implementations for the picoboot
// APIs.  We mostly use defaults.
static const picoboot_ops_t picoboot_ops = {
    .exclusive_access = picoboot_default_exclusive_access,
    .exit_xip = picoboot_default_exit_xip,
    .enter_xip = picoboot_default_enter_xip,
    .reboot2 = picoboot_default_reboot2,
    .read_prepare = app_picoboot_read_prepare, 
    .read = app_picoboot_read,
    .write_prepare = app_picoboot_write_prepare,
    .flash_page_write = picoboot_default_flash_page_write,
    .flash_erase_prepare = app_picoboot_flash_erase_prepare,
    .flash_erase = picoboot_default_flash_erase,
    .write = app_picoboot_write,
    .otp_read = picoboot_default_otp_read,
    .otp_write = picoboot_default_otp_write,
    .get_info_prepare = picoboot_default_get_info_prepare,
    .get_info = picoboot_default_get_info,
};

// One ROM picoboot protocol extenson handler
static pb_status_t onerom_picobootx_dispatch(
    const picoboot_cmd_t *cmd,
    uint8_t *buf,
    uint32_t buf_len,
    uint32_t *bytes_written,
    void *ctx
);
static pb_status_t onerom_picobootx_fill(
    const picoboot_cmd_t *cmd,
    uint8_t *buf,
    uint32_t max_len,
    uint32_t *bytes_written,
    bool *done,
    void *ctx
);
static const picoboot_custom_ops_t onerom_picobootx_ops = {
    .magic    = ONEROM_PICOBOOTX_MAGIC,
    .dispatch = onerom_picobootx_dispatch,
    .fill     = onerom_picobootx_fill,
};

#if defined(ORA_HOST_TEST)
// The One ROM commands, for a host test to drive directly.
//
// On a device these handlers are reached only through picoboot, which holds the
// table this returns and calls them with the framing rules already applied.  A
// host test stands where picoboot does, so it needs the same table — and taking
// it from here rather than from a copy of its own is what makes the test assert
// the plugin's registration as well as its handlers.
const picoboot_custom_ops_t *onerom_picobootx_test_ops(void) {
    return &onerom_picobootx_ops;
}
#endif // ORA_HOST_TEST

// A flash write buffer required by picoboot to batch flash writes so it has
// 256 bytes to write at a time - the flash page size.  It must be 4 byte
// aligned.
static uint8_t write_buf[256] __attribute__((aligned(4)));

// The flash write buffer and the one-command lock, shared by the USB and I2C
// instances.
static uint32_t picoboot_shared_buf[PICOBOOT_SHARED_SIZE / 4];
#define picoboot_shared ((pb_shared_t *)picoboot_shared_buf)

void usb_picoboot_instance_init(pb_state_block_t *state, pb_tctx_t transport) {
    picoboot_init(
        state,
        transport,
        picoboot_shared,
        &picoboot_ops,
        &onerom_picobootx_ops,
        &context
    );
}

void usb_picoboot_init(void) {
    picoboot_shared_init(picoboot_shared, write_buf);
    usb_picoboot_instance_init(picoboot_state, &usb_transport);
}

void usb_picoboot_task(void) {
    bool waiting = (usb_phase == PB_PHASE_IN) || (usb_phase == PB_PHASE_OUT);
    if (waiting && ((context.get_plugin_uptime_ms() - usb_last_activity_ms)
                    >= USB_PICOBOOT_IDLE_ABORT_MS)) {
        LOG("USB: picoboot command idle for %ums, aborting", USB_PICOBOOT_IDLE_ABORT_MS);
        picoboot_abort(picoboot_state);
        usb_activity();
    }
    picoboot_task(picoboot_state);
}

// ---------------------------------------------------------------------------
// Custom range handlers: logical ROM
//
// Base address ORA_LIVE_ROM_BASE_ADDR.  Size is the logical ROM size of
// the ROM currently being served, retrieved from ctx.  A read returns the
// original (un-mangled) byte at the given logical ROM address, regardless of
// how the image is stored in RAM.
// ---------------------------------------------------------------------------

static pb_status_t app_range_logical_rom_read_prepare(
    uint32_t addr,
    uint32_t len,
    void *ctx
) {
    const usb_plugin_context_t *uctx = (const usb_plugin_context_t *)ctx;
    uint32_t rom_size = app_get_active_rom_size(uctx);

    if (addr < ORA_LIVE_ROM_BASE_ADDR ||
        len > rom_size ||
        (addr - ORA_LIVE_ROM_BASE_ADDR) > (rom_size - len)) {
        return PB_STATUS_NOT_FOUND;
    }

    return PB_STATUS_OK;
}


static pb_status_t app_range_logical_rom_read(
    uint32_t addr,
    uint8_t  *buf,
    uint32_t len,
    void *ctx
) {
    addr &= 0x0FFFFFFF;
 
    for (uint32_t i = 0; i < len; i++) {
        uint32_t    value;
        pb_status_t st = app_get_logical_byte_from_logical_addr(
            addr + i,
            &value,
            (const usb_plugin_context_t *)ctx
        );
        if (st != PB_STATUS_OK) {
            return st;
        }
        buf[i] = (uint8_t)value;
    }
    return PB_STATUS_OK;
}

static pb_status_t app_range_logical_rom_write_prepare(
    uint32_t addr,
    uint32_t len,
    bool *is_flash,
    void *ctx
) {
    const usb_plugin_context_t *uctx = (const usb_plugin_context_t *)ctx;
    uint32_t rom_size = app_get_active_rom_size(uctx);

    if (addr < ORA_LIVE_ROM_BASE_ADDR ||
        len > rom_size ||
        (addr - ORA_LIVE_ROM_BASE_ADDR) > (rom_size - len)) {
        return PB_STATUS_NOT_FOUND;
    }

    *is_flash = false;
    return PB_STATUS_OK;
}


static pb_status_t app_range_logical_rom_write(
    uint32_t addr,
    const uint8_t *buf,
    uint32_t len,
    void *ctx
) {
    const usb_plugin_context_t *uctx = (const usb_plugin_context_t *)ctx;
 
    addr &= 0x0FFFFFFF;
 
    // A live ROM write changes the image served, so it is no longer a copy of
    // a flash slot and the selected flash slot is set to 0xFF.  This is done
    // before writing the first byte, because a write that stops partway has
    // still changed the image.  Firmware before 0.8.2 doesn't provide
    // ORA_ID_SET_ROM_SLOT_INDEX.
    ora_set_rom_slot_index_fn_t set_index =
        uctx->ora_lookup_fn(ORA_ID_SET_ROM_SLOT_INDEX);
    if (set_index != NULL) {
        set_index(0xFF);
    }

    pb_status_t st = PB_STATUS_OK;
    for (uint32_t i = 0u; (i < len) && (st == PB_STATUS_OK); i++) {
        st = app_set_logical_byte_at_logical_addr(addr + i, buf[i], uctx);
    }
    return st;
}

// ---------------------------------------------------------------------------
// Custom range handlers: USB DPRAM
//
// Read only.  Read a byte at a time, as an unaligned access to USB DPRAM
// faults.
// ---------------------------------------------------------------------------

#if defined(ORA_HOST_TEST)
const volatile uint8_t *usb_host_test_dpram(void);
#define USB_DPRAM usb_host_test_dpram()
#else
#define USB_DPRAM ((const volatile uint8_t *)(uintptr_t)ORA_USB_DPRAM_BASE_ADDR)
#endif

static pb_status_t app_range_usb_dpram_read_prepare(
    uint32_t addr,
    uint32_t len,
    void *ctx
) {
    (void)ctx;

    if (addr < ORA_USB_DPRAM_BASE_ADDR ||
        len > ORA_USB_DPRAM_SIZE ||
        (addr - ORA_USB_DPRAM_BASE_ADDR) > (ORA_USB_DPRAM_SIZE - len)) {
        return PB_STATUS_NOT_FOUND;
    }

    return PB_STATUS_OK;
}

static pb_status_t app_range_usb_dpram_read(
    uint32_t addr,
    uint8_t  *buf,
    uint32_t len,
    void *ctx
) {
    (void)ctx;

    const volatile uint8_t *src = USB_DPRAM + (addr - ORA_USB_DPRAM_BASE_ADDR);
    for (uint32_t i = 0u; i < len; i++) {
        buf[i] = src[i];
    }
    return PB_STATUS_OK;
}

// ---------------------------------------------------------------------------
// Custom range dispatch helpers
// ---------------------------------------------------------------------------

// Walk the custom prepare handlers.  Returns PB_STATUS_OK if a handler owns
// the range, PB_STATUS_NOT_FOUND if no handler matches, or another status to
// reject immediately.
static pb_status_t app_custom_prepare(uint32_t addr, uint32_t len, void *ctx) {
    for (uint32_t i = 0u; i < APP_CUSTOM_READ_RANGE_COUNT; i++) {
        pb_status_t st = k_custom_read_ranges[i].prepare(addr, len, ctx);
        if (st != PB_STATUS_NOT_FOUND) {
            return st;
        }
    }
    return PB_STATUS_NOT_FOUND;
}

// Walk the custom read handlers.  Calls prepare first to identify the owning
// handler, then calls its read.  Returns PB_STATUS_NOT_FOUND if no handler
// matches.
static pb_status_t app_custom_read(
    uint32_t addr,
    uint8_t *buf,
    uint32_t len,
    void *ctx
) {
    for (uint32_t i = 0u; i < APP_CUSTOM_READ_RANGE_COUNT; i++) {
        pb_status_t st = k_custom_read_ranges[i].prepare(addr, len, ctx);
        if (st == PB_STATUS_OK) {
            return k_custom_read_ranges[i].read(addr, buf, len, ctx);
        }
        if (st != PB_STATUS_NOT_FOUND) {
            return st;
        }
    }
    return PB_STATUS_NOT_FOUND;
}

// Similar functions for write range handling. 

static pb_status_t app_custom_write_prepare(uint32_t addr, uint32_t len, bool *is_flash, void *ctx) {
    for (uint32_t i = 0u; i < APP_CUSTOM_WRITE_RANGE_COUNT; i++) {
        pb_status_t st = k_custom_write_ranges[i].prepare(addr, len, is_flash, ctx);
        if (st != PB_STATUS_NOT_FOUND) {
            return st;
        }
    }
    return PB_STATUS_NOT_FOUND;
}

static pb_status_t app_custom_write(
    uint32_t addr,
    const uint8_t *buf,
    uint32_t len,
    void *ctx
) {
    // prepare is called here only for routing — is_flash was already
    // communicated to the picoboot core via app_picoboot_write_prepare.  Hence
    // it is discarded in this function.
    bool is_flash;
    for (uint32_t i = 0u; i < APP_CUSTOM_WRITE_RANGE_COUNT; i++) {
        pb_status_t st = k_custom_write_ranges[i].prepare(addr, len, &is_flash, ctx);
        if (st == PB_STATUS_OK) {
            return k_custom_write_ranges[i].write(addr, buf, len, ctx);
        }
        if (st != PB_STATUS_NOT_FOUND) {
            return st;
        }
    }
    return PB_STATUS_NOT_FOUND;
}

// ---------------------------------------------------------------------------
// Public read_prepare and read callbacks (wired into picoboot_ops_t)
// ---------------------------------------------------------------------------

pb_status_t app_picoboot_read_prepare(uint32_t addr, uint32_t size, void *ctx) {
    pb_status_t st = picoboot_default_read_prepare(addr, size, ctx);
    if (st == PB_STATUS_OK) {
        return PB_STATUS_OK;
    }

    st = app_custom_prepare(addr, size, ctx);
    if (st == PB_STATUS_NOT_FOUND) {
        DEBUG("read_prepare: no handler for addr=0x%08lx size=%lu",
              (unsigned long)addr, (unsigned long)size);
        return PB_STATUS_INVALID_ADDRESS;
    }
    return st;
}

pb_status_t app_picoboot_read(
    uint32_t  addr,
    uint8_t  *buf,
    uint32_t  len,
    void     *ctx
) {
    // Optimise the for the custom range cases.
    pb_status_t st = app_custom_read(addr, buf, len, ctx);
    if (st != PB_STATUS_NOT_FOUND) {
        return st;
    }

    // No custom handler matched; must be a default range, already validated
    // in read_prepare.
    return picoboot_default_read(addr, buf, len, ctx);
}


// ---------------------------------------------------------------------------
// Public write_prepare and write callbacks (wired into picoboot_ops_t)
// ---------------------------------------------------------------------------

pb_status_t app_picoboot_write_prepare(
    uint32_t  addr,
    uint32_t  size,
    bool     *is_flash,
    void     *ctx
) {
    pb_status_t st = app_custom_write_prepare(addr, size, is_flash, ctx);
    if (st == PB_STATUS_OK) {
        *is_flash = false;
        return PB_STATUS_OK;
    }
    if (st != PB_STATUS_NOT_FOUND) {
        return st;
    }

    if (addr < FLASH_PROTECTED_END &&
        (addr + size) > ORA_FLASH_CS0_BASE_ADDR) {
        LOG("write_prepare: address in protected flash region: addr=0x%08lx size=%lu",
            (unsigned long)addr, (unsigned long)size);
        return PB_STATUS_NOT_PERMITTED;
    }

    // No custom handler matched; check if it's a default range.
    return picoboot_default_write_prepare(addr, size, is_flash, ctx);
}

pb_status_t app_picoboot_write(
    uint32_t        addr,
    const uint8_t  *buf,
    uint32_t        len,
    void           *ctx
) {
    pb_status_t st = app_custom_write(addr, buf, len, ctx);
    if (st != PB_STATUS_NOT_FOUND) {
        return st;
    }

    // No custom handler matched; must be a default range, already validated
    // in write_prepare.
    return picoboot_default_write(addr, buf, len, ctx);
}

// ---------------------------------------------------------------------------
// Public flash_erase_prepare callback (wired into picoboot_ops_t)
// ---------------------------------------------------------------------------

pb_status_t app_picoboot_flash_erase_prepare(
    const pb_addr_size_args_t *args,
    void *ctx
) {
    pb_status_t st = picoboot_default_flash_erase_prepare(args, ctx);
    if (st != PB_STATUS_OK) {
        return st;
    }

    // Erasing these while One ROM is running bricks it
    if (args->addr < FLASH_PROTECTED_END &&
        (args->addr + args->size) > ORA_FLASH_CS0_BASE_ADDR) {
        LOG("flash_erase_prepare: address in protected flash region: addr=0x%08lx size=%lu",
            (unsigned long)args->addr, (unsigned long)args->size);
        return PB_STATUS_NOT_PERMITTED;
    }

    return PB_STATUS_OK;
}

// ---------------------------------------------------------------------------
// One ROM picoboot protocol extension handling
// ---------------------------------------------------------------------------

// Set up the device -> host data phase of a custom command.
//
// total is what the command's transfer_len asks for and what onerom_picobootx_
// fill must produce exactly: the host reads that many bytes and no more, so
// under-producing hangs its read and over-producing desynchronises the stream.
static pb_status_t onerom_in_xfer_begin(
    const picoboot_cmd_t *cmd,
    uint8_t first_gpio,
    uint8_t led_id
) {
    if (cmd->transfer_len == 0u ||
        cmd->transfer_len > ONEROM_MAX_TRANSFER_LEN) {
        return PB_STATUS_INVALID_TRANSFER_LEN;
    }

    context.in_xfer.offset = 0u;
    context.in_xfer.total = cmd->transfer_len;
    context.in_xfer.first_gpio = first_gpio;
    context.in_xfer.led_id = led_id;

    return PB_STATUS_OK;
}

// Validate ONEROM_CMD_GET_CAPS and prepare its response.
//
// Any transfer_len within the bound is accepted rather than only
// ONEROM_CAPS_LEN, because onerom_caps_t is meant to grow: a newer host asking
// for more gets zero padding, and an older host asking for less gets a prefix,
// which is exactly what struct_len lets it make sense of.
static pb_status_t onerom_caps_prepare(const picoboot_cmd_t *cmd) {
    return onerom_in_xfer_begin(cmd, 0u, 0u);
}

// Validate ONEROM_CMD_LED_QUERY and prepare its response.
//
// Any transfer_len within the bound is accepted rather than only
// ONEROM_LED_STATE_LEN, for the reason onerom_caps_prepare gives.  An LED this
// board does not have is not refused here - it is answered, with present clear.
static pb_status_t onerom_led_query_prepare(const picoboot_cmd_t *cmd) {
    const onerom_led_query_args_t *args =
        (const onerom_led_query_args_t *)cmd->args;
    onerom_led_state_t state;
    pb_status_t status;

    if (!led_can_query()) {
        return PB_STATUS_UNKNOWN_CMD;
    }

    // Asked here rather than in fill, so a channel this device does not know is
    // refused before a data phase the host would then have to drain.
    status = led_fill_state(args->led_id, &state);
    if (status != PB_STATUS_OK) {
        return status;
    }

    return onerom_in_xfer_begin(cmd, 0u, args->led_id);
}

// Validate ONEROM_CMD_GPIO_QUERY and prepare its response.
static pb_status_t onerom_gpio_query_prepare(const picoboot_cmd_t *cmd) {
    const onerom_gpio_query_args_t *args =
        (const onerom_gpio_query_args_t *)cmd->args;

    if (!(context.features & ONEROM_FEAT_GPIO_QUERY)) {
        return PB_STATUS_NOT_PERMITTED;
    }

    // The device is the authority on how many GPIOs it has; the host sizes its
    // run from the num_gpios this same plugin reported in its capabilities.
    if (args->count == 0u ||
        ((uint32_t)args->first_gpio + args->count) > context.num_gpios) {
        return PB_STATUS_INVALID_ARG;
    }

    // Unlike the capabilities, this response has no growth story of its own -
    // the entry size is fixed and the run length is the host's - so the two
    // sides must agree on the byte count exactly.
    if (cmd->transfer_len !=
        ((uint32_t)args->count * sizeof(onerom_gpio_entry_t))) {
        return PB_STATUS_INVALID_TRANSFER_LEN;
    }

    return onerom_in_xfer_begin(cmd, args->first_gpio, 0u);
}

// Apply a ONEROM_CMD_SET_STANDBY.  The standby value is left to
// ora_set_standby to check.
static pb_status_t onerom_set_standby(const onerom_set_standby_args_t *args) {
    ora_set_standby_fn_t set_standby = context.ora_lookup_fn(ORA_ID_SET_STANDBY);
    if (set_standby == NULL) {
        return PB_STATUS_NOT_PERMITTED;
    }

    switch (set_standby(args->standby, 0u)) {
        case ORA_RESULT_OK:
            return PB_STATUS_OK;

        case ORA_RESULT_INVALID_ARG:
            return PB_STATUS_INVALID_ARG;

        default:
            // LCOV_UNREACHABLE_START - ora_set_standby returns only
            // ORA_RESULT_OK and ORA_RESULT_INVALID_ARG.  The arm stays because
            // the results are defined in api.h, not here.
            return PB_STATUS_UNKNOWN_ERROR;
            // LCOV_UNREACHABLE_STOP
    }
}

static pb_status_t serve_slot_status(ora_result_t result) {
    switch (result) {
        case ORA_RESULT_OK:
            return PB_STATUS_OK;
        case ORA_RESULT_INVALID_SLOT:
            return PB_STATUS_INVALID_ARG;
        case ORA_RESULT_TYPE_MISMATCH:
            return PB_STATUS_PRECONDITION_NOT_MET;
        case ORA_RESULT_INVALID_SIZE:
            return PB_STATUS_INVALID_DATA;
        default:
            return PB_STATUS_UNKNOWN_ERROR;
    }
}

// Apply a ONEROM_CMD_SERVE_SLOT.  See usb_custom_pbx.h for the statuses.  The
// calls are looked up here, as context has no room for them.
static pb_status_t onerom_serve_slot(const onerom_serve_slot_args_t *args) {
    if (!(context.features & ONEROM_FEAT_SERVE_SLOT)) {
        return PB_STATUS_NOT_PERMITTED;
    }
    if (args->flags & ~(ONEROM_SERVE_ALLOW_MISMATCH | ONEROM_SERVE_ALLOW_OVERWRITE)) {
        return PB_STATUS_INVALID_ARG;
    }

    ora_lookup_fn_t lookup = context.ora_lookup_fn;
    ora_get_ram_slot_count_fn_t ram_slot_count = lookup(ORA_ID_GET_RAM_SLOT_COUNT);
    ora_get_flash_slot_count_fn_t flash_slot_count = lookup(ORA_ID_GET_FLASH_SLOT_COUNT);
    ora_check_flash_slot_fn_t check = lookup(ORA_ID_CHECK_FLASH_SLOT);
    ora_copy_flash_slot_to_ram_slot_fn_t copy = lookup(ORA_ID_COPY_FLASH_SLOT_TO_RAM_SLOT);

    // The flash slot is checked before the RAM slot count, so a flash slot that
    // fails the check returns that failure, not PB_STATUS_BUFFER_TOO_SMALL.
    const uint32_t flags = ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS;
    ora_result_t result = check(args->flash_slot, flags);
    if ((result == ORA_RESULT_TYPE_MISMATCH) &&
        (args->flags & ONEROM_SERVE_ALLOW_MISMATCH)) {
        result = ORA_RESULT_OK;
    }
    if (result != ORA_RESULT_OK) {
        return serve_slot_status(result);
    }

    uint8_t active;
    result = context.get_active_ram_slot(&active);
    if (result != ORA_RESULT_OK) {
        return serve_slot_status(result);
    }
    uint8_t ram_slot = (active == 0u) ? 1u : 0u;
    if (ram_slot_count() == 1u) {
        if (!(args->flags & ONEROM_SERVE_ALLOW_OVERWRITE)) {
            return PB_STATUS_BUFFER_TOO_SMALL;
        }
        ram_slot = active;
    }

    result = copy(args->flash_slot, flags, ram_slot, 0u);
    if (result != ORA_RESULT_OK) {
        // LCOV_UNREACHABLE_START - the check above passed the flash slot and
        // its size, and ram_slot is the active RAM slot or, with more than one
        // RAM slot, RAM slot 0 or 1.  The arm stays because the copy's results
        // are defined in api.h, not here.
        return serve_slot_status(result);
        // LCOV_UNREACHABLE_STOP
    }

    // The firmware records the slot counting plugin slots.
    uint8_t rom_slot_index = (uint8_t)(args->flash_slot +
        flash_slot_count(0u) - flash_slot_count(flags));
    if (ram_slot == active) {
        ora_set_rom_slot_index_fn_t set_index = lookup(ORA_ID_SET_ROM_SLOT_INDEX);
        result = set_index(rom_slot_index);
    } else {
        ora_set_active_ram_slot_ext_fn_t set_active = lookup(ORA_ID_SET_ACTIVE_RAM_SLOT_EXT);
        result = set_active(ram_slot, rom_slot_index, 0u);
    }
    return serve_slot_status(result);
}

static pb_status_t onerom_picobootx_dispatch(
    const picoboot_cmd_t *cmd,
    uint8_t *buf,
    uint32_t buf_len,
    uint32_t *bytes_written,
    void *ctx
) {
    // ctx is the plugin context, which no command reaching this dispatch needs
    // any longer: the LED commands go to the firmware's engine and the GPIO
    // commands keep their own state.
    (void)buf; (void)buf_len; (void)bytes_written; (void)ctx;

    // Every One ROM command carries all 16 argument bytes.  The data phase is
    // per-command from here on: rejecting any command with a transfer_len, as
    // this did before ONEROM_CMD_GET_CAPS existed, would reject the two
    // commands that have one.  A host relies on that older behaviour to
    // recognise a device predating these commands - its rejection of a
    // transfer_len is the signal - so a plugin that has them must not reproduce
    // it.
    if (cmd->cmd_size != ONEROM_CMD_ARGS_LEN) {
        return PB_STATUS_INVALID_CMD_LENGTH;
    }

    // PICOBOOT_DIR_IN is the host's statement that it will read data back, not
    // part of the command ID, so it has to come off before matching.  Without
    // this, ONEROM_CMD_GET_CAPS and ONEROM_CMD_GPIO_QUERY arrive as 0x82 and
    // 0x84 and fall through to the unknown-command arm.
    uint8_t cmd_id = (uint8_t)(cmd->cmd_id & ~PICOBOOT_DIR_IN);

    switch ((onerom_cmd_id_t)cmd_id) {
        case ONEROM_CMD_SET_LED: {
            if (cmd->transfer_len != 0u) {
                return PB_STATUS_INVALID_CMD_LENGTH;
            }
            const onerom_set_led_args_t *args = (const onerom_set_led_args_t *)cmd->args;

            // Both LEDs go to the firmware's engine, which holds the mode
            // itself, so the command is applied here and its refusal reaches
            // the host.  A channel this device does not have, and a mode the
            // named LED cannot do, are both refused by the engine.
            return led_handle_set(args);
        }

        case ONEROM_CMD_GET_CAPS:
            return onerom_caps_prepare(cmd);

        case ONEROM_CMD_GPIO_SET:
            if (cmd->transfer_len != 0u) {
                return PB_STATUS_INVALID_CMD_LENGTH;
            }
            // Applied here and now, not deferred: see gpio_handle_set().
            return gpio_handle_set((const onerom_gpio_set_args_t *)cmd->args);

        case ONEROM_CMD_GPIO_QUERY:
            return onerom_gpio_query_prepare(cmd);

        case ONEROM_CMD_LED_QUERY:
            return onerom_led_query_prepare(cmd);

        case ONEROM_CMD_SET_STANDBY:
            if (cmd->transfer_len != 0u) {
                return PB_STATUS_INVALID_CMD_LENGTH;
            }
            return onerom_set_standby((const onerom_set_standby_args_t *)cmd->args);

        case ONEROM_CMD_SERVE_SLOT:
            if (cmd->transfer_len != 0u) {
                return PB_STATUS_INVALID_CMD_LENGTH;
            }
            return onerom_serve_slot((const onerom_serve_slot_args_t *)cmd->args);

        default:
            return PB_STATUS_UNKNOWN_CMD;
    }
}

// Produce the bytes of a ONEROM_CMD_GET_CAPS response lying in
// [offset, offset + len), zero-padding past the end of onerom_caps_t.
static void onerom_caps_bytes(uint8_t *buf, uint32_t offset, uint32_t len) {
    onerom_caps_t caps = {0};
    caps.struct_len = (uint16_t)sizeof(caps);
    caps.ext_major = ONEROM_PBX_EXT_MAJOR;
    caps.ext_minor = ONEROM_PBX_EXT_MINOR;
    caps.features = context.features;
    caps.num_gpios = context.num_gpios;

    // A real bound, not zero: a host is entitled to treat a non-zero value as
    // authoritative and refuse a longer hold before it ever reaches the device.
    // Zero would mean "no opinion", which this plugin has never had - it always
    // enforces ORA_GPIO_MAX_HOLD_MS - so saying so would be a lie of
    // omission.  It is reported only alongside the feature bit that makes holds
    // meaningful.
    caps.max_hold_ms = (context.features & ONEROM_FEAT_GPIO_HOLD) ?
                       ORA_GPIO_MAX_HOLD_MS : 0u;

    const uint8_t *src = (const uint8_t *)&caps;
    for (uint32_t i = 0u; i < len; i++) {
        uint32_t pos = offset + i;
        buf[i] = (pos < sizeof(caps)) ? src[pos] : 0u;
    }
}

static pb_status_t onerom_picobootx_fill(
    const picoboot_cmd_t *cmd,
    uint8_t *buf,
    uint32_t max_len,
    uint32_t *bytes_written,
    bool *done,
    void *ctx
) {
    (void)ctx;

    *bytes_written = 0u;
    *done = false;

    uint32_t remaining = context.in_xfer.total - context.in_xfer.offset;
    uint32_t len = (max_len < remaining) ? max_len : remaining;

    switch ((onerom_cmd_id_t)(cmd->cmd_id & ~PICOBOOT_DIR_IN)) {
        case ONEROM_CMD_GET_CAPS:
            onerom_caps_bytes(buf, context.in_xfer.offset, len);
            break;

        case ONEROM_CMD_LED_QUERY: {
            // Read again rather than kept from prepare: the response is 16
            // bytes and the engine can answer at any time, so re-reading costs
            // nothing and keeps no copy of it in the plugin's context.
            onerom_led_state_t state;
            pb_status_t st = led_fill_state(context.in_xfer.led_id, &state);
            if (st != PB_STATUS_OK) {
                return st;
            }

            const uint8_t *src = (const uint8_t *)&state;
            for (uint32_t i = 0u; i < len; i++) {
                uint32_t pos = context.in_xfer.offset + i;
                buf[i] = (pos < sizeof(state)) ? src[pos] : 0u;
            }
            break;
        }

        case ONEROM_CMD_GPIO_QUERY: {
            // Entries are produced one at a time, straight from the firmware,
            // so nothing has to be buffered between calls; the offset is the
            // whole of the cursor.  A call with room for less than one entry
            // produces nothing and asks to be called again, which is what the
            // fill contract's zero-bytes-not-done case is for.
            len -= len % sizeof(onerom_gpio_entry_t);
            for (uint32_t i = 0u; i < len; i += sizeof(onerom_gpio_entry_t)) {
                uint32_t index =
                    (context.in_xfer.offset + i) / sizeof(onerom_gpio_entry_t);
                onerom_gpio_entry_t entry;
                pb_status_t st = gpio_fill_entry(
                    (uint8_t)(context.in_xfer.first_gpio + index),
                    &entry
                );
                if (st != PB_STATUS_OK) {
                    return st;
                }
                memcpy(&buf[i], &entry, sizeof(entry));
            }
            break;
        }

        default:
            // Unreachable: dispatch only starts a data phase for the three
            // commands above.
            ERR("Unexpected fill for cmd_id 0x%02x", cmd->cmd_id);
            return PB_STATUS_UNKNOWN_ERROR;
    }

    context.in_xfer.offset += len;
    *bytes_written = len;
    *done = (context.in_xfer.offset >= context.in_xfer.total);

    return PB_STATUS_OK;
}