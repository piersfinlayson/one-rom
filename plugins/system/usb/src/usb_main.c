// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

// One ROM system plugin implementing USB

#include "usb_plugin.h"
#include "tusb.h"
#include "device/dcd.h"
#include "usb_descriptors.h"
#include "usb_picobootx.h"
#include "usb_i2c.h"
#include "picobootx.h"

// Optimisations:
// - Add IRQ prioritisation a la SDK

// Define this plugin's attribues
void usb_main(
    ora_lookup_fn_t ora_lookup_fn,
    ora_plugin_type_t plugin_type,
    const ora_entry_args_t *entry_args
);
// This plugin's capabilities.  See usb_peer.h.
static const struct {
    usb_peer_usbi_t usbi;
    uint32_t        end;
} usb_peer_data = {
    .usbi = {
        .hdr = {
            .format  = USB_PEER_USBI_FORMAT,
            .size    = sizeof(usb_peer_usbi_t),
            .version = USB_PEER_USBI_VERSION,
        },
        .serial_ports = USB_PEER_USBI_SERIAL_PORT_1 | USB_PEER_USBI_SERIAL_PORT_2,
    },
    .end = 0,
};
_Static_assert(sizeof(usb_peer_data) == sizeof(usb_peer_usbi_t) + 4u,
               "usb_peer_data must be contiguous");

#if defined(ORA_HOST_TEST)
// This plugin's peer data, for a test.  A host build's address doesn't fit the
// header's 32-bit peer_data.
const uint32_t *onerom_usb_test_peer_data(void) {
    return (const uint32_t *)&usb_peer_data;
}
#endif // ORA_HOST_TEST

static void usb_irq_handler(ora_irq_t irq);

ORA_SECTION(".plugin_header")
const ora_plugin_header_t ora_plugin_header = {
    .magic    = ORA_PLUGIN_MAGIC,
    .api_version  = ORA_PLUGIN_VERSION_1,
    .major_version = MAJOR_VERSION,
    .minor_version = MINOR_VERSION,
    .patch_version = PATCH_VERSION,
    .build_version = BUILD_VERSION,
    .entry  = usb_main,
    .plugin_type = ORA_PLUGIN_TYPE_SYSTEM,
    .sam_usage = 255,
    .overrides1 = ORA_OVERRIDE1_DISABLE_VBUS_DETECT,
    .properties1 = ORA_PROPERTY1_SUPPORTS_YIELD | ORA_PROPERTY1_RESERVE_USB,
    .min_fw_major_version = 0,
    .min_fw_minor_version = 8,
    .min_fw_patch_version = 1,
    .usb_controller_dpram_size = CFG_TUD_RP2040_DPRAM_SIZE,
#if defined(ORA_HOST_TEST)
    // A host build's addresses don't fit the field and nothing reads it.
    .peer_data = 0,
#else
    .peer_data = (uint32_t)(uintptr_t)&usb_peer_data,
#endif
    .irq_handler = usb_irq_handler,
    .reserved = {0},
};
_Static_assert(CFG_TUD_RP2040_DPRAM_SIZE <= ORA_USB_CONTROLLER_DPRAM_MAX,
    "tinyusb's USB DPRAM is more than a plugin can reserve");

// Plugin context, stored in .bss
usb_plugin_context_t context;

// Returns the user plugin's USBc block, or NULL if the block is missing or
// invalid.
const usb_peer_usbc_t *usb_peer_usbc(void) {
    ora_get_peer_data_fn_t get_peer_data =
        context.ora_lookup_fn(ORA_ID_GET_PEER_DATA);
    const uint32_t *block = NULL;
    if ((get_peer_data == NULL)
        || (get_peer_data(USB_PEER_USBC_FORMAT, 0, &block) != ORA_RESULT_OK)) {
        return NULL;
    }
    const usb_peer_usbc_t *usbc = (const usb_peer_usbc_t *)block;
    if ((usbc->hdr.version < 1u) || (usbc->hdr.size < sizeof(usb_peer_usbc_t))) {
        return NULL;
    }
    return usbc;
}

// Place the plugin's initialised data and clear its zeroed data.
//
// The addresses come from the plugin's linker script, so this has nothing to
// act on in a host test build — the plugin's data is the host process's, placed
// by its own toolchain before main runs.  The symbols do not exist there
// either, which is why the whole body is compiled out rather than skipped at
// run time.
void init_data_bss(void) {
#if !defined(ORA_HOST_TEST)
    extern uint32_t __ramfunc_start;
    extern uint32_t __ramfunc_end;
    extern uint32_t __ramfunc_load;
    extern uint32_t __data_start;
    extern uint32_t __data_end;
    extern uint32_t __data_load;
    extern uint32_t __bss_start;
    extern uint32_t __bss_end;

    // Copy .ramfunc from LMA (flash) to VMA (RAM)
    uint32_t *src = &__ramfunc_load;
    uint32_t *dst = &__ramfunc_start;
    while (dst < &__ramfunc_end) {
        *dst++ = *src++;
    }

    // Copy .data from LMA (flash) to VMA (RAM)
    src = &__data_load;
    dst = &__data_start;
    while (dst < &__data_end) {
        *dst++ = *src++;
    }

    // Zero .bss
    dst = &__bss_start;
    while (dst < &__bss_end) {
        *dst++ = 0;
    }
#endif // !ORA_HOST_TEST
}

uint32_t board_millis(void) {
    return context.get_plugin_uptime_ms();
}

// tinyusb's name for it
uint32_t tusb_time_millis_api(void) {
    return board_millis();
}

void usb_plugin_task(void) {
    // ONEROM_CMD_SET_LED, ONEROM_CMD_GPIO_SET and ONEROM_CMD_SET_STANDBY are
    // applied in the dispatch handler.  Only the timed release of a bounded
    // GPIO hold is deferred to here - an LED mode that runs on is the firmware
    // engine's to keep going, not this plugin's.
    gpio_release_expired_holds();
}

// Number of UTF-16 code units picoboot_get_serial() must be given room for: 16
// hex digits and the NUL it terminates them with.
#define USB_CHIP_ID_SERIAL_UNITS 17

// Yield the device's effective USB serial.  See usb_plugin.h for the contract.
//
// The metadata getter is looked up per call rather than held, because both
// callers are occasional - a descriptor request and a terminal attaching - and
// a held pointer would cost static RAM the plugin has little of.
size_t usb_get_serial(char *out, size_t out_size) {
    if (out == NULL || out_size == 0) {
        return 0;
    }
    out[0] = '\0';

    const char *override = NULL;
    ora_get_metadata_str_fn_t get_metadata_str =
        context.ora_lookup_fn(ORA_ID_GET_METADATA_STR);
    if (get_metadata_str != NULL) {
        // The override string lives in flash and is read in place.  An unset
        // field reports OK with a NULL pointer, which is the common case rather
        // than a failure.
        if (get_metadata_str(ORA_METADATA_KEY_SERIAL_OVERRIDE, &override)
            != ORA_RESULT_OK) {
            override = NULL;
        }
    }

    // An override set to the empty string is treated as no override, so the
    // chip ID is still used.  A device presenting a zero length serial cannot
    // be told apart from its peers by anything selecting on serial, and the
    // metadata accepts an empty string, so this is reachable rather than
    // theoretical.
    if (override != NULL && override[0] == '\0') {
        override = NULL;
    }

    size_t len = 0;
    if (override != NULL) {
        while (override[len] != '\0' && len < out_size - 1) {
            out[len] = override[len];
            len++;
        }
        out[len] = '\0';
        return len;
    }

    // picobootx produces the chip ID as UTF-16, for the descriptor that first
    // wanted it.  Every code unit is a hex digit, so narrowing to ASCII here
    // loses nothing.
    uint16_t units[USB_CHIP_ID_SERIAL_UNITS];
    size_t count = picoboot_get_serial(units, sizeof(units) / sizeof(units[0]));
    while (len < count && len < out_size - 1) {
        out[len] = (char)units[len];
        len++;
    }
    out[len] = '\0';
    return len;
}

// In exclusive serial IN mode:
// - Only channel 0 goes to the serial port.  See usb_log.c.
// - One ROM's log is in USB DPRAM above the endpoint buffers.
// - The plugin doesn't clear the log.  See rp2usb_init() in tinyusb.
void usb_init(ora_lookup_fn_t ora_lookup_fn, uint8_t entry_flags) {
    context.exclusive_serial_in =
        (entry_flags & ORA_ENTRY_FLAG_EXCLUSIVE_SERIAL_IN) ? 1 : 0;

    // Look up the required functions from the API.
    context.ora_lookup_fn = ora_lookup_fn;
    context.log = ora_lookup_fn(ORA_ID_LOG);
    context.debug = ora_lookup_fn(ORA_ID_DEBUG_LOG);
    context.err_log = ora_lookup_fn(ORA_ID_ERR_LOG);
    ora_setup_usb_fn_t setup_usb = ora_lookup_fn(ORA_ID_SETUP_USB);
    context.get_plugin_uptime_ms = ora_lookup_fn(ORA_ID_GET_PLUGIN_UPTIME_MS);
    context.set_status_led = ora_lookup_fn(ORA_ID_SET_STATUS_LED);
    context.get_active_ram_slot = ora_lookup_fn(ORA_ID_GET_ACTIVE_RAM_SLOT);
    context.get_ram_slot_info = ora_lookup_fn(ORA_ID_GET_RAM_SLOT_INFO);
    context.read_ram_rom_slot = ora_lookup_fn(ORA_ID_READ_RAM_ROM_SLOT);
    context.reprogram_ram_rom_slot = ora_lookup_fn(ORA_ID_REPROGRAM_RAM_ROM_SLOT);
    // Can't log until we have the log functions
    DEBUG("USB plugin started");

    // Resolve the GPIO API and decide what the GPIO commands can offer.  Done
    // once, here, because none of it can change while the plugin runs - and
    // because probing it per request would put ORA lookups on the command path.
    gpio_init_caps();

    // After gpio_init_caps(), which clears the capability word.
    led_init_caps();
    if (ora_lookup_fn(ORA_ID_SET_STANDBY) != NULL) {
        context.features |= ONEROM_FEAT_STANDBY;
    }
    if ((ora_lookup_fn(ORA_ID_CHECK_FLASH_SLOT) != NULL) &&
        (ora_lookup_fn(ORA_ID_SET_ACTIVE_RAM_SLOT_EXT) != NULL) &&
        (ora_lookup_fn(ORA_ID_SET_ROM_SLOT_INDEX) != NULL)) {
        context.features |= ONEROM_FEAT_SERVE_SLOT;
    }

    // Resolved once here, with the rest of the one-time API resolution, since
    // none of it changes while the plugin runs.
    serial_ports_init();
    log_drain_init();
    log_input_init();

    // Set up USB.  tinyusb will register its own IRQ handler, using the API
    // functions we provide.
    setup_usb();

    usb_picoboot_init();
    usb_i2c_init();

    tusb_rhport_init_t dev_init = {
        .role = TUSB_ROLE_DEVICE,
        .speed = TUSB_SPEED_AUTO
    };
    tusb_init(BOARD_TUD_RHPORT, &dev_init);

    DEBUG("USB plugin setup complete");
}

// Main plugin entry point
void usb_main(
    ora_lookup_fn_t ora_lookup_fn,
    ora_plugin_type_t plugin_type,
    const ora_entry_args_t *entry_args
) {
    (void)plugin_type;

    // Initialize .ram_func, .data and .bss.  Do up-front to avoid
    // accidentally using it first
    init_data_bss();

    // Initialize USB and related functionality
    usb_init(ora_lookup_fn, entry_args->flags);
    ora_yield_fn_t yield = ora_lookup_fn(ORA_ID_YIELD);

    while (1) {
        tud_task();
        usb_picoboot_task();
        usb_i2c_task();
        usb_plugin_task();
        log_drain_task();
        log_input_task();
        serial_port_2_task();
        yield(NULL);

        // Nothing in this loop waits on anything a host test can change, so
        // without a seam the loop would never hand control back and the
        // emulation could never be advanced.  Compiles to nothing on a device.
        ORA_TEST_YIELD();
    }

    ERR("USB plugin exiting");
    return;
}

// The firmware resets the USB controller before starting the plugins.  A reset
// here would lose the firmware's previous writes to USB DPRAM.
bool rp2usb_app_reset_cb(void) {
    return false;
}

// Invoked when device is mounted
void tud_mount_cb(void) {
    LOG("USB mounted");
}

// Invoked when device is unmounted
void tud_umount_cb(void) {
    LOG("USB unmounted");
}

void tud_suspend_cb(bool remote_wakeup_en) {
    LOG("USB bus suspended, remote wakeup %s", remote_wakeup_en ? "enabled" : "disabled");
}

void tud_resume_cb(void) {
    LOG("USB bus resumed");
}

// Invoked when a control transfer is received on vendor interface
// Used to respond to MS OS 2.0 descriptor request from Windows
bool tud_vendor_control_xfer_cb(
    uint8_t rhport,
    uint8_t stage,
    tusb_control_request_t const *request
) {
    // Try PICOBOOT first
    if (app_picoboot_control_xfer_cb(rhport, stage, request)) {
        return true;
    }

    // Handle MS OS 2.0 descriptor request, for WCID on Windoows 8.1+.  Avoids
    // the need for Zadig to setup WinUSB on Windows.
    if ((request->bRequest == VENDOR_REQUEST_MICROSOFT) &&
        (request->bmRequestType_bit.type == TUSB_REQ_TYPE_VENDOR)) {
        if (stage == CONTROL_STAGE_SETUP) {
            if (request->wIndex == 7) {
                // Return MS OS 2.0 descriptor
                return tud_control_xfer(rhport, request, (void *)desc_ms_os_20, MS_OS_20_DESC_LEN);
            }

            // Unsupported wIndex
            return false;
        } else {
            // Return true for ACK and DATA stages.
            return true;
        }
    }

    return false;
}

// ---------------------------------------------------------------------------
// Interrupt glue
//
// tinyusb's RP2040 device controller driver (dcd_rp2040) calls the IRQ
// functions below.  The host test build doesn't include that driver, so the
// USB plugin tester calls usb_irq_handler() and irq_set_enabled() instead.
// irq_add_shared_handler() and irq_remove_handler() do nothing, so they are
// left out of the host test build.
// ---------------------------------------------------------------------------

// The plugin header's interrupt handler.  The USB controller and its
// interrupt are reserved for this plugin at launch so the firmware calls this
// with ORA_IRQ_USBCTRL_IRQ, and with the I2C interrupt usb_i2c_init() claims.
static void usb_irq_handler(ora_irq_t irq) {
    if (irq == ORA_IRQ_USBCTRL_IRQ) {
        dcd_int_handler(0);
    } else if ((irq == ORA_IRQ_I2C0_IRQ) || (irq == ORA_IRQ_I2C1_IRQ)) {
        usb_i2c_irq();
    }
}

// This plugin's versions of the Pico SDK IRQ functions.  tinyusb registers only
// its USB controller interrupt handler, which dcd_int_handler() calls, so
// registering and removing a handler do nothing.
#if !defined(ORA_HOST_TEST)
void irq_add_shared_handler(uint32_t num, ora_irq_handler_t handler, uint8_t order) {
    (void)num;
    (void)handler;
    (void)order;
}

void irq_remove_handler(uint32_t num, ora_irq_handler_t handler) {
    (void)num;
    (void)handler;
}
#endif // !ORA_HOST_TEST

void irq_set_enabled(uint32_t num, bool enabled) {
    ora_set_irq_enabled_fn_t set_irq_enabled = context.ora_lookup_fn(ORA_ID_SET_IRQ_ENABLED);
    if ((set_irq_enabled == NULL)
        || (set_irq_enabled((ora_irq_t)num, enabled ? 1 : 0, 0) != ORA_RESULT_OK)) {
        ERR("Can't %s interrupt %u", enabled ? "enable" : "disable", (unsigned)num);
    }
}

// ---------------------------------------------------------------------------
// The device's C library
//
// None of this belongs to a host test build.  The host has a C library of its
// own, and defining these there would take over the process's — _exit above all,
// which would turn an ordinary exit into a hang.  panic and __assert_func are the
// bare-metal ends of routines the host libraries already provide.
// ---------------------------------------------------------------------------

#if !defined(ORA_HOST_TEST)

#include <sys/stat.h>

void _exit(int status) { (void)status; while(1); }
int _close(int fd) { (void)fd; return -1; }
int _fstat(int fd, struct stat *st) { (void)fd; (void)st; return -1; }
int _isatty(int fd) { (void)fd; return 1; }
int _lseek(int fd, int offset, int whence) { (void)fd; (void)offset; (void)whence; return -1; }
int _read(int fd, char *buf, int len) { (void)fd; (void)buf; (void)len; return -1; }
int _write(int fd, char *buf, int len) { (void)fd; (void)buf; (void)len; return -1; }
int _sbrk(int incr) { (void)incr; return -1; }
int _kill(int pid, int sig) { (void)pid; (void)sig; return -1; }
int _getpid(void) { return 1; }

#include <stdint.h>
#include <stdarg.h>

// panic - called by dcd_rp2040 on unrecoverable error
void panic(const char *fmt, ...) {
    (void)fmt;
    while (1);
}

void __assert_func(const char *file, int line, const char *func, const char *expr) {
    ERR("Assertion failed: %s, at %s:%d in function %s", expr, file, line, func);
    while (1);
}

#endif // !ORA_HOST_TEST
