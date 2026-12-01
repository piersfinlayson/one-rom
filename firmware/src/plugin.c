// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

// Implement's One ROM Fire's plugin API 

#include "include.h"

#include "plugin.h"
#include "piodma/piodma.h"
#include <stdio.h>

STATIC_ASSERT(ORA_PLUGIN_MAGIC == PLUGIN_MAGIC, "plugin magic");

#define PLUGIN_ERR(...) do { if (log) { ERR(__VA_ARGS__); } } while (0)

// A firmware version as one number, so versions compare in order.
static inline uint64_t fw_version(uint16_t major, uint16_t minor, uint16_t patch) {
    return ((uint64_t)major << 32) | ((uint64_t)minor << 16) | patch;
}

// Whether `header` requires firmware before major.minor.patch.
static uint8_t plugin_predates(
    const ora_plugin_header_t *header,
    uint16_t major,
    uint16_t minor,
    uint16_t patch
) {
    uint64_t required = fw_version(header->min_fw_major_version,
        header->min_fw_minor_version, header->min_fw_patch_version);
    return required < fw_version(major, minor, patch);
}

static uint8_t plugin_sets_log_channels(const ora_plugin_header_t *header) {
    return (header->channel_2_size != 0u) || (header->channel_3_size != 0u);
}

static uint8_t plugin_valid(
    const onerom_rom_slot_t *slot,
    const ora_plugin_type_t expected_type,
    uint8_t index,
    uint8_t log
) {
    // The header is read from the slot, so the slot must lie within the flash
    // first.
    if (!rom_slot_in_flash(slot)) {
        PLUGIN_ERR("ORA slot outside flash");
        return 0;
    }

    const ora_plugin_header_t *header = (const ora_plugin_header_t *)(uintptr_t)(slot->data);
    if (header->magic != ORA_PLUGIN_MAGIC) {
        PLUGIN_ERR("ORA badmagic 0x%08lx", (unsigned long)header->magic);
        return 0;
    }
    if (header->api_version != ORA_PLUGIN_VERSION_1) {
        PLUGIN_ERR("ORA version 0x%08lx", (unsigned long)header->api_version);
        return 0;
    }
    if (header->plugin_type != expected_type) {
        PLUGIN_ERR("ORA type %d, expected %d", header->plugin_type, expected_type);
        return 0;
    }

    STATIC_ASSERT(USER_PLUGIN_OFFSET == SYSTEM_PLUGIN_OFFSET + SYSTEM_PLUGIN_SIZE,
        "The user plugin region must follow the system plugin region");
    STATIC_ASSERT(USER_PLUGIN_SIZE == SYSTEM_PLUGIN_SIZE,
        "The plugin regions must be the same size");
    uint32_t expected_launch_region = FLASH_CS0_BASE_ADDR + SYSTEM_PLUGIN_OFFSET
        + (index * SYSTEM_PLUGIN_SIZE);
    uint32_t entry_addr = (uint32_t)(uintptr_t)header->entry;
    if ((entry_addr & ~expected_launch_region) >= SYSTEM_PLUGIN_SIZE) {
        PLUGIN_ERR("ORA 0x%08lx vs ep 0x%08lx", (unsigned long)entry_addr,
        (unsigned long)expected_launch_region);
        return 0;
    }

    uint16_t min_fw_major = header->min_fw_major_version;
    uint16_t min_fw_minor = header->min_fw_minor_version;
    uint16_t min_fw_patch = header->min_fw_patch_version;
    if (min_fw_major > INFO->major_version ||
        (min_fw_major == INFO->major_version && min_fw_minor > INFO->minor_version) ||
        (min_fw_major == INFO->major_version && min_fw_minor == INFO->minor_version && min_fw_patch > INFO->patch_version)) {
        PLUGIN_ERR("ORA reqd v%d.%d.%d vs v%d.%d.%d",
            min_fw_major, min_fw_minor, min_fw_patch,
            INFO->major_version, INFO->minor_version, INFO->patch_version);
        return 0;
    }

    if (header->usb_controller_dpram_size > USB_CONTROLLER_DPRAM_MAX) {
        PLUGIN_ERR("ORA USB controller DPRAM 0x%x above 0x%x",
            header->usb_controller_dpram_size, USB_CONTROLLER_DPRAM_MAX);
        return 0;
    }

    if (header->channel_2_size > LOG_CHANNEL_2_MAX_SIZE) {
        PLUGIN_ERR("ORA channel 2 size 0x%x above 0x%x",
            header->channel_2_size, LOG_CHANNEL_2_MAX_SIZE);
        return 0;
    }
    if (header->channel_3_size > LOG_CHANNEL_3_MAX_SIZE) {
        PLUGIN_ERR("ORA channel 3 size 0x%x above 0x%x",
            header->channel_3_size, LOG_CHANNEL_3_MAX_SIZE);
        return 0;
    }
    if (plugin_sets_log_channels(header) && plugin_predates(header, 0, 8, 1)) {
        PLUGIN_ERR("ORA log channels require firmware 0.8.1");
        return 0;
    }

    return 1;
}

uint8_t check_plugin_valid(
    const onerom_rom_slot_t *slot,
    const ora_plugin_type_t expected_type,
    uint8_t index
) {
    return plugin_valid(slot, expected_type, index, 1);
}

// Returns the header of the system plugin (index 0) or user plugin (index 1),
// or NULL if its ROM slot doesn't contain a valid plugin of that type.
static const ora_plugin_header_t *plugin_header(uint8_t index) {
    STATIC_ASSERT((ROM_SLOT_TYPE_PLUGIN_SYSTEM == 0) && (ORA_PLUGIN_TYPE_SYSTEM == 0),
        "The system plugin's slot type and plugin type must be its index");
    STATIC_ASSERT((ROM_SLOT_TYPE_PLUGIN_USER == 1) && (ORA_PLUGIN_TYPE_USER == 1),
        "The user plugin's slot type and plugin type must be its index");

    if (METADATA->rom_slot_count <= index) {
        return NULL;
    }
    const onerom_rom_slot_t *slot = &METADATA->rom_slots[index];
    if ((slot->slot_type != index) ||
        !plugin_valid(slot, (ora_plugin_type_t)index, index, 0)) {
        return NULL;
    }
    return (const ora_plugin_header_t *)(uintptr_t)slot->data;
}

const ora_plugin_header_t *system_plugin_to_start(void) {
    return plugin_header(0);
}

// Only one plugin can reserve USB controller DPRAM, and the system plugin's
// reservation is prioritised.
static uint8_t usb_controller_dpram_clash(
    const ora_plugin_header_t *system,
    const ora_plugin_header_t *user
) {
    return (system->usb_controller_dpram_size != 0u)
        && (user->usb_controller_dpram_size != 0u);
}

// A system plugin requiring firmware before 0.8.1 leaves the pool empty, so the
// user plugin's log channels can't be allocated.  See usb_dpram_pool_init().
static uint8_t log_channels_unavailable(
    const ora_plugin_header_t *system,
    const ora_plugin_header_t *user
) {
    return plugin_sets_log_channels(user)
        && plugin_predates(system, 0, 8, 1);
}

const ora_plugin_header_t *user_plugin_to_start(void) {
    const ora_plugin_header_t *system = system_plugin_to_start();
    if (system == NULL) {
        return NULL;
    }
    const ora_plugin_header_t *user = plugin_header(1);
    if ((user != NULL) && (usb_controller_dpram_clash(system, user)
                           || log_channels_unavailable(system, user))) {
        return NULL;
    }
    return user;
}

// Returns the flags to pass to the plugins in ora_entry_args_t.
uint8_t plugin_entry_flags(void) {
    const ora_plugin_header_t *system = system_plugin_to_start();
    const ora_plugin_header_t *user = user_plugin_to_start();
    uint8_t properties1 = 0;
    if (system != NULL) {
        properties1 |= system->properties1;
    }
    if (user != NULL) {
        properties1 |= user->properties1;
    }

    return (properties1 & ORA_PROPERTY1_EXCLUSIVE_SERIAL_IN)
        ? ORA_ENTRY_FLAG_EXCLUSIVE_SERIAL_IN : 0;
}

static uint8_t in_plugin_region(uint8_t index, uint32_t addr) {
    onerom_flash_size_t cs0;
    onerom_flash_size_t cs1;
    otp_flash_sizes(&cs0, &cs1);

    uint32_t region = FLASH_CS0_BASE_ADDR + SYSTEM_PLUGIN_OFFSET
        + (index * SYSTEM_PLUGIN_SIZE);
    return ((addr - region) < SYSTEM_PLUGIN_SIZE)
        && ((addr - FLASH_CS0_BASE_ADDR) < flash_size_bytes(cs0));
}

#if REAL_HARDWARE
static uint8_t flash_read_byte(uint32_t addr) {
    return *(volatile const uint8_t *)(uintptr_t)addr;
}
#else // !REAL_HARDWARE
static uint8_t flash_read_byte(uint32_t addr) {
    return stub_flash_read8(addr);
}
#endif // REAL_HARDWARE

// Returns 1 and sets slot_out if `header`'s boot slot byte holds a ROM slot.
static uint8_t header_boot_slot(
    const ora_plugin_header_t *header,
    uint8_t index,
    uint8_t num_plugins,
    uint8_t *slot_out
) {
    if ((header == NULL) || !(header->overrides1 & ORA_OVERRIDE1_BOOT_SLOT)) {
        return 0;
    }

    uint32_t addr = header->boot_slot_addr;
    if (!in_plugin_region(index, addr)) {
        ERR("%s plugin boot slot address 0x%08lx outside its region",
            plugin_names[index], (unsigned long)addr);
        return 0;
    }

    uint8_t slot = flash_read_byte(addr);
    if (slot >= (METADATA->rom_slot_count - num_plugins)) {
        LOG("%s plugin boot slot %d not a ROM slot", plugin_names[index], slot);
        return 0;
    }

    LOG("%s plugin boot slot %d", plugin_names[index], slot);
    *slot_out = slot;
    return 1;
}

// Returns 1 and sets slot_out if a plugin header selects a ROM slot.
uint8_t plugin_boot_slot(uint8_t num_plugins, uint8_t *slot_out) {
    const ora_plugin_header_t *headers[] = {
        system_plugin_to_start(),
        user_plugin_to_start(),
    };

    for (uint8_t ii = 0; ii < 2; ii++) {
        if (header_boot_slot(headers[ii], ii, num_plugins, slot_out)) {
            return 1;
        }
    }

    for (uint8_t ii = 0; ii < 2; ii++) {
        if ((headers[ii] != NULL) &&
            (headers[ii]->overrides1 & ORA_OVERRIDE1_IGNORE_IMAGE_SELECT)) {
            LOG("%s plugin overrides image select", plugin_names[ii]);
            *slot_out = 0;
            return 1;
        }
    }

    return 0;
}

uint8_t initial_plugin_parse(uint8_t *disable_vbus_det, uint8_t *num_plugins) {
    uint8_t plugins = 0;
    *disable_vbus_det = 0;
    *num_plugins = 0;

    if (METADATA->rom_slot_count == 0) {
        DEBUG("No ROM sets defined, skipping plugin parsing");
        return plugins;
    } else {
        const onerom_rom_slot_t *set = &METADATA->rom_slots[0];
        if (set->slot_type == ROM_SLOT_TYPE_PLUGIN_SYSTEM) {
            if (check_plugin_valid(set, ORA_PLUGIN_TYPE_SYSTEM, 0)) {
                const ora_plugin_header_t *header = system_plugin_to_start();
                if ((header != NULL) &&
                    (header->overrides1 & ORA_OVERRIDE1_DISABLE_VBUS_DETECT)) {
                    *disable_vbus_det = 1;
                }
                LOG("Valid system plugin, disable_vbus_det=%d", *disable_vbus_det);
            }

            // Have system plugin (1)
            plugins |= 1;
        } else {
            DEBUG("ROM is not a plugin, skipping plugin parsing");
        }
    }

    if (METADATA->rom_slot_count > 1) {
        const onerom_rom_slot_t *other_set = &METADATA->rom_slots[1];
        if (other_set->slot_type == ROM_SLOT_TYPE_PLUGIN_USER) {
            if (plugins & 0x01) {
                // Have user plugin (2) so check it
                if (check_plugin_valid(other_set, ORA_PLUGIN_TYPE_USER, 1)) {
                    const ora_plugin_header_t *header = user_plugin_to_start();
                    if ((header != NULL) &&
                        (header->overrides1 & ORA_OVERRIDE1_DISABLE_VBUS_DETECT)) {
                        *disable_vbus_det = 1;
                    }
                    LOG("Valid user plugin, disable_vbus_det=%d", *disable_vbus_det);
                }
                DEBUG("User plugin");
                plugins |= 2;
            } else {
                ERR("Ignoring user plugin without system plugin");
            }
        }
    }


    for (int ii = 0; ii < 2; ii++) {
        if (plugins & (1 << ii)) {
            (*num_plugins)++;
        }
    }


    return plugins;
}

// ---------------------------------------------------------------------------
// Reboot
// ---------------------------------------------------------------------------

ora_result_t ora_reboot(const ora_reboot_request_t *req) {
    if (req == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }

    if (req->size < REBOOT_REQUEST_MIN_SIZE) {
        return ORA_RESULT_INVALID_SIZE;
    }

    if ((req->reserved[0] != 0u) || (req->reserved[1] != 0u)) {
        return ORA_RESULT_INVALID_ARG;
    }

    if (req->mode > ORA_REBOOT_MODE_BOOTLOADER) {
        return ORA_RESULT_NOT_SUPPORTED;
    }

    if (req->delay_ms > REBOOT_MAX_DELAY_MS) {
        return ORA_RESULT_INVALID_ARG;
    }

    uint32_t delay_ms = req->delay_ms;
    if (delay_ms == 0) {
        delay_ms = REBOOT_MIN_DELAY_MS;
    }
    if (!rom_reboot(req->mode == ORA_REBOOT_MODE_BOOTLOADER, delay_ms)) {
        return ORA_RESULT_ERROR;
    }
    return ORA_RESULT_OK;
}

void ora_reboot_bootsel(void) {
    const ora_reboot_request_t req = {
        .size = sizeof(req),
        .mode = ORA_REBOOT_MODE_BOOTLOADER,
        .delay_ms = 10,
    };
    (void)ora_reboot(&req);

#if !defined(TEST_BUILD)
    // Do not return
    while (1);
#endif // !TEST_BUILD
}

void *ora_alloc(size_t size) {
    (void)size;
    return NULL;
}

// ---------------------------------------------------------------------------
// Memory pool
// ---------------------------------------------------------------------------

// The pool is the USB DPRAM above the USB controller's reservation and below
// One ROM's log when the log is in USB DPRAM.  RUNTIME->usb_dpram_pool_offset is
// the offset of its next free byte.

// Both plugins allocate from the pool, so a spinlock guards it across cores.
// See ora_log_lock() for why interrupts are masked while it is held.
#if defined(TEST_BUILD)
static uint32_t mem_pool_lock(void) { return 0u; }
static void mem_pool_unlock(uint32_t primask) { (void)primask; }
#else
static uint32_t mem_pool_lock(void) {
    uint32_t primask;

    __asm volatile ("mrs %0, primask \n\t"
                    "cpsid i"
                    : "=r" (primask) :: "memory");

    while (SIO_SPINLOCK(SPINLOCK_MEM_POOL) == 0u)
        ;
    __asm volatile ("dmb" ::: "memory");

    return primask;
}

static void mem_pool_unlock(uint32_t primask) {
    __asm volatile ("dmb" ::: "memory");
    SIO_SPINLOCK(SPINLOCK_MEM_POOL) = 0u;
    __asm volatile ("msr primask, %0" :: "r" (primask) : "memory");
}
#endif // TEST_BUILD

// A plugin requiring firmware before 0.8.1 can't reserve USB controller DPRAM
// but may use it.  The 0.8.0 USB plugin zeroes all of USB DPRAM at start.
static uint8_t plugin_predates_usb_controller_dpram(const ora_plugin_header_t *header) {
    return plugin_predates(header, 0, 8, 1);
}

static void usb_dpram_pool_init(void) {
    const ora_plugin_header_t *system = system_plugin_to_start();
    const ora_plugin_header_t *user = user_plugin_to_start();

    if ((system != NULL) && plugin_predates_usb_controller_dpram(system)) {
        RUNTIME->usb_dpram_pool_offset = USB_DPRAM_SIZE;
        return;
    }

    // usb_controller_dpram_clash() leaves at most one reservation.
    uint32_t reserved = 0u;
    if (system != NULL) {
        reserved = system->usb_controller_dpram_size;
    }
    if ((user != NULL) && (user->usb_controller_dpram_size != 0u)) {
        reserved = user->usb_controller_dpram_size;
    }
    RUNTIME->usb_dpram_pool_offset = (uint16_t)((reserved + 3u) & ~3u);
}

static uint32_t usb_dpram_pool_end(void) {
    if (RUNTIME->firmware_flags & FIRMWARE_FLAG_LOG_IN_UP1) {
        return USB_DPRAM_LOG_ADDR - USB_DPRAM_BASE_ADDR;
    }
    return USB_DPRAM_SIZE;
}

// Returns 1 and sets addr_out to the allocation's address, or 0 if the pool
// doesn't have `bytes` free.
static uint8_t usb_dpram_pool_alloc(uint32_t bytes, uint32_t *addr_out) {
    uint32_t primask = mem_pool_lock();
    uint32_t start = RUNTIME->usb_dpram_pool_offset;
    uint32_t end = usb_dpram_pool_end();
    if ((start > end) || (bytes > (end - start))) {
        mem_pool_unlock(primask);
        return 0;
    }
    RUNTIME->usb_dpram_pool_offset = (uint16_t)((start + bytes + 3u) & ~3u);
    mem_pool_unlock(primask);

    *addr_out = USB_DPRAM_BASE_ADDR + start;
    return 1;
}

// Log channels 2 and 3 are allocated from the pool before either plugin
// starts, so both always fit unless a system plugin requiring firmware before
// 0.8.1 leaves the pool empty.
STATIC_ASSERT(LOG_CHANNEL_2_MAX_SIZE + LOG_CHANNEL_3_MAX_SIZE
    <= USB_DPRAM_SIZE - USB_CONTROLLER_DPRAM_MAX - USB_DPRAM_LOG_SIZE,
    "Log channels 2 and 3 must fit the smallest pool");

#if REAL_HARDWARE
static char *usb_dpram_ptr(uint32_t addr) {
    return (char *)(uintptr_t)addr;
}
#else // !REAL_HARDWARE
static char *usb_dpram_ptr(uint32_t addr) {
    return stub_usb_dpram() + (addr - USB_DPRAM_BASE_ADDR);
}
#endif // REAL_HARDWARE

// The larger of the two plugins' sizes for log channel 2 or 3.
static uint16_t log_channel_size(uint8_t channel) {
    const ora_plugin_header_t *headers[] = {
        system_plugin_to_start(), user_plugin_to_start(),
    };
    uint16_t size = 0u;
    for (unsigned ii = 0; ii < (sizeof(headers) / sizeof(headers[0])); ii++) {
        if (headers[ii] == NULL) {
            continue;
        }
        uint16_t wanted = (channel == ORA_LOG_CHANNEL_2)
            ? headers[ii]->channel_2_size : headers[ii]->channel_3_size;
        if (wanted > size) {
            size = wanted;
        }
    }
    return size;
}

static void launch_log_channels(void) {
    for (uint8_t channel = ORA_LOG_CHANNEL_2; channel <= ORA_LOG_CHANNEL_3; channel++) {
        uint16_t size = log_channel_size(channel);
        uint32_t addr;
        char *buffer = NULL;
        if ((size != 0u) && usb_dpram_pool_alloc(size, &addr)) {
            buffer = usb_dpram_ptr(addr);
        }
        onerom_rtt_set_buffer(channel, buffer, size);
    }
}

ora_result_t ora_alloc_mem(const ora_alloc_request_t *req, uint32_t *addr_out) {
    if ((req == NULL) || (addr_out == NULL)) {
        return ORA_RESULT_INVALID_ARG;
    }
    if (req->size < ALLOC_REQUEST_MIN_SIZE) {
        return ORA_RESULT_INVALID_SIZE;
    }
    if ((req->reserved[0] != 0u) || (req->bytes == 0u)) {
        return ORA_RESULT_INVALID_ARG;
    }

    const uint32_t limitations = ORA_MEM_ACCEPT_ALIGNED_ONLY
        | ORA_MEM_ACCEPT_NO_EXEC | ORA_MEM_ACCEPT_SLOWER;
    if (((req->accept & limitations) != limitations)
        || (req->max_access_cycles < USB_DPRAM_ACCESS_CYCLES)) {
        return ORA_RESULT_INSUFFICIENT_FREE_MEM;
    }

    if (!usb_dpram_pool_alloc(req->bytes, addr_out)) {
        return ORA_RESULT_INSUFFICIENT_FREE_MEM;
    }
    return ORA_RESULT_OK;
}

void ora_log(const char* msg, ...) {
#if defined(PLUGIN_LOGGING)
#if !defined(TEST_BUILD)
    va_list args;
    va_start(args, msg);
    do_log_v(msg, &args);
    va_end(args);
#else // TEST_BUILD
    va_list args;
    va_start(args, msg);
    stub_log_v(msg, args);
    va_end(args);
#endif // !TEST_BUILD
#else
    (void)msg;
#endif // PLUGIN_LOGGING
}

// Not gated on PLUGIN_LOGGING.  A plugin's errors are worth the wrapper this
// costs, and the formatter it calls is in the build regardless.
void ora_err_log(const char* msg, ...) {
#if !defined(TEST_BUILD)
    do_err_log_prefix();
    va_list args;
    va_start(args, msg);
    do_log_v(msg, &args);
    va_end(args);
#else // TEST_BUILD
    va_list args;
    va_start(args, msg);
    stub_log_prefix_v("ERROR: ", msg, args);
    va_end(args);
#endif // !TEST_BUILD
}

void ora_debug_log(const char* msg, ...) {
#if defined(PLUGIN_LOGGING) && defined(DEBUG_LOGGING)
#if !defined(TEST_BUILD)
    do_debug_log_prefix();
    va_list args;
    va_start(args, msg);
    do_log_v(msg, &args);
    va_end(args);
#else // TEST_BUILD
    va_list args;
    va_start(args, msg);
    stub_log_prefix_v("DEBUG:", msg, args);
    va_end(args);
#endif // !TEST_BUILD
#else
    (void)msg;
#endif // PLUGIN_LOGGING && DEBUG_LOGGING
}

size_t plugin_get_free_mem(void) {
    return 0;
}

void ora_set_status_led(uint8_t on) {
    ora_led_request_t req = {0};

    // The engine owns both LEDs, so this goes through it rather than driving
    // the pin here.  Otherwise the engine's idea of what the status LED is
    // doing and the pin's actual level part company the moment a plugin calls
    // this during a beacon.
    req.size = sizeof(req);
    req.led  = ORA_LED_STATUS;
    req.mode = on ? ORA_LED_MODE_ON : ORA_LED_MODE_OFF;

    if (pio_led_set(&req) != ORA_RESULT_OK) {
        // This board has no status LED pin.  status_led_enabled is the live
        // state and plugin coordination channel (see ora_set_status_led_fn_t
        // in api.h), so it is recorded whether or not there is a pin to drive.
        RUNTIME->status_led_enabled = on ? 1 : 0;
    }
}

void ora_setup_usb(void) {
#if !defined(TEST_BUILD)
    setup_usb_pll();
    setup_usb_controller();
#else // TEST_BUILD
    LOG("ORA setup USB");
#endif // !TEST_BUILD
}

void ora_setup_adc(void) {
#if !defined(TEST_BUILD)
    setup_usb_pll();
    setup_adc();
#else // TEST_BUILD
    LOG("ORA setup ADC");
#endif // !TEST_BUILD
}

void ora_enable_irq(ora_irq_t irq, uint8_t enable) {
#if !defined(TEST_BUILD)
    if (enable) {
        if (irq < 32) {
            NVIC_ISER0 = (1u << irq);
        } else {
            NVIC_ISER1 = (1u << (irq - 32));
        }
    } else {
        if (irq < 32) {
            NVIC_ICER0 = (1u << irq);
        } else {
            NVIC_ICER1 = (1u << (irq - 32));
        }
    }
#else // TEST_BUILD
    LOG("ORA enable IRQ %d %d", irq, enable);
#endif // !TEST_BUILD
}

void ora_register_irq(ora_irq_t irq, ora_irq_handler_t handler) {
#if !defined(TEST_BUILD)
    switch (irq) {
        case ORA_IRQ_TIMER0_IRQ_0:
            RUNTIME->timer0_irq_0_handler = handler;
            if (handler == NULL) {
                ora_enable_irq(ORA_IRQ_TIMER0_IRQ_0, 0);
            }
            break;
        case ORA_IRQ_USBCTRL_IRQ:
            RUNTIME->usbctrl_irq_handler = handler;
            if (handler == NULL) {
                ora_enable_irq(ORA_IRQ_USBCTRL_IRQ, 0);
            }
            break;
        default:
            ERR("Invalid IRQ number for registration: %d", irq);
            break;
    }
#else // TEST_BUILD
    LOG("ORA register IRQ %d %p", irq, handler);
#endif // !TEST_BUILD
}

// Each plugin type has its own context slot, and ORA_GET_PLUGIN_CONTEXT_SYSTEM
// and ORA_GET_PLUGIN_CONTEXT_USER are the addresses of those two slots, so a
// context stored here must land in the one the matching macro reads.
//
// Only the system and user plugins have a slot.  A type without one stores
// nothing and reads back NULL, rather than sharing another type's.
void ora_set_plugin_context(ora_plugin_type_t plugin, void *context) {
    switch (plugin) {
        case ORA_PLUGIN_TYPE_SYSTEM:
            RUNTIME->system_plugin_context = context;
            break;
        case ORA_PLUGIN_TYPE_USER:
            RUNTIME->user_plugin_context = context;
            break;
        default:
            break;
    }
}

void *ora_get_plugin_context(ora_plugin_type_t plugin) {
    switch (plugin) {
        case ORA_PLUGIN_TYPE_SYSTEM:
            return RUNTIME->system_plugin_context;
        case ORA_PLUGIN_TYPE_USER:
            return RUNTIME->user_plugin_context;
        default:
            return NULL;
    }
}

uint32_t ora_get_sysclk_mhz(void) {
    uint16_t sysclk_mhz = RUNTIME->sysclk_mhz;
    return (uint32_t)sysclk_mhz;
}

uint32_t ora_get_clkref_mhz(void) {
    // The clkref frequency is fixed at 12 MHz on Fire, so we can just return
    // that here.
#define CLKREF_MHZ 12
    uint32_t clk_ref_div = (CLOCK_REF_DIV >> 16) & 0xFF;
    clk_ref_div = clk_ref_div ? clk_ref_div : 1;
    return (CLKREF_MHZ / clk_ref_div);
}

// The two halves of the raw microsecond counter.  Split out so that the
// assembly below is one piece of code in both builds: on a device these read
// the registers, and under a test build they draw from a scripted sequence,
// which is what lets a test drive a high-half change a device only produces
// once every 71 minutes.
#if !defined(TEST_BUILD)
static inline uint32_t timer_raw_hi(void) {
    return TIMER0_TIMERAWH;
}

static inline uint32_t timer_raw_lo(void) {
    return TIMER0_TIMERAWL;
}
#else // TEST_BUILD
static inline uint32_t timer_raw_hi(void) {
    return stub_timer_raw_hi();
}

static inline uint32_t timer_raw_lo(void) {
    return stub_timer_raw_lo();
}
#endif // !TEST_BUILD

// Assemble a consistent 64-bit microsecond count from the two halves.
//
// TIMERAWH/TIMERAWL, not the TIMELR/TIMEHR pair: reading TIMELR latches the
// high half, and that latch is one piece of peripheral state shared by both
// cores, so two plugins reading the time would hand each other the wrong high
// half.  The raw registers have no read side effects, at the cost of the
// reader assembling a consistent pair itself.
//
// Read the high half either side of the low one and retry while it moved.  On
// exit the low half was read between two reads of an unchanged high half, so
// the pair belongs to a single instant.
uint64_t onerom_timer_us64(void) {
    uint32_t hi = timer_raw_hi();
    uint32_t lo = timer_raw_lo();
    uint32_t hi_again = timer_raw_hi();
    while (hi_again != hi) {
        hi = hi_again;
        lo = timer_raw_lo();
        hi_again = timer_raw_hi();
    }
    return ((uint64_t)hi << 32) | lo;
}

// Milliseconds since the timer started, wrapping at 49.7 days.
//
// The whole 64-bit microsecond count is divided, which is what puts the wrap
// there.  Dividing a 32-bit microsecond read instead would wrap every 71
// minutes.
//
// Written out in 32-bit pieces rather than as a plain 64-bit divide, because
// this core has no 64-bit divide instruction and one written that way costs a
// call to __udivmoddi4 - 822 bytes of flash, and 48 bytes of stack across the
// helper and its wrapper.  This is called from the LED engine's frame
// interrupt, so that stack is charged on top of whatever the interrupt
// preempted, out of a plugin stack measured in hundreds of bytes.  Each divide
// below is 32-bit, which the core does in hardware.
//
// It rests on 2^32 = 1000 * 4294967 + 296.  Writing the count as hi * 2^32 + lo
// and substituting, the quotient is
//
//     (hi / 1000) * 2^32  +  (hi % 1000) * 4294967
//                         +  lo / 1000
//                         +  ((hi % 1000) * 296 + lo % 1000) / 1000
//
// The first term is a multiple of 2^32, so it contributes nothing to a uint32_t
// and is left out.  That is the same truncation the 49.7 day wrap already is,
// not a second one.  The largest intermediate is 999 * 296 + 999 = 296703, so
// nothing here overflows 32 bits.
uint32_t ora_get_plugin_uptime_ms(void) {
    uint64_t us = onerom_timer_us64();
    uint32_t hi = (uint32_t)(us >> 32);
    uint32_t lo = (uint32_t)us;
    uint32_t r  = hi % 1000u;

    return (r * 4294967u) + (lo / 1000u) + (((r * 296u) + (lo % 1000u)) / 1000u);
}

uint32_t ora_get_chip_size_from_type(uint32_t chip_type) {
    if (chip_type < NUM_CHIP_TYPES) {
        return onerom_chip_type_sizes[chip_type];
    }
    return 0u;
}

uint8_t ora_is_pin_output(uint8_t pin) {
#if !defined(TEST_BUILD)
    if (pin < MAX_GPIOS) {
        return GPIO_IS_OUTPUT(pin);
    }
    return 0xFF;
#else // TEST_BUILD
    LOG("ORA is pin output %d", pin);
    return 0xFF;
#endif // !TEST_BUILD
}

SIZE_OPTIMISED
uint8_t ora_get_data_pin_nums(uint8_t *data_pins_out, uint8_t num_pins) {
    uint8_t got_pins = 0;

    // pin_map->data[] holds absolute GPIO numbers, which is what a plugin
    // wants - pio_map_data_to_phys subtracts the data base from the same array
    // to get a bit position.
    const onerom_rom_pin_map_t *pin_map = CURRENT_SLOT->roms[0]->pin_map;
    uint8_t num_data_pins;
    if (BIT_MODE == BIT_MODE_16) {
        num_data_pins = 16;
    } else {
        num_data_pins = 8;
    }

    // Retrieve the data pins
    for (uint8_t ii = 0; (ii < num_data_pins) && (got_pins < num_pins); ii++) {
        data_pins_out[got_pins] = pin_map->data[ii];
        got_pins++;
    }

    return got_pins;
}

ora_result_t ora_setup_address_monitor(
    volatile uint32_t *ring_buf,
    uint8_t ring_entries_log2,
    ora_monitor_mode_t mode,
    uint8_t data_size,
    const ora_address_monitor_options_t *options
) {
    return pio_setup_address_monitor(ring_buf, ring_entries_log2, mode, data_size, options);
}

ora_result_t ora_led_set(const ora_led_request_t *req) {
    return pio_led_set(req);
}

ora_result_t ora_led_get(uint8_t led, ora_led_state_t *state_out) {
    return pio_led_get(led, state_out);
}

uint32_t ora_map_addr_to_phys(uint32_t logical_addr) {
    return pio_map_addr_to_phys(CURRENT_SLOT, logical_addr);
}

uint8_t ora_map_data_to_phys(uint8_t logical_data) {
    return pio_map_data_to_phys(CURRENT_SLOT, logical_data);
}

ora_result_t ora_demangle_addr(
    uint32_t physical_addr,
    uint32_t *logical_addr_out,
    uint8_t check_control_pins
) {
    return pio_demangle_addr(CURRENT_SLOT, physical_addr, logical_addr_out, check_control_pins);
}

ora_result_t ora_demangle_observed_addr(
    uint32_t physical_addr,
    uint32_t *observed_addr_out,
    uint8_t check_control_pins
) {
    return pio_demangle_observed_addr(CURRENT_SLOT, physical_addr, observed_addr_out, check_control_pins);
}

ora_result_t ora_get_unobserved_addr_bits(uint8_t *bits_out) {
    return pio_get_unobserved_addr_bits(CURRENT_SLOT, bits_out);
}

ora_result_t ora_init_knock(
    const uint32_t *knock_seq,
    uint8_t knock_len,
    uint8_t knock_bits,
    uint8_t data_size,
    ora_knock_t *knock
) {
    return pio_init_knock(knock_seq, knock_len, knock_bits, data_size, knock);
}

ora_result_t ora_wait_for_knock(
    const ora_knock_t *knock,
    volatile uint32_t *ring_buf,
    uint8_t ring_entries_log2,
    uint32_t flags,
    uint32_t *payload_out,
    uint8_t payload_len,
    volatile uint32_t *start_pos,
    volatile uint32_t **next_read_out
) {
    return pio_wait_for_knock(
        knock,
        ring_buf,
        ring_entries_log2,
        flags, 
        payload_out,
        payload_len,
        start_pos,
        next_read_out
    );
}

ora_result_t ora_reprogram_ram_rom_slot(
    uint8_t slot,
    uint32_t offset,
    const uint8_t *data,
    uint32_t len,
    uint8_t allow_active
) {
    return pio_reprogram_ram_rom_slot(slot, offset, data, len, allow_active);
}

ora_result_t ora_start_address_monitor(void) {
    return pio_start_address_monitor();
}

volatile uint32_t * volatile *ora_get_address_monitor_ring_write_pos(void) {
    return pio_get_address_monitor_ring_write_pos();
}

// The region the RAM slots are carved out of, from the linker script.
extern uint32_t _ram_rom_image_start[];
extern uint32_t _ram_rom_image_end[];

// Bytes available for RAM slots.
static uint32_t ram_rom_image_size(void) {
#if defined(TEST_BUILD)
    // The native test build has no linker script; its stub reserves the same
    // region as a fixed-size object.
    return RAM_ROM_TABLE_SIZE;
#else
    return (uint32_t)((uintptr_t)_ram_rom_image_end
                      - (uintptr_t)_ram_rom_image_start);
#endif
}

uint8_t ora_get_ram_slot_count(void) {
    uint32_t region_size = pio_get_rom_region_size();
    if (region_size == 0u) {
        return 1u;
    }

    // As many as the region holds.  Previously this was a table keyed on the
    // ROM size, capped at 7 so that a slot would be at least 64KB; but a slot
    // has to be exactly one ROM region — that is what makes it servable — so
    // the cap only ever threw away slots that a small ROM would have had.
    uint32_t count = ram_rom_image_size() / region_size;
    if (count < 1u) {
        return 1u;
    }
    if (count > ORA_MAX_RAM_SLOTS) {
        count = ORA_MAX_RAM_SLOTS;
    }
    return (uint8_t)count;
}

SIZE_OPTIMISED
ora_result_t ora_get_ram_slot_info(
    uint8_t   ram_slot,
    uint32_t *addr_out,
    uint32_t *size_out,
    uint32_t *rom_type_out
) {
    if (ram_slot >= ora_get_ram_slot_count()) {
        return ORA_RESULT_INVALID_SLOT;
    }

    uint32_t region_size = pio_get_rom_region_size();

    if (addr_out != NULL) {
        *addr_out = SRAM_BASE + (ram_slot * region_size);
    }
    if (size_out != NULL) {
        *size_out = region_size;
    }
    if (rom_type_out != NULL) {
        *rom_type_out = CURRENT_SLOT->roms[0]->rbcp_rom_type;
    }

    return ORA_RESULT_OK;
}

SIZE_OPTIMISED
ora_result_t ora_get_active_ram_slot(uint8_t *ram_slot_out) {
    if (ram_slot_out == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }

    uint32_t rom_table_addr = (uint32_t)(uintptr_t)RUNTIME->rom_table;

    if (rom_table_addr == 0 || rom_table_addr == 0xFFFFFFFF) {
        return ORA_RESULT_NO_SLOT_ACTIVE;
    }

    uint32_t region_size = pio_get_rom_region_size();
    uint32_t sram_limit = SRAM_BASE + (region_size * ora_get_ram_slot_count());

    if (rom_table_addr < SRAM_BASE || rom_table_addr >= sram_limit) {
        return ORA_RESULT_INTERNAL_ERROR;
    }

    if ((rom_table_addr - SRAM_BASE) % region_size != 0) {
        return ORA_RESULT_INTERNAL_ERROR;
    }

    *ram_slot_out = (uint8_t)((rom_table_addr - SRAM_BASE) / region_size);

    return ORA_RESULT_OK;
}

ora_result_t ora_set_active_ram_slot(uint8_t ram_slot) {
    uint32_t addr, size;
    ora_result_t result = ora_get_ram_slot_info(ram_slot, &addr, &size, NULL);
    if (result != ORA_RESULT_OK) {
        return result;
    }

    result = pio_switch_rom_region(addr);
    if (result == ORA_RESULT_OK) {
        RUNTIME->current_ram_slot = ram_slot;
    }
    return result;
}

static uint8_t is_plugin_type(const onerom_rom_slot_t *slot) {
    return (slot->slot_type == ROM_SLOT_TYPE_PLUGIN_SYSTEM ||
            slot->slot_type == ROM_SLOT_TYPE_PLUGIN_USER   ||
            slot->slot_type == ROM_SLOT_TYPE_PLUGIN_PIO);
}

static uint8_t include_flash_slot(
    const onerom_rom_slot_t *slot,
    const onerom_rom_info_t *rom,
    uint32_t flags
) {
    (void)rom;
    uint8_t plugin = is_plugin_type(slot);
    if (plugin && (flags & ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS)) return 0;
    if (!plugin && (flags & ORA_FLASH_SLOT_FLAG_EXCLUDE_NON_PLUGINS)) return 0;
    return 1;
}

SIZE_OPTIMISED __attribute__((noinline))
static const onerom_rom_slot_t *get_flash_slot_slot(uint8_t flash_slot, uint32_t flags) {
    uint8_t rom_slot_count = METADATA->rom_slot_count;
    uint8_t filtered_idx = 0;

    for (uint8_t i = 0; i < rom_slot_count; i++) {
        const onerom_rom_slot_t *slot = &METADATA->rom_slots[i];
        const onerom_rom_info_t *rom = slot->roms[0];

        if (!include_flash_slot(slot, rom, flags)) continue;

        if (filtered_idx == flash_slot) {
            return slot;
        }

        filtered_idx++;
    }

    return NULL;
}

SIZE_OPTIMISED
uint8_t ora_get_flash_slot_count(uint32_t flags) {
    uint8_t count = 0;
    uint8_t rom_slot_count = METADATA->rom_slot_count;

    for (uint8_t i = 0; i < rom_slot_count; i++) {
        const onerom_rom_slot_t *slot = &METADATA->rom_slots[i];
        const onerom_rom_info_t *rom = slot->roms[0];
        if (include_flash_slot(slot, rom, flags)) count++;
    }

    return count;
}

ora_result_t ora_get_flash_slot_info(
    uint8_t flash_slot,
    uint32_t flags,
    const char **name_out,
    uint32_t *rom_type_out,
    uint8_t *rom_count_out
) {
    const onerom_rom_slot_t *set = get_flash_slot_slot(flash_slot, flags);
    if (set == NULL) {
        return ORA_RESULT_INVALID_SLOT;
    }

    if (name_out != NULL) {
        *name_out = set->roms[0]->filename;
    }
    if (rom_type_out != NULL) {
        *rom_type_out = (uint32_t)set->roms[0]->rbcp_rom_type;
    }
    if (rom_count_out != NULL) {
        *rom_count_out = set->rom_count;
    }

    return ORA_RESULT_OK;
}

ora_result_t ora_get_flash_slot_ext_info(
    uint8_t flash_slot,
    uint8_t rom_index,
    uint32_t flags,
    const char **rom_type_out,
    const char **filename_out,
    uint32_t *chip_size_out,
    uint32_t *rbcp_rom_type_out
) {
    const onerom_rom_slot_t *set = get_flash_slot_slot(flash_slot, flags);
    if (set == NULL) {
        return ORA_RESULT_INVALID_SLOT;
    }
    if (rom_index >= set->rom_count) {
        return ORA_RESULT_INVALID_ARG;
    }

    const onerom_rom_info_t *rom = set->roms[rom_index];
    if (rom_type_out != NULL) {
        *rom_type_out = rom->rom_type;
    }
    if (filename_out != NULL) {
        *filename_out = rom->filename;
    }
    if (chip_size_out != NULL) {
        *chip_size_out = rom->chip_size;
    }
    if (rbcp_rom_type_out != NULL) {
        *rbcp_rom_type_out = (uint32_t)rom->rbcp_rom_type;
    }

    return ORA_RESULT_OK;
}

ora_result_t ora_get_flash_slot_addr(
    uint8_t flash_slot,
    uint32_t flags,
    uint32_t *addr_out,
    uint32_t *size_out
) {
    const onerom_rom_slot_t *slot = get_flash_slot_slot(flash_slot, flags);
    if ((slot == NULL) ||
        ((uintptr_t)slot->data == ROM_SLOT_NO_IMAGE) ||
        !rom_slot_in_flash(slot)) {
        return ORA_RESULT_INVALID_SLOT;
    }

    if (addr_out != NULL) {
        *addr_out = rom_slot_flash_addr(slot);
    }
    if (size_out != NULL) {
        *size_out = slot->size;
    }

    return ORA_RESULT_OK;
}

ora_result_t ora_copy_flash_slot_to_ram_slot(
    uint8_t flash_slot,
    uint32_t flags,
    uint8_t ram_slot,
    uint32_t copy_flags
) {
    // Async copy via DMA not yet supported
    if (copy_flags & ORA_COPY_FLAG_ASYNC) {
        // Just use synchronous copy for now
    }

    // Find the flash slot, respecting the filter flags
    const onerom_rom_slot_t *set = get_flash_slot_slot(flash_slot, flags);
    if ((set == NULL) || !rom_slot_in_flash(set)) {
        return ORA_RESULT_INVALID_SLOT;
    }

    // Get the target RAM slot address and size
    uint32_t addr, size;
    ora_result_t result = ora_get_ram_slot_info(ram_slot, &addr, &size, NULL);
    if (result != ORA_RESULT_OK) {
        return result;
    }

    // Refuse to copy if the flash image size doesn't match the RAM slot size,
    // as this indicates an incompatible ROM type
    if (set->size != size) {
        return ORA_RESULT_INVALID_SIZE;
    }

    // Flash data is already in physical layout so copy directly to SRAM
#if REAL_HARDWARE
    memcpy((void *)(uintptr_t)addr, set->data, size);
#else
    memcpy(sram_to_host(addr), set->data, size);
    // The copy is left as it is on hardware and reported afterwards, so a
    // host-side test observes the copy the device makes rather than an
    // instrumented rewrite of it.  Under the device address, as
    // ORA_SRAM_WRITE8 reports a plugin's own stores, so the two interleave in
    // one record.
    for (uint32_t i = 0u; i < size; i++) {
        report_host_sram_write(addr + i, set->data[i]);
    }
#endif

    return ORA_RESULT_OK;
}

// Whether two structures in flash hold the same bytes.  A structure is size
// bytes plus, where len_at isn't negative, the param_len byte at offset len_at.
// NULL and erased flash both mean the structure is absent.
static uint8_t same_bytes(const void *a, const void *b, uint8_t size, int8_t len_at) {
    if (a == (void *)0xFFFFFFFF) {
        a = NULL;
    }
    if (b == (void *)0xFFFFFFFF) {
        b = NULL;
    }
    if (a == b) {
        return 1;
    }
    if ((a == NULL) || (b == NULL)) {
        return 0;
    }
    const uint8_t *pa = a;
    const uint8_t *pb = b;
    uint32_t len = size;
    if (len_at >= 0) {
        len += pa[len_at];
    }
    while (len--) {
        if (*pa++ != *pb++) {
            return 0;
        }
    }
    return 1;
}

// The structures onerom_alg_config_t points to, in its order.
static const uint8_t alg_part_size[] = {
    sizeof(onerom_alg_cs_config_t),
    sizeof(onerom_alg_addr_config_t),
    sizeof(onerom_alg_data_config_t),
    sizeof(onerom_alg_dma_config_t),
    sizeof(onerom_alg_pull_config_t),
    sizeof(onerom_alg_override_config_t),
};
static const int8_t alg_part_len_at[] = {
    offsetof(onerom_alg_cs_config_t, param_len),
    offsetof(onerom_alg_addr_config_t, param_len),
    offsetof(onerom_alg_data_config_t, param_len),
    offsetof(onerom_alg_dma_config_t, param_len),
    offsetof(onerom_alg_pull_config_t, param_len),
    offsetof(onerom_alg_override_config_t, param_len),
};
STATIC_ASSERT(sizeof(onerom_alg_config_t) == (sizeof(alg_part_size) * sizeof(void *)) + 8,
    "alg_part_size must list every structure onerom_alg_config_t points to");


SIZE_OPTIMISED
ora_result_t ora_check_flash_slot(uint8_t flash_slot, uint32_t flags) {
    const onerom_rom_slot_t *slot = get_flash_slot_slot(flash_slot, flags);
    if ((slot == NULL) || is_plugin_type(slot) ||
        ((uintptr_t)slot->data == ROM_SLOT_NO_IMAGE) ||
        !rom_slot_in_flash(slot)) {
        return ORA_RESULT_INVALID_SLOT;
    }

    const onerom_rom_slot_t *served = CURRENT_SLOT;
    if (slot->size != served->size) {
        return ORA_RESULT_INVALID_SIZE;
    }

    if ((slot->rom_count != served->rom_count) ||
        !same_bytes(slot->firmware_overrides, served->firmware_overrides,
                    sizeof(onerom_firmware_overrides_t), -1)) {
        return ORA_RESULT_TYPE_MISMATCH;
    }

    const void * const *parts = (const void * const *)slot->alg;
    const void * const *served_parts = (const void * const *)served->alg;
    for (uint8_t ii = 0; ii < sizeof(alg_part_size); ii++) {
        if (!same_bytes(parts[ii], served_parts[ii],
                        alg_part_size[ii], alg_part_len_at[ii])) {
            return ORA_RESULT_TYPE_MISMATCH;
        }
    }

    for (uint8_t ii = 0; ii < slot->rom_count; ii++) {
        if (!same_bytes(slot->roms[ii]->pin_map, served->roms[ii]->pin_map,
                        sizeof(onerom_rom_pin_map_t), -1)) {
            return ORA_RESULT_TYPE_MISMATCH;
        }
    }

    return ORA_RESULT_OK;
}

// 0xFF records no slot.
static ora_result_t valid_rom_slot(uint8_t flash_slot) {
    if ((flash_slot != 0xFF) && (flash_slot >= METADATA->rom_slot_count)) {
        return ORA_RESULT_INVALID_SLOT;
    }
    return ORA_RESULT_OK;
}

SIZE_OPTIMISED
ora_result_t ora_set_rom_slot_index(uint8_t flash_slot) {
    ora_result_t result = valid_rom_slot(flash_slot);
    if (result == ORA_RESULT_OK) {
        RUNTIME->rom_slot_index = flash_slot;
    }
    return result;
}

SIZE_OPTIMISED
ora_result_t ora_set_active_ram_slot_ext(
    uint8_t ram_slot,
    uint8_t flash_slot,
    uint32_t flags
) {
    if (flags != 0u) {
        return ORA_RESULT_INVALID_ARG;
    }
    ora_result_t result = valid_rom_slot(flash_slot);
    if (result == ORA_RESULT_OK) {
        result = ora_set_active_ram_slot(ram_slot);
    }
    if (result == ORA_RESULT_OK) {
        result = ora_set_rom_slot_index(flash_slot);
    }
    return result;
}

ora_result_t ora_get_device_version(uint8_t *version_out, uint32_t max_len) {
    if (max_len < version_str_len) {
        return ORA_RESULT_INVALID_SIZE;
    }
    memcpy(version_out, version_str, version_str_len);
    return ORA_RESULT_OK;
}

ora_result_t ora_get_metadata_str(ora_metadata_key_t key, const char **out) {
    if (out == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }

    // The per-key arms are generated from the schema `plugin_key` fields and
    // expanded from ONEROM_METADATA_STR_CASES (onerom_metadata.h). A string key
    // resolves its stored value verbatim - NULL when the optional field is
    // unset, returned as OK, not an error, and no serial policy is applied. Any
    // non-string key returns ORA_RESULT_TYPE_MISMATCH. Keys unknown to this
    // firmware fall through to the default below.
    switch (key) {
        ONEROM_METADATA_STR_CASES(out)
        default:
            return ORA_RESULT_NOT_SUPPORTED;
    }
}

// clk_peri's frequency set up by setup_clk_peri() in rp235x.c.
#define CLK_PERI_HZ  48000000u

SIZE_OPTIMISED
ora_result_t ora_get_metadata_uint(ora_metadata_key_t key, uint32_t *out) {
    if (out == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }

    // The per-key arms are generated from the schema `plugin_key` fields and
    // expanded from ONEROM_METADATA_UINT_CASES (onerom_metadata.h). An unsigned
    // scalar/enum key resolves its stored value zero-extended to uint32_t; any
    // non-numeric key returns ORA_RESULT_TYPE_MISMATCH. Keys unknown to this
    // firmware fall through to the default below.
    //
    // The keys of the schema's [[plugin_keys]] table have no stored field and
    // are resolved here by hand.  The flash sizes are read from OTP on each
    // call, as they are not stored in runtime info.
    switch (key) {
        ONEROM_METADATA_UINT_CASES(out)
        case ORA_METADATA_KEY_FLASH_CS0_SIZE:
        case ORA_METADATA_KEY_FLASH_CS1_SIZE: {
            onerom_flash_size_t cs0;
            onerom_flash_size_t cs1;
            otp_flash_sizes(&cs0, &cs1);
            *out = (key == ORA_METADATA_KEY_FLASH_CS0_SIZE) ? cs0 : cs1;
            return ORA_RESULT_OK;
        }
        case ORA_METADATA_KEY_CLK_PERI_HZ:
            *out = CLK_PERI_HZ;
            return ORA_RESULT_OK;
        default:
            return ORA_RESULT_NOT_SUPPORTED;
    }
}

ora_result_t ora_get_metadata_uint_at(
    ora_metadata_key_t key,
    uint32_t index,
    uint32_t *out
) {
    if (out == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }

    // The per-key arms are generated from the schema `plugin_key` fields and
    // expanded from ONEROM_METADATA_UINT_AT_CASES (onerom_metadata.h). A key
    // whose datum is an array of unsigned elements resolves element `index`,
    // zero-extended to uint32_t, or returns ORA_RESULT_INVALID_ARG if `index`
    // is past the end. Any key that is not such an array returns
    // ORA_RESULT_TYPE_MISMATCH. Keys unknown to this firmware fall through to
    // the default below.
    switch (key) {
        ONEROM_METADATA_UINT_AT_CASES(index, out)
        case ORA_METADATA_KEY_CHIP_ID: {
            uint8_t byte;
            if (!otp_chip_id_byte(index, &byte)) {
                return ORA_RESULT_INVALID_ARG;
            }
            *out = byte;
            return ORA_RESULT_OK;
        }
        default:
            return ORA_RESULT_NOT_SUPPORTED;
    }
}

ora_result_t ora_get_commissioning_value(
    uint16_t key,
    const uint8_t **value_out,
    uint16_t *len_out
) {
    if ((key == OTP_KEY_NONE) || (value_out == NULL) || (len_out == NULL)) {
        return ORA_RESULT_INVALID_ARG;
    }
    uint16_t row;
    if (!otp_commissioning_value(key, &row, len_out)) {
        return ORA_RESULT_NOT_SUPPORTED;
    }
    *value_out = (const uint8_t *)otp_ecc_bytes(row);
    return ORA_RESULT_OK;
}

ora_result_t ora_get_commissioning_instance(const uint8_t **instance_out, uint16_t *len_out) {
    if ((instance_out == NULL) || (len_out == NULL)) {
        return ORA_RESULT_INVALID_ARG;
    }
    uint16_t row;
    if (!otp_commissioning_instance(&row, len_out)) {
        return ORA_RESULT_NOT_SUPPORTED;
    }
    *instance_out = (const uint8_t *)otp_ecc_bytes(row);
    return ORA_RESULT_OK;
}

ora_result_t ora_demangle_data(uint8_t physical_data, uint8_t *logical_data_out) {
    if (logical_data_out == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }
    *logical_data_out = pio_demangle_data(CURRENT_SLOT, physical_data);
    return ORA_RESULT_OK;
}

#if !defined(TEST_BUILD)

// Private to the framework — not exposed to plugins
#define EXCLUSIVE_MODE_REQUEST  0x584D5251u  // XMRQ
#define EXCLUSIVE_MODE_ACK      0x584D414Bu  // XMAK
#define EXCLUSIVE_MODE_RESUME   0x584D5245u  // XMRE

#define YIELD_BUF_SIZE 64u

// Runs from a stack copy while XIP may be disabled — must be PIC.
// SIO register accesses compile to MOVW/MOVT+LDR/STR, so no PC-relative
// data loads are generated.
extern const uint8_t __yield_wait_for_resume_start[];
extern const uint8_t __yield_wait_for_resume_end[];
__attribute__((section(".yield_wait_for_resume"), noinline, used, naked))
static void yield_wait_for_resume(void) {
    __asm volatile (
        "cpsid i                    \n"
        "movw r1, #0x0000           \n"
        "movt r1, #0xD000           \n"   // r1 = SIO_BASE (0xD0000000)

        // Wait for TX FIFO ready (bit 1 of FIFO_ST)
        "1:                         \n"
        "ldr  r2, [r1, #0x50]       \n"   // SIO_FIFO_ST
        "tst  r2, #2                \n"
        "beq  1b                    \n"

        // Send ACK
        "movw r2, #0x414B           \n"
        "movt r2, #0x584D           \n"   // EXCLUSIVE_MODE_ACK
        "str  r2, [r1, #0x54]       \n"   // SIO_FIFO_WR

        // Pre-load RESUME value
        "movw r0, #0x5245           \n"
        "movt r0, #0x584D           \n"   // EXCLUSIVE_MODE_RESUME

        // Wait for RESUME
        "2:                         \n"
        "ldr  r2, [r1, #0x50]       \n"   // SIO_FIFO_ST
        "tst  r2, #1                \n"
        "beq  2b                    \n"
        "ldr  r2, [r1, #0x58]       \n"   // SIO_FIFO_RD
        "cmp  r2, r0                \n"
        "bne  2b                    \n"

        "cpsie i                    \n"
        "bx   lr                    \n"
    );
}

// Acknowledges the other core's exclusive mode request and waits for it to
// exit exclusive mode.  Flash may be unreadable for this period, so
// yield_wait_for_resume is copied onto the stack and run from there.
//
// Not inlined, so the stub buffer is on the stack only while this runs.
// ora_launch_plugins() calls ora_yield() when there's no user plugin, and
// calls the user plugin otherwise.  Inlined there, the buffer would be part of
// ora_launch_plugins()'s stack frame and take YIELD_BUF_SIZE bytes of the user
// plugin's stack for as long as the plugin runs.
__attribute__((noinline))
static void yield_pause(void) {
    uintptr_t fn_start = (uintptr_t)__yield_wait_for_resume_start & ~1u;
    // fn_size fitting in YIELD_BUF_SIZE is asserted by the linker in
    // flash_rodata.ld
    size_t fn_size = __yield_wait_for_resume_end - __yield_wait_for_resume_start;

    // volatile stops -O3 unrolling the copy.
    uint8_t buf[YIELD_BUF_SIZE] __attribute__((aligned(4)));
    volatile uint8_t *dst = buf;
    for (size_t i = 0; i < fn_size; i++) {
        dst[i] = ((const uint8_t *)fn_start)[i];
    }

    ((void (*)(void))((uintptr_t)buf | 1u))();

    // Uses buf after the call so it can't be a tail call.  A tail call frees
    // buf before jumping into it, and an interrupt arriving before the stub
    // disables interrupts would then overwrite the stub.
    __asm volatile ("" : : "r" (buf));
}

#endif // !TEST_BUILD

ora_result_t ora_yield(uint8_t *was_paused_out) {
#if !defined(TEST_BUILD)
    if (was_paused_out != NULL) {
        *was_paused_out = 0;
    }

    if (!(SIO_FIFO_ST & 1u)) {
        return ORA_RESULT_OK;
    }

    uint32_t val = SIO_FIFO_RD;
    if (val != EXCLUSIVE_MODE_REQUEST) {
        ERR("ora_yield: unexpected FIFO value 0x%08X", (unsigned)val);
        return ORA_RESULT_OK;
    }

    // The other core has requested exclusive mode, so wait for it to exit.
    LOG("Core pausing...");
    yield_pause();
    LOG("Core resumed");

    if (was_paused_out != NULL) {
        *was_paused_out = 1;
    }

    return ORA_RESULT_OK;
#else // TEST_BUILD
    LOG("ORA yield");
    if (was_paused_out != NULL) {
        *was_paused_out = 0;
    }
    return ORA_RESULT_OK;
#endif // !TEST_BUILD
}

// Returns  0: no plugin on other core, safe to proceed without FIFO
//          1: plugin present and supports yield
//         -1: plugin present but does not support yield
#if !defined(TEST_BUILD)
static
#endif // !TEST_BUILD
int other_core_yield_capability_from(uint32_t this_core) {
    const onerom_rom_slot_t *set;
    rom_slot_type_t expected_type;

    if (this_core == 0) {
        if (METADATA->rom_slot_count < 1) {
            return 0;
        }
        set = &METADATA->rom_slots[0];
        expected_type = ROM_SLOT_TYPE_PLUGIN_SYSTEM;
    } else {
        if (METADATA->rom_slot_count < 2) {
            // Return 1 even though there's no plugin - as the firmware _is_
            // calling yield
            return 1;
        }
        set = &METADATA->rom_slots[1];
        expected_type = ROM_SLOT_TYPE_PLUGIN_USER;
    }

    if (set->slot_type != expected_type) {
        return 0;
    }

    // A plugin outside the flash isn't launched so is ignored.
    if (!rom_slot_in_flash(set)) {
        return (this_core == 0) ? 0 : 1;
    }

    const ora_plugin_header_t *header = (const ora_plugin_header_t *)set->data;
    return (header->properties1 & ORA_PROPERTY1_SUPPORTS_YIELD) ? 1 : -1;
}

#if !defined(TEST_BUILD)
static int other_core_yield_capability(void) {
    return other_core_yield_capability_from(SIO_CPUID);
}
#endif // !TEST_BUILD

ora_result_t ora_enter_exclusive_mode(void) {
#if !defined(TEST_BUILD)
    int cap = other_core_yield_capability();
    if (cap < 0) return ORA_RESULT_NOT_SUPPORTED;
    if (cap == 0) return ORA_RESULT_OK;

    LOG("Requesting exclusive mode");

    // Both cores can request at once, and each then reads the other's request
    // instead of an acknowledgement.  Core 1, the system plugin's core, has
    // priority and discards core 0's request.  Core 0 acknowledges core 1's
    // request, waits for it to exit exclusive mode and then requests again.
    uint32_t ack = EXCLUSIVE_MODE_REQUEST;
    do {
        if (ack == EXCLUSIVE_MODE_REQUEST) {
            while (!(SIO_FIFO_ST & 2u)) {
                ;
            }
            SIO_FIFO_WR = EXCLUSIVE_MODE_REQUEST;
        }
        while (!(SIO_FIFO_ST & 1u)) {
            ;
        }
        ack = SIO_FIFO_RD;
        if (ack == EXCLUSIVE_MODE_REQUEST) {
            if (SIO_CPUID == 1u) {
                ack = 0u;
            } else {
                yield_pause();
            }
        }
    } while (ack != EXCLUSIVE_MODE_ACK);

    LOG("Exclusive mode granted");

    for (volatile int i = 0; i < 100000; i++) {}

    return ORA_RESULT_OK;
#else // TEST_BUILD
    LOG("ORA enter exclusive mode");
    return ORA_RESULT_OK;
#endif // !TEST_BUILD
}

ora_result_t ora_exit_exclusive_mode(void) {
#if !defined(TEST_BUILD)
    //int cap = other_core_yield_capability();
    //if (cap < 0) return ORA_RESULT_NOT_SUPPORTED;
    //if (cap == 0) return ORA_RESULT_OK;

    LOG("Exiting exclusive mode");

    for (volatile int i = 0; i < 100000; i++) {}

    while (!(SIO_FIFO_ST & 2u)) {
        ;
    }
    SIO_FIFO_WR = EXCLUSIVE_MODE_RESUME;

    LOG("Exclusive mode exit signaled");

    for (volatile int i = 0; i < 1000000; i++) {}

    return ORA_RESULT_OK;
#else // TEST_BUILD
    LOG("ORA exit exclusive mode");
    return ORA_RESULT_OK;
#endif // !TEST_BUILD
}

ora_result_t ora_read_ram_rom_slot(
    uint8_t   slot,
    uint32_t  offset,
    uint8_t  *buf,
    uint32_t  len
) {
    return pio_read_ram_rom_slot(CURRENT_SLOT, slot, offset, buf, len);
}

static uint8_t ora_gpio_use_is_busy(uint8_t use) {
    return (use != ORA_GPIO_USE_FREE) && (use != ORA_GPIO_USE_INPUT_FORCED);
}

// Returns what serving the active slot uses gpio for, as an ora_gpio_use_t.
// gpio must already have been range checked.
static uint8_t ora_gpio_serving_use(uint8_t gpio) {
    uint8_t use = ORA_GPIO_USE_FREE;

    const onerom_rom_slot_t *slot = CURRENT_SLOT;
    if ((slot != NULL) && (pio_get_gpio_use(slot, gpio, &use) != ORA_RESULT_OK)) {
        use = ORA_GPIO_USE_FREE;
    }

    return use;
}

// The maximum number of GPIOs ora_gpio_x_pin_others() returns.
#define MAX_X_PIN_OTHERS  (2 * (MAX_X_PIN_GPIOS - 1))

// Fills others with the other GPIOs wired to gpio's X pin and returns how many
// there are.  0 where gpio isn't wired to an X pin.
static unsigned ora_gpio_x_pin_others(uint8_t gpio,
                                      uint8_t others[MAX_X_PIN_OTHERS]) {
    const uint8_t *x_pins[] = { HW->gpio_x1, HW->gpio_x2 };
    unsigned count = 0;

    for (unsigned ii = 0; ii < (sizeof(x_pins) / sizeof(x_pins[0])); ii++) {
        const uint8_t *x_pin = x_pins[ii];

        uint8_t wired = 0;
        for (unsigned jj = 0; jj < MAX_X_PIN_GPIOS; jj++) {
            if (x_pin[jj] == gpio) {
                wired = 1;
            }
        }
        if (!wired) {
            continue;
        }

        // An unused entry is GPIO_NONE, which isn't less than MAX_GPIOS.
        for (unsigned jj = 0; jj < MAX_X_PIN_GPIOS; jj++) {
            uint8_t other = x_pin[jj];
            if ((other != gpio) && (other < MAX_GPIOS)) {
                others[count++] = other;
            }
        }
    }

    return count;
}

static uint8_t ora_gpio_claimed(uint8_t gpio) {
    return (RUNTIME->gpio_claims[gpio / 8] >> (gpio % 8)) & 1u;
}

// Whether gpio, or another GPIO wired to its X pin, is claimed.
static uint8_t ora_gpio_pin_claimed(uint8_t gpio,
                                    const uint8_t *others,
                                    unsigned num_others) {
    uint8_t claimed = ora_gpio_claimed(gpio);
    for (unsigned ii = 0; ii < num_others; ii++) {
        claimed |= ora_gpio_claimed(others[ii]);
    }
    return claimed;
}

// A pin the board doesn't have is set to GPIO_NONE, which is never a valid GPIO.
static uint8_t ora_gpio_is_system_pin(uint8_t gpio) {
    return (gpio == HW->gpio_status) ||
           (gpio == HW->gpio_neopixel) ||
           (gpio == HW->gpio_vbus) ||
           (gpio == HW->gpio_ext_flash_cs);
}

// Returns what One ROM is using gpio for, as an ora_gpio_use_t.  gpio must
// already have been range checked.
//
// The serving set of the active slot comes from pio_get_gpio_use(), which
// derives it from the configuration the serving path itself acts on.  Board
// system pins are checked afterwards, so a pin doing both is reported as what
// serving is using it for.  A pin with its input forced is reported as a
// system pin if it is one, as serving doesn't read it.  Image select pins
// aren't system pins.  Nor are SWCLK and SWDIO, which aren't
// GPIOs on the boards that have them.
//
// An X pin can be wired to two GPIOs, and serving reads it through one of
// them.  Driving the other GPIO drives the same pin, so a GPIO One ROM doesn't
// use is reported as what serving uses the other GPIO for.
//
// A GPIO One ROM doesn't otherwise use is reported as claimed if it, or the
// other GPIO on its X pin, is claimed.  A GPIO whose input is forced is counted
// as unused.
static uint8_t ora_gpio_get_use(uint8_t gpio) {
    uint8_t use = ora_gpio_serving_use(gpio);
    if (ora_gpio_use_is_busy(use)) {
        return use;
    }

    if (ora_gpio_is_system_pin(gpio)) {
        return ORA_GPIO_USE_SYSTEM;
    }

    uint8_t others[MAX_X_PIN_OTHERS];
    unsigned num_others = ora_gpio_x_pin_others(gpio, others);
    for (unsigned ii = 0; ii < num_others; ii++) {
        uint8_t other_use = ora_gpio_serving_use(others[ii]);
        if (ora_gpio_use_is_busy(other_use)) {
            return other_use;
        }
    }

    if (ora_gpio_pin_claimed(gpio, others, num_others)) {
        return ORA_GPIO_USE_PLUGIN;
    }

    return use;
}

// Returns every ora_gpio_use_t that applies to gpio using bit N for use N.
// gpio must already have been range checked before calling this function.
static uint32_t ora_gpio_get_uses(uint8_t gpio) {
    uint32_t uses = 0;

    uint8_t use = ora_gpio_serving_use(gpio);
    if (use != ORA_GPIO_USE_FREE) {
        uses |= 1u << use;
    }
    if (ora_gpio_is_system_pin(gpio)) {
        uses |= 1u << ORA_GPIO_USE_SYSTEM;
    }

    uint8_t others[MAX_X_PIN_OTHERS];
    unsigned num_others = ora_gpio_x_pin_others(gpio, others);
    for (unsigned ii = 0; ii < num_others; ii++) {
        uint8_t other_use = ora_gpio_serving_use(others[ii]);
        if (ora_gpio_use_is_busy(other_use)) {
            uses |= 1u << other_use;
        }
    }
    if (ora_gpio_pin_claimed(gpio, others, num_others)) {
        uses |= 1u << ORA_GPIO_USE_PLUGIN;
    }

    return uses;
}

ora_result_t ora_gpio_set(uint8_t gpio, uint8_t state, uint32_t flags) {
    if (gpio >= MAX_GPIOS) {
        return ORA_RESULT_INVALID_ARG;
    }
    if (state != ORA_GPIO_STATE_LOW &&
        state != ORA_GPIO_STATE_HIGH &&
        state != ORA_GPIO_STATE_INPUT) {
        return ORA_RESULT_INVALID_ARG;
    }

    if (!(flags & ORA_GPIO_FLAG_FORCE)) {
        if (ora_gpio_use_is_busy(ora_gpio_get_use(gpio))) {
            return ORA_RESULT_GPIO_IN_USE;
        }
    }

#if !defined(TEST_BUILD)
    // Only the function select, the output enables and the pad's output-disable
    // bit are touched.  Pulls, drive strength, slew and the input override are
    // left as they are, so on an ORA_GPIO_USE_SERVING_READ pin - all of which
    // serving leaves as SIO inputs - releasing back to ORA_GPIO_STATE_INPUT
    // restores exactly the configuration serving set up, including any polarity
    // inversion the select lines rely on.
    if (state == ORA_GPIO_STATE_INPUT) {
        // Disable the pad's output driver first: that stops the pin driving
        // whatever peripheral currently owns it.
        GPIO_PAD(gpio) |= (PAD_OUTPUT_DISABLE | PAD_INPUT);
        SIO_GPIO_OE_CLR_PIN(gpio);
        GPIO_CTRL(gpio) = (GPIO_CTRL(gpio) & ~(uint32_t)GPIO_CTRL_FUNC_MASK) |
                          GPIO_CTRL_FUNC_SIO;
    } else {
        // Set the output value before enabling the driver, so the pin never
        // momentarily drives the wrong level.
        if (state == ORA_GPIO_STATE_HIGH) {
            SIO_GPIO_OUT_SET_PIN(gpio);
        } else {
            SIO_GPIO_OUT_CLR_PIN(gpio);
        }
        GPIO_CTRL(gpio) = (GPIO_CTRL(gpio) & ~(uint32_t)GPIO_CTRL_FUNC_MASK) |
                          GPIO_CTRL_FUNC_SIO;
        GPIO_PAD(gpio) &= ~(PAD_OUTPUT_DISABLE | (1u << PAD_ISO_BIT));
        GPIO_PAD(gpio) |= PAD_INPUT;
        SIO_GPIO_OE_SET_PIN(gpio);
    }
#else // TEST_BUILD
    // The pad model stands in for the registers above, so a test can read back
    // what this drove - see stub_gpio_set() in test/stub.h.
    stub_gpio_set(gpio, state);
    LOG("ORA gpio set %d state %d flags 0x%08x", gpio, state, flags);
#endif // !TEST_BUILD

    return ORA_RESULT_OK;
}

ora_result_t ora_gpio_query(uint8_t gpio, ora_gpio_info_t *info_out) {
    if (info_out == NULL || gpio >= MAX_GPIOS) {
        return ORA_RESULT_INVALID_ARG;
    }

    // The caller tells us how large its own copy of the structure is; we write
    // no more than that, and report back how much we wrote.
    uint8_t caller_size = info_out->size;
    if (caller_size == 0) {
        return ORA_RESULT_INVALID_SIZE;
    }
    if (caller_size > sizeof(ora_gpio_info_t)) {
        caller_size = sizeof(ora_gpio_info_t);
    }

    ora_gpio_info_t info;
    info.size = caller_size;
    info.use = ora_gpio_get_use(gpio);
    info.uses = ora_gpio_get_uses(gpio);
#if !defined(TEST_BUILD)
    // One read of GPIOx_STATUS rather than one per field.  The other core's
    // plugin can call ora_gpio_set at any point, so two reads can report a
    // direction from one instant and a level from another - a row saying the
    // pin is an input driving high.
    uint32_t status = GPIO_STATUS(gpio);
    info.is_output = GPIO_STATUS_OETOPAD(status);

    // An output reports what it is driving, not what the pad reads back.  The
    // read-back is gated on the pad's input enable, which setup_status_led()
    // and the neopixel setup clear, so those two pins read 0 whatever they are
    // driving.  Nothing here depends on which pins those are.
    info.level = info.is_output ? GPIO_STATUS_OUTTOPAD(status)
                                : GPIO_STATUS_INFROMPAD(status);
#else // TEST_BUILD
    // Read back from the pad model, which applies the same output-reports-what-
    // it-drives rule as the branch above.
    info.is_output = stub_gpio_is_output(gpio);
    info.level = stub_gpio_level(gpio);
#endif // !TEST_BUILD

    memcpy(info_out, &info, caller_size);

    return ORA_RESULT_OK;
}

// ---------------------------------------------------------------------------
// Logging API
// ---------------------------------------------------------------------------

// Which plugin holds each channel's write and read claim, as
// onerom_log_channel_claim_t bits in RUNTIME->log_channel_claims.
#define ORA_LOG_WRITE   0u
#define ORA_LOG_READ    1u

STATIC_ASSERT(ONEROM_RTT_CHANNELS == 4, "One claim bit per plugin, direction and channel");
STATIC_ASSERT(LOG_CLAIM_SYSTEM_WRITE_0 == (1u << 0), "claim bit layout");
STATIC_ASSERT(LOG_CLAIM_SYSTEM_READ_0 == (1u << 4), "claim bit layout");
STATIC_ASSERT(LOG_CLAIM_USER_WRITE_0 == (1u << 8), "claim bit layout");
STATIC_ASSERT(LOG_CLAIM_USER_READ_3 == (1u << 15), "claim bit layout");

static uint16_t ora_log_claim_bit(
    ora_plugin_type_t plugin,
    unsigned direction,
    ora_log_channel_t channel
) {
    return (uint16_t)(1u << (((unsigned)plugin * 8u) + (direction * 4u)
                             + (unsigned)channel));
}

#if defined(TEST_BUILD)
// Give the channels back, as a device does by coming up with its RAM zeroed.
// A harness that clears its plugin's state calls this alongside it.  See
// onerom_test_reset().
void ora_log_reset_claims(void) {
    RUNTIME->log_channel_claims = 0u;
}
#endif // TEST_BUILD

#if REAL_HARDWARE
// Core 1 runs the system plugin and core 0 the user plugin; see
// ora_launch_plugins().  An ORA call runs on the calling plugin's own core, so
// the core identifies the caller with nothing for the plugin to pass and
// nothing for it to spoof.
static ora_plugin_type_t ora_calling_plugin(void) {
    return (SIO_CPUID == 1u) ? ORA_PLUGIN_TYPE_SYSTEM : ORA_PLUGIN_TYPE_USER;
}
#else // !REAL_HARDWARE
// There is no SIO_CPUID under emulation, and the harness drives the firmware
// from one thread, so it says which plugin is calling instead.
static ora_plugin_type_t ora_host_calling_plugin = ORA_PLUGIN_TYPE_SYSTEM;

void set_host_calling_plugin(ora_plugin_type_t plugin) {
    ora_host_calling_plugin = plugin;
}

static ora_plugin_type_t ora_calling_plugin(void) {
    return ora_host_calling_plugin;
}
#endif // REAL_HARDWARE

static uint32_t flash_read_word(uint32_t addr) {
    return (uint32_t)flash_read_byte(addr)
        | ((uint32_t)flash_read_byte(addr + 1u) << 8)
        | ((uint32_t)flash_read_byte(addr + 2u) << 16)
        | ((uint32_t)flash_read_byte(addr + 3u) << 24);
}

#if !REAL_HARDWARE
// A test build's flash is the stub's byte model so the block is copied out of
// it for the caller to read.
#define PEER_DATA_TEST_MAX_WORDS 16u
static uint32_t peer_data_test_copy[PEER_DATA_TEST_MAX_WORDS];
#endif // !REAL_HARDWARE

SIZE_OPTIMISED
ora_result_t ora_get_peer_data(
    uint32_t format,
    uint32_t flags,
    const uint32_t **block_out
) {
    if ((flags != 0u) || (block_out == NULL)) {
        return ORA_RESULT_INVALID_ARG;
    }

    uint8_t other_type = (ora_calling_plugin() == ORA_PLUGIN_TYPE_SYSTEM)
        ? ORA_PLUGIN_TYPE_USER : ORA_PLUGIN_TYPE_SYSTEM;
    const ora_plugin_header_t *other = (other_type == ORA_PLUGIN_TYPE_USER)
        ? user_plugin_to_start() : system_plugin_to_start();
    if ((other == NULL) || (other->peer_data == 0u)) {
        return ORA_RESULT_NOT_FOUND;
    }

    uint32_t start = FLASH_CS0_BASE_ADDR + ((other_type == ORA_PLUGIN_TYPE_USER)
        ? USER_PLUGIN_OFFSET : SYSTEM_PLUGIN_OFFSET);
    uint32_t end = start + ((other_type == ORA_PLUGIN_TYPE_USER)
        ? USER_PLUGIN_SIZE : SYSTEM_PLUGIN_SIZE);

    // Each block's size is a multiple of 4 so every block after a 4-byte
    // aligned first block is aligned too.
    uint32_t addr = other->peer_data;
    if (((addr % 4u) != 0u) || (addr < start)) {
        return ORA_RESULT_NOT_FOUND;
    }
    while ((addr < end) && ((end - addr) >= ORA_PEER_DATA_MIN_SIZE)) {
        uint32_t block_format = flash_read_word(
            addr + offsetof(ora_peer_data_header_t, format));
        if (block_format == 0u) {
            break;
        }
        uint32_t size = flash_read_word(
            addr + offsetof(ora_peer_data_header_t, size));
        if ((size < ORA_PEER_DATA_MIN_SIZE) || ((size % 4u) != 0u)
            || (size > (end - addr))) {
            break;
        }
        if (block_format == format) {
#if REAL_HARDWARE
            *block_out = (const uint32_t *)(uintptr_t)addr;
#else // !REAL_HARDWARE
            assert(size <= sizeof(peer_data_test_copy));
            for (uint32_t ii = 0; ii < (size / 4u); ii++) {
                peer_data_test_copy[ii] = flash_read_word(addr + (ii * 4u));
            }
            *block_out = peer_data_test_copy;
#endif // REAL_HARDWARE
            return ORA_RESULT_OK;
        }
        addr += size;
    }
    return ORA_RESULT_NOT_FOUND;
}

// A channel exists if it is in range and has a buffer.  rtt.c decides the
// second, so adding or removing a channel needs no change here.
static uint8_t ora_log_channel_exists(ora_log_channel_t channel) {
    unsigned size = 0u;

    if ((unsigned)channel >= ONEROM_RTT_CHANNELS) {
        return 0u;
    }
    onerom_rtt_query((unsigned)channel, &size, NULL, NULL);

    return (size != 0u) ? 1u : 0u;
}

// Does the calling plugin hold this claim on this channel?
static uint8_t ora_log_holds(unsigned direction, ora_log_channel_t channel) {
    if (!ora_log_channel_exists(channel)) {
        return 0u;
    }

    uint16_t bit = ora_log_claim_bit(ora_calling_plugin(), direction, channel);
    return (RUNTIME->log_channel_claims & bit) ? 1u : 0u;
}

// Spinlock guarding the log claim tables.
//
// A claim is a test and set across two cores, which PRIMASK cannot cover,
// because masking interrupts on one core says nothing about the other.  The
// exclusive monitor is not an alternative: it spans cores only when the memory
// is marked shareable, and this firmware configures no MPU, so LDREX/STREX
// would look correct and silently fail to exclude the other core.
//
// The lock is SPINLOCK_ORA_LOG, allocated with the others in reg-rp235x.h.

// Interrupts are masked for as long as the lock is held.  Plugins can register
// interrupt handlers, and nothing stops one calling into the logging API, so a
// handler could preempt its own core mid-claim and then spin forever on a lock
// only the code it interrupted can release.  Masking removes that: the holder
// cannot be preempted on its own core, and the other core is excluded by the
// lock itself.
#if defined(TEST_BUILD)
static uint32_t ora_log_lock(void) { return 0u; }
static void ora_log_unlock(uint32_t primask) { (void)primask; }
#else
static uint32_t ora_log_lock(void) {
    uint32_t primask;

    __asm volatile ("mrs %0, primask \n\t"
                    "cpsid i"
                    : "=r" (primask) :: "memory");

    while (SIO_SPINLOCK(SPINLOCK_ORA_LOG) == 0u)
        ;
    __asm volatile ("dmb" ::: "memory");

    return primask;
}

static void ora_log_unlock(uint32_t primask) {
    __asm volatile ("dmb" ::: "memory");
    SIO_SPINLOCK(SPINLOCK_ORA_LOG) = 0u;
    __asm volatile ("msr primask, %0" :: "r" (primask) : "memory");
}
#endif // TEST_BUILD

static ora_result_t ora_log_claim(unsigned direction, ora_log_channel_t channel) {
    ora_result_t result;

    if (!ora_log_channel_exists(channel)) {
        return ORA_RESULT_NOT_SUPPORTED;
    }

    uint16_t held = ora_log_claim_bit(ORA_PLUGIN_TYPE_SYSTEM, direction, channel)
        | ora_log_claim_bit(ORA_PLUGIN_TYPE_USER, direction, channel);
    uint32_t primask = ora_log_lock();
    if (RUNTIME->log_channel_claims & held) {
        result = ORA_RESULT_LOG_CHANNEL_IN_USE;
    } else {
        RUNTIME->log_channel_claims |=
            ora_log_claim_bit(ora_calling_plugin(), direction, channel);
        result = ORA_RESULT_OK;
    }
    ora_log_unlock(primask);

    return result;
}

// Release the calling plugin's claim, or return 0 if it doesn't hold it.
// Called with the claim lock held.
static uint8_t ora_log_release(unsigned direction, ora_log_channel_t channel) {
    uint16_t bit = ora_log_claim_bit(ora_calling_plugin(), direction, channel);
    if (!(RUNTIME->log_channel_claims & bit)) {
        return 0u;
    }
    RUNTIME->log_channel_claims &= (uint16_t)~bit;
    return 1u;
}

ora_result_t ora_log_open_write(ora_log_channel_t channel, const char *name) {
    ora_result_t result;

    if (name == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }

    result = ora_log_claim(ORA_LOG_WRITE, channel);
    if (result != ORA_RESULT_OK) {
        return result;
    }

    // The name is stored, not copied, which is why open documents that it must
    // outlive the claim.  Closing puts the firmware's own name back.
    onerom_rtt_set_name((unsigned)channel, name);

    return ORA_RESULT_OK;
}

ora_result_t ora_log_write(ora_log_channel_t channel, const void *buf,
                           uint32_t len) {
    // A channel this firmware does not have is answered before the claim is
    // considered.  Folded together, a plugin built for a firmware with more
    // channels would be told it failed to claim one that does not exist here.
    // A NULL buffer is the caller's own mistake whatever the channel, so it
    // keeps its own answer and is tested first.
    if (buf == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }
    if (!ora_log_channel_exists(channel)) {
        return ORA_RESULT_NOT_SUPPORTED;
    }
    if (!ora_log_holds(ORA_LOG_WRITE, channel)) {
        return ORA_RESULT_INVALID_ARG;
    }

    // Nothing to store is not a dropped record.
    if (len == 0u) {
        return ORA_RESULT_OK;
    }

    if (onerom_rtt_write((unsigned)channel, buf, (unsigned)len) == 0u) {
        return ORA_RESULT_LOG_FULL;
    }

    return ORA_RESULT_OK;
}

ora_result_t ora_log_close_write(ora_log_channel_t channel) {
    ora_result_t result;

    if (!ora_log_channel_exists(channel)) {
        return ORA_RESULT_NOT_SUPPORTED;
    }

    uint32_t primask = ora_log_lock();
    if (!ora_log_holds(ORA_LOG_WRITE, channel)) {
        result = ORA_RESULT_INVALID_ARG;
    } else {
        // The name goes back before the claim is released, so the next owner
        // cannot have its own name reverted under it.
        onerom_rtt_set_name((unsigned)channel, NULL);
        ora_log_release(ORA_LOG_WRITE, channel);
        result = ORA_RESULT_OK;
    }
    ora_log_unlock(primask);

    return result;
}

ora_result_t ora_log_open_read(ora_log_channel_t channel) {
    return ora_log_claim(ORA_LOG_READ, channel);
}

ora_result_t ora_log_read(ora_log_channel_t channel, void *buf,
                          uint32_t max_len, uint32_t *copied_out) {
    if ((buf == NULL) || (copied_out == NULL)) {
        return ORA_RESULT_INVALID_ARG;
    }
    if (!ora_log_channel_exists(channel)) {
        return ORA_RESULT_NOT_SUPPORTED;
    }
    if (!ora_log_holds(ORA_LOG_READ, channel)) {
        return ORA_RESULT_INVALID_ARG;
    }

    *copied_out =
        (uint32_t)onerom_rtt_read((unsigned)channel, buf, (unsigned)max_len);

    return ORA_RESULT_OK;
}

ora_result_t ora_log_close_read(ora_log_channel_t channel) {
    ora_result_t result;

    if (!ora_log_channel_exists(channel)) {
        return ORA_RESULT_NOT_SUPPORTED;
    }

    uint32_t primask = ora_log_lock();
    result = ora_log_release(ORA_LOG_READ, channel)
        ? ORA_RESULT_OK : ORA_RESULT_INVALID_ARG;
    ora_log_unlock(primask);

    return result;
}

ora_result_t ora_log_query(ora_log_channel_t channel, uint32_t *size_out,
                           uint32_t *free_out, uint32_t *pending_out) {
    unsigned size = 0u, avail = 0u, pending = 0u;

    if (!ora_log_channel_exists(channel)) {
        return ORA_RESULT_NOT_SUPPORTED;
    }

    onerom_rtt_query((unsigned)channel, &size, &avail, &pending);

    if (size_out != NULL) {
        *size_out = (uint32_t)size;
    }
    if (free_out != NULL) {
        *free_out = (uint32_t)avail;
    }
    if (pending_out != NULL) {
        *pending_out = (uint32_t)pending;
    }

    return ORA_RESULT_OK;
}

// ---------------------------------------------------------------------------
// Compile options and log categories
// ---------------------------------------------------------------------------

// The compile options as values, so each accessor arm is an expression rather
// than a preprocessor branch of its own.  Nothing carries these into
// onerom_runtime_info_t: a build's switches are settled before it runs, and a
// runtime structure is for what changes while it does.
#if defined(PLUGIN_LOGGING)
#define ORA_BUILT_PLUGIN_LOGGING    1u
#else
#define ORA_BUILT_PLUGIN_LOGGING    0u
#endif
#if defined(DEBUG_LOGGING)
#define ORA_BUILT_DEBUG_LOGGING     1u
#else
#define ORA_BUILT_DEBUG_LOGGING     0u
#endif
#if defined(BOOT_LOGGING)
#define ORA_BUILT_BOOT_LOGGING      1u
#else
#define ORA_BUILT_BOOT_LOGGING      0u
#endif

ora_result_t ora_get_compile_option_uint(ora_compile_option_t option,
                                         uint32_t *out) {
    if (out == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }

    switch (option) {
        case ORA_COMPILE_OPTION_PLUGIN_LOGGING:
            *out = ORA_BUILT_PLUGIN_LOGGING;
            return ORA_RESULT_OK;
        case ORA_COMPILE_OPTION_DEBUG_LOGGING:
            *out = ORA_BUILT_DEBUG_LOGGING;
            return ORA_RESULT_OK;
        case ORA_COMPILE_OPTION_BOOT_LOGGING:
            *out = ORA_BUILT_BOOT_LOGGING;
            return ORA_RESULT_OK;
        case ORA_COMPILE_OPTION_BUILD_NUMBER:
            *out = (uint32_t)ONEROM_BUILD_NUMBER;
            return ORA_RESULT_OK;
        case ORA_COMPILE_OPTION_GIT_COMMIT:
            return ORA_RESULT_TYPE_MISMATCH;
        // An option this firmware does not know is a plugin built against
        // newer firmware, which is a version difference for the caller to fall
        // back from - not the caller getting the call wrong.
        default:
            return ORA_RESULT_NOT_SUPPORTED;
    }
}

ora_result_t ora_get_compile_option_str(ora_compile_option_t option,
                                        const char **out) {
    if (out == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }

    switch (option) {
        case ORA_COMPILE_OPTION_GIT_COMMIT:
            *out = ONEROM_GIT_COMMIT;
            return ORA_RESULT_OK;
        case ORA_COMPILE_OPTION_PLUGIN_LOGGING:
        case ORA_COMPILE_OPTION_DEBUG_LOGGING:
        case ORA_COMPILE_OPTION_BOOT_LOGGING:
        case ORA_COMPILE_OPTION_BUILD_NUMBER:
            return ORA_RESULT_TYPE_MISMATCH;
        default:
            return ORA_RESULT_NOT_SUPPORTED;
    }
}

ora_result_t ora_log_category_enabled(ora_log_category_t category,
                                      uint32_t *enabled_out) {
    if (enabled_out == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }

    switch (category) {
        case ORA_LOG_CATEGORY_BOOT:
            // BOOT_LOGGING_EN is the same test LOG() and DEBUG() make, so this
            // tracks the gate rather than a copy of it.  do_log then drops
            // everything on a turbo boot device, which is the second gate.
            *enabled_out = (BOOT_LOGGING_EN && !TURBO) ? 1u : 0u;
            break;

        case ORA_LOG_CATEGORY_PLUGIN_INTERNAL:
            // ora_log reaches the channel with no runtime test, so the compile
            // gate is the whole answer.
            *enabled_out = ORA_BUILT_PLUGIN_LOGGING;
            break;

        case ORA_LOG_CATEGORY_DEBUG:
            // DEBUG() is a boot message that a build without debug logging
            // does not contain at all, so it carries the boot gates and the
            // compile gate on top.
            *enabled_out =
                (ORA_BUILT_DEBUG_LOGGING && BOOT_LOGGING_EN && !TURBO) ? 1u : 0u;
            break;

        case ORA_LOG_CATEGORY_ERROR:
            // Neither ERR() nor ora_err_log carries a gate of any kind, by
            // design: whoever hits an error is the least likely to have turned
            // logging on first.  One answer therefore serves both.
            *enabled_out = 1u;
            break;

        case ORA_LOG_CATEGORY_PLUGIN_APPLICATION:
            // The ora_log_write family is a plugin's own channel, and the
            // firmware never gates what a plugin puts there.
            *enabled_out = 1u;
            break;

        case ORA_LOG_CATEGORY_PLUGIN_DEBUG:
            // ora_debug_log is compiled away unless both options are on, and
            // is not runtime gated, so the build settles this on its own.
            *enabled_out =
                (ORA_BUILT_PLUGIN_LOGGING && ORA_BUILT_DEBUG_LOGGING) ? 1u : 0u;
            break;

        default:
            return ORA_RESULT_NOT_SUPPORTED;
    }

    return ORA_RESULT_OK;
}

// ---------------------------------------------------------------------------
// Firmware states
// ---------------------------------------------------------------------------

// A state added to onerom_firmware_state_t in the schema is added here with the
// code that sets it.
#define FIRMWARE_STATES_SUPPORTED   (FIRMWARE_STATE_ROM_LOADED | \
                                     FIRMWARE_STATE_PLUGINS_STARTED | \
                                     FIRMWARE_STATE_STARTUP_DONE)

// Runtime info lags the copy channel while core 0 has interrupts masked, so the
// channel is also checked.  Otherwise a wait on core 0 with interrupts masked
// would never return.
static uint32_t firmware_states_reached(void) {
    uint32_t reached = *(volatile onerom_firmware_state_t *)&RUNTIME->firmware_states;
#if REAL_HARDWARE
    if (dma_copy_status() == 0) {
        reached |= FIRMWARE_STATE_ROM_LOADED;
        if (reached & FIRMWARE_STATE_PLUGINS_STARTED) {
            reached |= FIRMWARE_STATE_STARTUP_DONE;
        }
    }
#endif // REAL_HARDWARE
    return reached;
}

ora_result_t ora_firmware_state_query(
    uint32_t states,
    uint32_t flags,
    uint32_t *states_out
) {
    uint32_t reached = firmware_states_reached();

    // An unsupported state is never reached, so isn't waited for.
    if (states & ~FIRMWARE_STATES_SUPPORTED) {
        if (states_out != NULL) {
            *states_out = reached;
        }
        return ORA_RESULT_NOT_SUPPORTED;
    }

    if (flags & ORA_FIRMWARE_STATE_QUERY_FLAG_WAIT) {
        // Every supported state is reached on every boot.
        while ((reached & states) != states) {
#if !REAL_HARDWARE
            // Under emulation nothing else runs to set a state.
            if (onerom_test_yield_hook != NULL) {
                onerom_test_yield_hook();
            }
#endif // !REAL_HARDWARE
            reached = firmware_states_reached();
        }
    }

    if (states_out != NULL) {
        *states_out = reached;
    }
    return ((reached & states) == states) ? ORA_RESULT_OK : ORA_RESULT_NOT_READY;
}

// ---------------------------------------------------------------------------
// Standby
// ---------------------------------------------------------------------------

ora_result_t ora_set_standby(uint8_t standby, uint32_t flags) {
    (void)flags;

    if (standby > 1) {
        return ORA_RESULT_INVALID_ARG;
    }

    pio_set_standby(standby);
    return ORA_RESULT_OK;
}

// ---------------------------------------------------------------------------
// Hardware claims
// ---------------------------------------------------------------------------

STATIC_ASSERT(DMA_CHANNEL_COUNT == (sizeof(RUNTIME->dma_channel_claims) * 8),
              "One claim bit per DMA channel");
STATIC_ASSERT(HW_CLAIM_UART_1 == (HW_CLAIM_UART_0 << 1), "UART claim bit layout");
STATIC_ASSERT(UART_COUNT == 2, "One claim bit per UART");

// Both plugins can claim hardware so a spinlock is used to guard the claims
// between cores.  See ora_log_lock() for why interrupts are masked while it is
// held.  The lock functions are noinline to save flash.
#if defined(TEST_BUILD)
static uint32_t hw_claim_lock(void) { return 0u; }
static void hw_claim_unlock(uint32_t primask) { (void)primask; }
#else
static __attribute__((noinline)) uint32_t hw_claim_lock(void) {
    uint32_t primask;

    __asm volatile ("mrs %0, primask \n\t"
                    "cpsid i"
                    : "=r" (primask) :: "memory");

    while (SIO_SPINLOCK(SPINLOCK_HW_CLAIM) == 0u)
        ;
    __asm volatile ("dmb" ::: "memory");

    return primask;
}

static __attribute__((noinline)) void hw_claim_unlock(uint32_t primask) {
    __asm volatile ("dmb" ::: "memory");
    SIO_SPINLOCK(SPINLOCK_HW_CLAIM) = 0u;
    __asm volatile ("msr primask, %0" :: "r" (primask) : "memory");
}
#endif // TEST_BUILD

// hw_claim_field_t identifies the runtime info field that contains the claims
// for one ora_hw_t type of hardware peripheral.  Instance N's claim is bit
// (shift + N) of that field.
typedef struct {
    uint8_t offset;
    uint8_t size;
    uint8_t shift;
    uint8_t count;
} hw_claim_field_t;

#define HW_CLAIM_FIELD(field, bit, count) {                       \
    offsetof(onerom_runtime_info_t, field),                       \
    sizeof(((onerom_runtime_info_t *)0)->field),                  \
    __builtin_ctz(bit),                                           \
    (count),                                                      \
}

static const hw_claim_field_t hw_claim_fields[] = {
    [ORA_HW_DMA_CHANNEL] = HW_CLAIM_FIELD(dma_channel_claims, 1u, DMA_CHANNEL_COUNT),
    [ORA_HW_UART]        = HW_CLAIM_FIELD(hw_claims, HW_CLAIM_UART_0, UART_COUNT),
    [ORA_HW_I2C]         = HW_CLAIM_FIELD(hw_claims, HW_CLAIM_I2C_0, 2),
    [ORA_HW_SPI]         = HW_CLAIM_FIELD(hw_claims, HW_CLAIM_SPI_0, 2),
    [ORA_HW_ADC]         = HW_CLAIM_FIELD(hw_claims, HW_CLAIM_ADC, 1),
    [ORA_HW_USB]         = HW_CLAIM_FIELD(hw_claims, HW_CLAIM_USB, 1),
    [ORA_HW_SHA256]      = HW_CLAIM_FIELD(hw_claims2, HW_CLAIM2_SHA256, 1),
    [ORA_HW_TRNG]        = HW_CLAIM_FIELD(hw_claims2, HW_CLAIM2_TRNG, 1),
    [ORA_HW_TIMER_ALARM] = HW_CLAIM_FIELD(timer_alarm_claims, 1u, TIMER_ALARM_COUNT),
    [ORA_HW_SPINLOCK]    = HW_CLAIM_FIELD(spinlock_claims, 1u, SPINLOCK_COUNT),
    [ORA_HW_PWM_SLICE]   = HW_CLAIM_FIELD(pwm_slice_claims, 1u, PWM_SLICE_COUNT),
};
#define HW_CLAIM_FIELD_COUNT (sizeof(hw_claim_fields) / sizeof(hw_claim_fields[0]))
STATIC_ASSERT(HW_CLAIM_FIELD_COUNT == ORA_HW_IRQ, "hw_claim_fields covers every ora_hw_t before ORA_HW_IRQ");
STATIC_ASSERT(HW_CLAIM_I2C_1 == (HW_CLAIM_I2C_0 << 1), "HW_CLAIM_I2C_1 is the bit after HW_CLAIM_I2C_0");
STATIC_ASSERT(HW_CLAIM_SPI_1 == (HW_CLAIM_SPI_0 << 1), "HW_CLAIM_SPI_1 is the bit after HW_CLAIM_SPI_0");
STATIC_ASSERT(sizeof(RUNTIME->timer_alarm_claims) * 8 == TIMER_ALARM_COUNT,
              "One claim bit per timer alarm");
STATIC_ASSERT(sizeof(RUNTIME->spinlock_claims) * 8 == SPINLOCK_COUNT,
              "One claim bit per spinlock");
STATIC_ASSERT(sizeof(RUNTIME->pwm_slice_claims) * 8 >= PWM_SLICE_COUNT,
              "One claim bit per PWM slice");

static uint32_t hw_claim_read(const hw_claim_field_t *f) {
    const volatile uint8_t *p = (const volatile uint8_t *)RUNTIME + f->offset;
    switch (f->size) {
        case 1:
            return *p;
        case 2:
            return *(const volatile uint16_t *)p;
        default:
            return *(const volatile uint32_t *)p;
    }
}

static void hw_claim_write(const hw_claim_field_t *f, uint32_t claims) {
    volatile uint8_t *p = (volatile uint8_t *)RUNTIME + f->offset;
    switch (f->size) {
        case 1:
            *p = (uint8_t)claims;
            break;
        case 2:
            *(volatile uint16_t *)p = (uint16_t)claims;
            break;
        default:
            *(volatile uint32_t *)p = claims;
            break;
    }
}

// Interrupts a plugin can't claim.  IRQ_USBCTRL_IRQ is claimed only by the USB
// reservation.
#define IRQ_BIT(irq) (1ull << (irq))
#define FIRMWARE_IRQS (IRQ_BIT(IRQ_TIMER0_IRQ_0) | IRQ_BIT(IRQ_TIMER0_IRQ_1) |  \
    IRQ_BIT(IRQ_DMA_IRQ_0) | IRQ_BIT(IRQ_USBCTRL_IRQ) |                        \
    IRQ_BIT(IRQ_IO_IRQ_BANK0_NS) | IRQ_BIT(IRQ_IO_IRQ_QSPI) |                  \
    IRQ_BIT(IRQ_IO_IRQ_QSPI_NS) | IRQ_BIT(IRQ_SIO_IRQ_FIFO) |                  \
    IRQ_BIT(IRQ_SIO_IRQ_FIFO_NS) | IRQ_BIT(IRQ_SIO_IRQ_BELL_NS) |              \
    IRQ_BIT(IRQ_CLOCKS_IRQ) | IRQ_BIT(IRQ_OTP_IRQ) |                           \
    IRQ_BIT(IRQ_PROC0_IRQ_CTI) | IRQ_BIT(IRQ_PROC1_IRQ_CTI) |                  \
    IRQ_BIT(IRQ_PLL_SYS_IRQ) | IRQ_BIT(IRQ_PLL_USB_IRQ) |                      \
    IRQ_BIT(IRQ_POWMAN_IRQ_POW) | IRQ_BIT(IRQ_POWMAN_IRQ_TIMER))

// Interrupts that exist on both cores, so both plugins can claim them.
#define PER_CORE_IRQS (IRQ_BIT(IRQ_IO_IRQ_BANK0) | IRQ_BIT(IRQ_SIO_IRQ_BELL) |  \
    IRQ_BIT(IRQ_SIO_IRQ_MTIMECMP))

STATIC_ASSERT(RP2350_IRQ_COUNT == (IRQ_SPARE_IRQ_5 + 1), "RP2350_IRQ_COUNT matches onerom_irq_t");
STATIC_ASSERT(sizeof(RUNTIME->irq_claims_system) * 8 >= RP2350_IRQ_COUNT,
              "One claim bit per interrupt");
STATIC_ASSERT(sizeof(RUNTIME->irq_claims_user) == sizeof(RUNTIME->irq_claims_system),
              "Both plugins' interrupt claims are the same size");

static volatile uint8_t *irq_claims(ora_plugin_type_t plugin) {
    return (plugin == ORA_PLUGIN_TYPE_SYSTEM) ? RUNTIME->irq_claims_system
                                              : RUNTIME->irq_claims_user;
}

static uint8_t irq_claimed(const volatile uint8_t *claims, uint32_t irq) {
    return (claims[irq / 8] >> (irq % 8)) & 1u;
}

static void irq_claim(volatile uint8_t *claims, uint32_t irq) {
    claims[irq / 8] |= (uint8_t)(1u << (irq % 8));
}

SIZE_OPTIMISED
static ora_result_t ora_claim_irq(uint32_t *instance) {
    uint32_t wanted = *instance;
    if ((wanted != ORA_HW_ANY) && (wanted >= RP2350_IRQ_COUNT)) {
        return ORA_RESULT_INVALID_ARG;
    }
    uint32_t first = (wanted == ORA_HW_ANY) ? 0u : wanted;
    uint32_t last = (wanted == ORA_HW_ANY) ? (RP2350_IRQ_COUNT - 1u) : wanted;

    ora_plugin_type_t plugin = ora_calling_plugin();
    volatile uint8_t *own = irq_claims(plugin);
    volatile uint8_t *other = irq_claims((plugin == ORA_PLUGIN_TYPE_SYSTEM)
                                         ? ORA_PLUGIN_TYPE_USER
                                         : ORA_PLUGIN_TYPE_SYSTEM);

    uint32_t irq;
    uint32_t primask = hw_claim_lock();
    for (irq = first; irq <= last; irq++) {
        if (((FIRMWARE_IRQS >> irq) & 1u) || irq_claimed(own, irq)) {
            continue;
        }
        if (!((PER_CORE_IRQS >> irq) & 1u) && irq_claimed(other, irq)) {
            continue;
        }
        irq_claim(own, irq);
        break;
    }
    hw_claim_unlock(primask);

    if (irq > last) {
        return ORA_RESULT_IN_USE;
    }
    *instance = irq;
    return ORA_RESULT_OK;
}

// Returns 1 if plugin owns the USB reservation.  Only usb_reserve() claims
// IRQ_USBCTRL_IRQ, so a plugin with that interrupt claimed owns the
// reservation.
uint8_t usb_reserved_by(ora_plugin_type_t plugin) {
    return irq_claimed(irq_claims(plugin), IRQ_USBCTRL_IRQ);
}

SIZE_OPTIMISED
ora_result_t ora_claim_hw(ora_hw_t hw, uint32_t *instance, uint32_t flags) {
    if (hw > ORA_HW_IRQ) {
        return ORA_RESULT_NOT_SUPPORTED;
    }
    if ((instance == NULL) || (flags != 0u)) {
        return ORA_RESULT_INVALID_ARG;
    }
    if (hw == ORA_HW_IRQ) {
        return ora_claim_irq(instance);
    }

    const hw_claim_field_t *f = &hw_claim_fields[hw];
    uint32_t wanted = *instance;
    if ((wanted != ORA_HW_ANY) && (wanted >= f->count)) {
        return ORA_RESULT_INVALID_ARG;
    }
    if ((hw == ORA_HW_USB) && usb_reserved_by(ora_calling_plugin())) {
        *instance = 0u;
        return ORA_RESULT_OK;
    }

    uint32_t all = (f->count == 32u) ? 0xFFFFFFFFu : ((1u << f->count) - 1u);
    uint32_t candidates = ((wanted == ORA_HW_ANY) ? all : (1u << wanted)) << f->shift;

    uint32_t primask = hw_claim_lock();
    uint32_t claims = hw_claim_read(f);
    uint32_t free = candidates & ~claims;
    if (free != 0u) {
        hw_claim_write(f, claims | (free & -free));
    }
    hw_claim_unlock(primask);

    if (free == 0u) {
        return ORA_RESULT_IN_USE;
    }
    *instance = (uint32_t)__builtin_ctz(free) - f->shift;
    return ORA_RESULT_OK;
}

SIZE_OPTIMISED
ora_result_t ora_set_irq_enabled(ora_irq_t irq, uint8_t enable, uint32_t flags) {
    if ((irq >= RP2350_IRQ_COUNT) || (enable > 1u) || (flags != 0u)
        || !irq_claimed(irq_claims(ora_calling_plugin()), irq)) {
        return ORA_RESULT_INVALID_ARG;
    }
    ora_enable_irq(irq, enable);
    return ORA_RESULT_OK;
}

// Reserves the USB controller and its interrupt for a plugin whose header has
// set ORA_PROPERTY1_RESERVE_USB, unless the USB controller is already claimed.
// Returns ORA_ENTRY_FLAG_USB_RESERVED if this call reserved them.
SIZE_OPTIMISED
uint8_t usb_reserve(const ora_plugin_header_t *header, ora_plugin_type_t plugin) {
    if ((header == NULL) || !(header->properties1 & ORA_PROPERTY1_RESERVE_USB)) {
        return 0u;
    }

    uint8_t reserved = 0u;
    uint32_t primask = hw_claim_lock();
    if (!(RUNTIME->hw_claims & HW_CLAIM_USB)) {
        RUNTIME->hw_claims |= HW_CLAIM_USB;
        irq_claim(irq_claims(plugin), IRQ_USBCTRL_IRQ);
        reserved = ORA_ENTRY_FLAG_USB_RESERVED;
    }
    hw_claim_unlock(primask);

    return reserved;
}

STATIC_ASSERT(sizeof(RUNTIME->gpio_claims) * 8 == RP2350B_GPIO_COUNT,
              "One claim bit per GPIO");

ora_result_t ora_claim_gpio(uint32_t gpio, uint32_t flags) {
    ora_result_t result;

    if ((gpio >= MAX_GPIOS) || (flags != 0u)) {
        return ORA_RESULT_INVALID_ARG;
    }

    // A claimed GPIO is ORA_GPIO_USE_PLUGIN, which counts as busy.
    uint32_t primask = hw_claim_lock();
    if (ora_gpio_use_is_busy(ora_gpio_get_use((uint8_t)gpio))) {
        result = ORA_RESULT_IN_USE;
    } else {
        RUNTIME->gpio_claims[gpio / 8] |= (uint8_t)(1u << (gpio % 8));
        result = ORA_RESULT_OK;
    }
    hw_claim_unlock(primask);

    return result;
}

STATIC_ASSERT(PIO_CLAIM_BLOCK_0_SMS == ((1u << APIO_MAX_SMS_PER_BLOCK) - 1u),
              "One claim bit per PIO state machine");
STATIC_ASSERT((PIO_CLAIM_BLOCK_1_SMS == (PIO_CLAIM_BLOCK_0_SMS << PIO_CLAIM_SMS_SHIFT(1))) &&
              (PIO_CLAIM_BLOCK_2_SMS == (PIO_CLAIM_BLOCK_0_SMS << PIO_CLAIM_SMS_SHIFT(2))),
              "PIO state machine claim bit layout");
STATIC_ASSERT((PIO_CLAIM_BLOCK_1_GPIOBASE_16 == PIO_CLAIM_GPIOBASE_16(1)) &&
              (PIO_CLAIM_BLOCK_2_GPIOBASE_16 == PIO_CLAIM_GPIOBASE_16(2)),
              "PIO GPIOBASE bit layout");
STATIC_ASSERT(APIO_MAX_PIO_BLOCKS == (sizeof(RUNTIME->pio_instr_claims) /
                                      sizeof(RUNTIME->pio_instr_claims[0])),
              "One instruction claim word per PIO block");
STATIC_ASSERT(APIO_MAX_PIO_INSTRS == (sizeof(RUNTIME->pio_instr_claims[0]) * 8),
              "One claim bit per PIO instruction");

// pio_find_free_instrs() found no free instructions.
#define PIO_NO_FREE_INSTRS  0xFFFFFFFFu

// Finds num_instrs consecutive free instructions in a block, where claimed is
// the block's already claimed instructions, using bit N for instruction N.
// Returns the first of those instructions, or PIO_NO_FREE_INSTRS.
//
// - If wanted is an instruction number the free instructions must start at
//   wanted.
// - If wanted is ORA_PIO_INSTR_ANY the lowest-numbered free instructions are
//   found.
static uint32_t pio_find_free_instrs(uint32_t claimed, uint32_t wanted, uint32_t num_instrs) {
    if (wanted != ORA_PIO_INSTR_ANY) {
        return (claimed & pio_instr_run(wanted, num_instrs)) ? PIO_NO_FREE_INSTRS : wanted;
    }

    // Bit N of starts is set if num_instrs free instructions start at
    // instruction N.  Each shift fills the top bits with zeros, which count as
    // claimed, so a run can't extend past instruction 31.
    uint32_t free = ~claimed;
    uint32_t starts = free;
    for (uint32_t i = 1; i < num_instrs; i++) {
        starts &= free >> i;
    }
    return (starts != 0u) ? (uint32_t)__builtin_ctz(starts) : PIO_NO_FREE_INSTRS;
}

// Claim a state machine and a run of instructions in one block.  Returns
// ORA_RESULT_CONFLICT if the block's claims set the other GPIOBASE, and
// ORA_RESULT_IN_USE if it has no free state machine or run.  Called with the
// claim lock held.  Marked noinline because -O3 would otherwise make a copy
// for each block ora_claim_pio() checks.
__attribute__((noinline))
SIZE_OPTIMISED
static ora_result_t pio_claim_in_block(uint32_t block,
                                       uint32_t sm_choices,
                                       uint32_t wanted_instr,
                                       uint32_t num_instrs,
                                       ora_pio_gpiobase_t gpio_base,
                                       uint32_t *sm,
                                       uint32_t *first_instr) {
    uint32_t block_claims = RUNTIME->pio_block_claims;
    uint32_t sms = pio_block_claimed_sms(block);
    uint32_t instrs = RUNTIME->pio_instr_claims[block];
    uint8_t in_use = pio_block_in_use(block);
    uint32_t want_16 = (gpio_base == ORA_PIO_GPIOBASE_16) ? 1u : 0u;

    if (in_use && (pio_block_gpiobase(block) != gpio_base)) {
        return ORA_RESULT_CONFLICT;
    }
    uint32_t free_sms = sm_choices & ~sms;
    uint32_t first = pio_find_free_instrs(instrs, wanted_instr, num_instrs);
    if ((free_sms == 0u) || (first == PIO_NO_FREE_INSTRS)) {
        return ORA_RESULT_IN_USE;
    }

    *sm = (uint32_t)__builtin_ctz(free_sms);
    *first_instr = first;
    block_claims |= (1u << *sm) << PIO_CLAIM_SMS_SHIFT(block);
    if (!in_use) {
        if (want_16) {
            block_claims |= PIO_CLAIM_GPIOBASE_16(block);
        } else {
            block_claims &= ~PIO_CLAIM_GPIOBASE_16(block);
        }
        pio_set_gpiobase((uint8_t)block, gpio_base);
    }
    RUNTIME->pio_block_claims = (uint16_t)block_claims;
    RUNTIME->pio_instr_claims[block] = instrs | pio_instr_run(first, num_instrs);
    return ORA_RESULT_OK;
}

SIZE_OPTIMISED
ora_result_t ora_claim_pio(uint32_t *block,
                           uint32_t *sm,
                           uint32_t *first_instr,
                           uint32_t num_instrs,
                           ora_pio_gpiobase_t gpio_base,
                           uint32_t flags) {
    if ((block == NULL) || (sm == NULL) || (first_instr == NULL) || (flags != 0u)) {
        return ORA_RESULT_INVALID_ARG;
    }
    if ((num_instrs == 0u) || (num_instrs > APIO_MAX_PIO_INSTRS)) {
        return ORA_RESULT_INVALID_ARG;
    }
    if ((gpio_base != ORA_PIO_GPIOBASE_0) && (gpio_base != ORA_PIO_GPIOBASE_16)) {
        return ORA_RESULT_INVALID_ARG;
    }
    uint32_t wanted_block = *block;
    uint32_t wanted_sm = *sm;
    uint32_t wanted_instr = *first_instr;
    if (wanted_block == ORA_PIO_BLOCK_ANY) {
        if ((wanted_sm != ORA_PIO_SM_ANY) || (wanted_instr != ORA_PIO_INSTR_ANY)) {
            return ORA_RESULT_INVALID_ARG;
        }
    } else if (wanted_block >= APIO_MAX_PIO_BLOCKS) {
        return ORA_RESULT_INVALID_ARG;
    }
    if ((wanted_sm != ORA_PIO_SM_ANY) && (wanted_sm >= APIO_MAX_SMS_PER_BLOCK)) {
        return ORA_RESULT_INVALID_ARG;
    }
    if ((wanted_instr != ORA_PIO_INSTR_ANY) &&
        (wanted_instr > (APIO_MAX_PIO_INSTRS - num_instrs))) {
        return ORA_RESULT_INVALID_ARG;
    }

    uint32_t sm_choices = (wanted_sm == ORA_PIO_SM_ANY)
        ? PIO_CLAIM_BLOCK_0_SMS : (1u << wanted_sm);
    uint32_t claimed_sm = 0;
    uint32_t claimed_instr = 0;
    ora_result_t result;
    uint32_t b;

    uint32_t primask = hw_claim_lock();
    if (wanted_block != ORA_PIO_BLOCK_ANY) {
        b = wanted_block;
        result = pio_claim_in_block(b, sm_choices, wanted_instr, num_instrs,
                                    gpio_base, &claimed_sm, &claimed_instr);
    } else {
        // Skip any block the claim can't use, including one with the other
        // GPIOBASE.
        result = ORA_RESULT_IN_USE;
        for (b = 0; (b < APIO_MAX_PIO_BLOCKS) && (result != ORA_RESULT_OK); b++) {
            result = pio_claim_in_block(b, sm_choices, wanted_instr, num_instrs,
                                        gpio_base, &claimed_sm, &claimed_instr);
        }
        b--;
        if (result != ORA_RESULT_OK) {
            result = ORA_RESULT_IN_USE;
        }
    }
    hw_claim_unlock(primask);

    if (result == ORA_RESULT_OK) {
        *block = b;
        *sm = claimed_sm;
        *first_instr = claimed_instr;
    }
    return result;
}

// Plugin claims can't be released.
void pio_release(uint8_t block, uint8_t sm, uint8_t first_instr, uint8_t num_instrs) {
    uint32_t primask = hw_claim_lock();
    RUNTIME->pio_block_claims &= (uint16_t)~((1u << sm) << PIO_CLAIM_SMS_SHIFT(block));
    RUNTIME->pio_instr_claims[block] &= ~pio_instr_run(first_instr, num_instrs);
    hw_claim_unlock(primask);
}

// Both plugins can set up the address monitor at once.  Only the first call
// records its state machines.
uint8_t addr_monitor_pio_record(uint8_t addr_monitor_pio) {
    uint32_t primask = hw_claim_lock();
    uint8_t recorded = (RUNTIME->addr_monitor_pio == ADDR_MONITOR_PIO_NONE);
    if (recorded) {
        RUNTIME->addr_monitor_pio = addr_monitor_pio;
    }
    hw_claim_unlock(primask);
    return recorded;
}

void *ora_fn_lookup(api_id_t id) {
    switch (id) {
        case ORA_ID_REBOOT_BOOTSEL:
            return ora_reboot_bootsel;
        case ORA_ID_ALLOC:
            return ora_alloc;
        case ORA_ID_LOG:
            return ora_log;
        case ORA_ID_ERR_LOG:
            return ora_err_log;
        case ORA_ID_DEBUG_LOG:
            return ora_debug_log;
        case ORA_ID_GET_FREE_MEM:
            return plugin_get_free_mem;
        case ORA_ID_SET_STATUS_LED:
            return ora_set_status_led;
        case ORA_ID_SETUP_USB:
            return ora_setup_usb;
        case ORA_ID_SETUP_ADC:
            return ora_setup_adc;
        case ORA_ID_REGISTER_IRQ:
            return ora_register_irq;
        case ORA_ID_SET_PLUGIN_CONTEXT:
            return ora_set_plugin_context;
        case ORA_ID_GET_PLUGIN_CONTEXT:
            return ora_get_plugin_context;
        case ORA_ID_GET_SYSCLK_MHZ:
            return ora_get_sysclk_mhz;
        case ORA_ID_ENABLE_IRQ:
            return ora_enable_irq;
        case ORA_ID_GET_CLKREF_MHZ:
            return ora_get_clkref_mhz;
        case ORA_ID_GET_PLUGIN_UPTIME_MS:
            return ora_get_plugin_uptime_ms;
        case ORA_ID_GET_CHIP_SIZE_FROM_TYPE:
            return ora_get_chip_size_from_type;
        case ORA_ID_IS_PIN_OUTPUT:
            return ora_is_pin_output;
        case ORA_ID_GET_DATA_PIN_NUMS:
            return ora_get_data_pin_nums;
        case ORA_ID_SETUP_ADDRESS_MONITOR:
            return ora_setup_address_monitor;
        case ORA_ID_MAP_ADDR_TO_PHYS:
            return ora_map_addr_to_phys;
        case ORA_ID_MAP_DATA_TO_PHYS:
            return ora_map_data_to_phys;
        case ORA_ID_DEMANGLE_ADDR:
            return ora_demangle_addr;
        case ORA_ID_DEMANGLE_OBSERVED_ADDR:
            return ora_demangle_observed_addr;
        case ORA_ID_GET_UNOBSERVED_ADDR_BITS:
            return ora_get_unobserved_addr_bits;
        case ORA_ID_INIT_KNOCK:
            return ora_init_knock;
        case ORA_ID_WAIT_FOR_KNOCK:
            return ora_wait_for_knock;
        case ORA_ID_REPROGRAM_RAM_ROM_SLOT:
            return ora_reprogram_ram_rom_slot;
        case ORA_ID_START_ADDRESS_MONITOR:
            return ora_start_address_monitor;
        case ORA_ID_GET_ADDRESS_MONITOR_RING_WRITE_POS:
            return ora_get_address_monitor_ring_write_pos;
        case ORA_ID_GET_RAM_SLOT_COUNT:
            return ora_get_ram_slot_count;
        case ORA_ID_GET_RAM_SLOT_INFO:
            return ora_get_ram_slot_info;
        case ORA_ID_GET_ACTIVE_RAM_SLOT:
            return ora_get_active_ram_slot;
        case ORA_ID_SET_ACTIVE_RAM_SLOT:
            return ora_set_active_ram_slot;
        case ORA_ID_GET_FLASH_SLOT_COUNT:
            return ora_get_flash_slot_count;
        case ORA_ID_GET_FLASH_SLOT_INFO:
            return ora_get_flash_slot_info;
        case ORA_ID_GET_FLASH_SLOT_EXT_INFO:
            return ora_get_flash_slot_ext_info;
        case ORA_ID_COPY_FLASH_SLOT_TO_RAM_SLOT:
            return ora_copy_flash_slot_to_ram_slot;
        case ORA_ID_GET_DEVICE_VERSION:
            return ora_get_device_version;
        case ORA_ID_DEMANGLE_DATA:
            return ora_demangle_data;
        case ORA_ID_ENTER_EXCLUSIVE_MODE:
            return ora_enter_exclusive_mode;
        case ORA_ID_EXIT_EXCLUSIVE_MODE:
            return ora_exit_exclusive_mode;
        case ORA_ID_YIELD:
            return ora_yield;
        case ORA_ID_READ_RAM_ROM_SLOT:
            return ora_read_ram_rom_slot; 

        case ORA_ID_GET_METADATA_STR:
            return ora_get_metadata_str;
        case ORA_ID_GET_METADATA_UINT:
            return ora_get_metadata_uint;
        case ORA_ID_LED_SET:
            return ora_led_set;
        case ORA_ID_LED_GET:
            return ora_led_get;
        case ORA_ID_GET_METADATA_UINT_AT:
            return ora_get_metadata_uint_at;

        case ORA_ID_GPIO_SET:
            return ora_gpio_set;
        case ORA_ID_GPIO_QUERY:
            return ora_gpio_query;

        case ORA_ID_LOG_OPEN_WRITE:
            return ora_log_open_write;
        case ORA_ID_LOG_WRITE:
            return ora_log_write;
        case ORA_ID_LOG_CLOSE_WRITE:
            return ora_log_close_write;
        case ORA_ID_LOG_OPEN_READ:
            return ora_log_open_read;
        case ORA_ID_LOG_READ:
            return ora_log_read;
        case ORA_ID_LOG_CLOSE_READ:
            return ora_log_close_read;
        case ORA_ID_LOG_QUERY:
            return ora_log_query;

        case ORA_ID_GET_COMPILE_OPTION_UINT:
            return ora_get_compile_option_uint;
        case ORA_ID_GET_COMPILE_OPTION_STR:
            return ora_get_compile_option_str;
        case ORA_ID_LOG_CATEGORY_ENABLED:
            return ora_log_category_enabled;

        case ORA_ID_FIRMWARE_STATE_QUERY:
            return ora_firmware_state_query;
        case ORA_ID_SET_STANDBY:
            return ora_set_standby;
        case ORA_ID_GET_COMMISSIONING_VALUE:
            return ora_get_commissioning_value;

        case ORA_ID_REBOOT:
            return ora_reboot;
        case ORA_ID_GET_FLASH_SLOT_ADDR:
            return ora_get_flash_slot_addr;
        case ORA_ID_GET_COMMISSIONING_INSTANCE:
            return ora_get_commissioning_instance;
        case ORA_ID_ALLOC_MEM:
            return ora_alloc_mem;
        case ORA_ID_GET_PEER_DATA:
            return ora_get_peer_data;
        case ORA_ID_CLAIM_HW:
            return ora_claim_hw;
        case ORA_ID_SET_IRQ_ENABLED:
            return ora_set_irq_enabled;
        case ORA_ID_CLAIM_GPIO:
            return ora_claim_gpio;
        case ORA_ID_CLAIM_PIO:
            return ora_claim_pio;
        case ORA_ID_CHECK_FLASH_SLOT:
            return ora_check_flash_slot;
        case ORA_ID_SET_ACTIVE_RAM_SLOT_EXT:
            return ora_set_active_ram_slot_ext;
        case ORA_ID_SET_ROM_SLOT_INDEX:
            return ora_set_rom_slot_index;

        // Deprecated functions
        case ORA_ID_GET_FIRMWARE_INFO:
        case ORA_ID_GET_RUNTIME_INFO:
        default:
            return NULL;
    }
}

#if REAL_HARDWARE
static char *usb_dpram_log(void) {
    return (char *)(uintptr_t)USB_DPRAM_LOG_ADDR;
}
#else // !REAL_HARDWARE
static char *usb_dpram_log(void) {
    return stub_usb_dpram_log();
}
#endif // REAL_HARDWARE

static uint8_t launch_log_move(uint8_t entry_flags) {
    if (!(entry_flags & ORA_ENTRY_FLAG_EXCLUSIVE_SERIAL_IN)) {
        return 0;
    }

    if (!onerom_rtt_move_log(usb_dpram_log(), USB_DPRAM_LOG_SIZE)) {
        return 0;
    }
    RUNTIME->firmware_flags |= FIRMWARE_FLAG_LOG_IN_UP1;
    return 1;
}

uint8_t launch_usb_dpram(uint8_t entry_flags) {
    // After a warm reboot the USB controller can hold old state.  It is reset
    // before the log and the pool use USB DPRAM because a reset interrupts
    // access to USB DPRAM.
    usb_controller_reset_and_release();

    uint8_t moved = launch_log_move(entry_flags);
    usb_dpram_pool_init();
    launch_log_channels();
    return moved;
}

// MUST be kept in sync with the values in plugin.ld and changing them forces
// a change to the plugin version.
static const ora_entry_args_t system_plugin_args = {
    .core = ORA_CORE_1,
    .static_ram_base = 0x20081000,
    .static_ram_size = 0x800,
    .stack_top = 0x20081C00,
    .stack_size = 0x400,
};
// Note this arbitrarily splits the available 0x400 bytes in half, with one
// half for static RAM and the other half for stack - it's up to the plugin to
// manage.
static const ora_entry_args_t user_plugin_args = {
    .core = ORA_CORE_0,
    .static_ram_base = 0x20081C00,
    .static_ram_size = 0x200,
    .stack_top = 0x20082000,
    .stack_size = 0x200,
};
#define ENTRY_FLAGS_ALL (ORA_ENTRY_FLAG_EXCLUSIVE_SERIAL_IN | ORA_ENTRY_FLAG_USB_RESERVED)

// Built at launch, in a frame that doesn't return, as boot_slot is known only
// at boot.
void plugin_entry_args(
    ora_plugin_type_t plugin_type,
    uint8_t entry_flags,
    uint8_t boot_slot,
    ora_entry_args_t *args_out
) {
    *args_out = (plugin_type == ORA_PLUGIN_TYPE_SYSTEM) ? system_plugin_args
                                                       : user_plugin_args;
    args_out->flags = (entry_flags & ENTRY_FLAGS_ALL) | ORA_ENTRY_FLAG_BOOT_SLOT;
    args_out->boot_slot = boot_slot;
}

SIZE_OPTIMISED
const ora_plugin_header_t *system_plugin_to_launch(void) {
    if ((METADATA->rom_slot_count < 1) ||
        (METADATA->rom_slots[0].slot_type != ROM_SLOT_TYPE_PLUGIN_SYSTEM)) {
        return NULL;
    }

    const onerom_rom_slot_t *set0 = &METADATA->rom_slots[0];
    if (!check_plugin_valid(set0, ORA_PLUGIN_TYPE_SYSTEM, 0)) {
        ERR("Invalid system plugin");
        return NULL;
    }

    const char *filename = set0->roms[0]->filename;
    if (filename != NULL) {
        LOG("Launching system plugin: %s", filename);
    } else {
        LOG("Launching system plugin");
    }
    return (const ora_plugin_header_t *)(uintptr_t)set0->data;
}

SIZE_OPTIMISED
const ora_plugin_header_t *user_plugin_to_launch(uint8_t system_launched) {
    if ((METADATA->rom_slot_count < 2) ||
        (METADATA->rom_slots[1].slot_type != ROM_SLOT_TYPE_PLUGIN_USER)) {
        return NULL;
    }

    const onerom_rom_slot_t *set1 = &METADATA->rom_slots[1];
    if (!check_plugin_valid(set1, ORA_PLUGIN_TYPE_USER, 1)) {
        ERR("Invalid user plugin");
        return NULL;
    }
    if (!system_launched) {
        ERR("No valid system plugin - user plugin not started");
        return NULL;
    }

    const ora_plugin_header_t *user = (const ora_plugin_header_t *)(uintptr_t)set1->data;
    const ora_plugin_header_t *system = system_plugin_to_start();
    if ((system != NULL) && usb_controller_dpram_clash(system, user)) {
        ERR("Both plugins reserve USB controller DPRAM - user plugin not started");
        return NULL;
    }
    if ((system != NULL) && log_channels_unavailable(system, user)) {
        ERR("No USB DPRAM for log channels - user plugin not started");
        return NULL;
    }

    const char *filename = set1->roms[0]->filename;
    if (filename != NULL) {
        LOG("Launching user plugin: %s", filename);
    } else {
        LOG("Launching user plugin");
    }
    return user;
}

// The part of plugin launch before the plugins run, while core 0 is in
// firmware code and core 1 isn't running.  Separate from ora_launch_plugins()
// for a test build to run.  Returns the plugins' entry flags.
//
// - OTP is made read-only before any plugin runs.
// - The timer is started, and ora_get_plugin_uptime_ms() measures from here.
// - clk_peri is started here, not before serving, to avoid delaying serving.
// - The RGB LED's PIO state machine is claimed before any plugin can claim PIO.
SIZE_OPTIMISED
uint8_t launch_prepare(void) {
    otp_lock();
    onerom_rtt_plugins_init();
    DEBUG("Init timer");
    setup_timer0();
    setup_clk_peri();
    pio_led_launch();

    uint8_t entry_flags = plugin_entry_flags();
    launch_usb_dpram(entry_flags);
    return entry_flags;
}

#if !defined(TEST_BUILD)
static void fifo_drain(void) {
    while (SIO_FIFO_ST & 1u)
        (void)SIO_FIFO_RD;
}

static void fifo_push_blocking(uint32_t val) {
    while (!(SIO_FIFO_ST & 2u))
        ;
    SIO_FIFO_WR = val;

    // Wake up core 1 if it's in WFE waiting for data
    __asm volatile ("sev");
}

static uint32_t fifo_pop_blocking(void) {
    while (!(SIO_FIFO_ST & 1u))
        ;
    return SIO_FIFO_RD;
}

static void reset_core1(void) {
    // Hard reset core 1
    PSM_FRCE_OFF_SET = PSM_PROC1_BIT;
    // Read back to confirm and fence any store buffering
    while (!(PSM_FRCE_OFF & PSM_PROC1_BIT))
        ;

    // Bring core 1 out of reset - its bootrom will drain its FIFO
    // then push a 0 to tell us it's ready
    PSM_FRCE_OFF_CLR = PSM_PROC1_BIT;

    // Wait for core 1 bootrom ready signal
    uint32_t value = fifo_pop_blocking();
    if (value != 0) {
        ERR("Unexpected value from core 1 bootrom: 0x%08lx", (unsigned long)value);
    }
}

ora_result_t ora_yield(uint8_t *was_paused_out);

static void core1_main(void) {
    // Enable hard FP support
    SCB_CPACR |= SCB_CPACR_ENABLE_FP;
    __asm volatile ("dsb");
    __asm volatile ("isb");

    DEBUG("Core 1 started");

    // TIMER0_IRQ_1 is the LED frame interrupt.  It is taken on this core so
    // it doesn't use the user plugin's stack on core 0.
    NVIC_ISER0 = (1u << IRQ_TIMER0_IRQ_1);

    uint32_t core1_plugin_entry = fifo_pop_blocking();
    uint8_t entry_flags = (uint8_t)fifo_pop_blocking();
    core1_plugin_entry |= 1;
    ora_plugin_entry_t entry = (ora_plugin_entry_t)(uintptr_t)core1_plugin_entry;
    ora_entry_args_t args;
    plugin_entry_args(ORA_PLUGIN_TYPE_SYSTEM, entry_flags,
                      RUNTIME->boot_slot_index, &args);
    DEBUG("Core 1 launching plugin at 0x%08lx", (unsigned long)core1_plugin_entry);
    entry(ora_fn_lookup, ORA_PLUGIN_TYPE_SYSTEM, &args);

    ERR("System plugin returned unexpectedly");
    while (1) {
        ora_yield(NULL);
    }
}

extern uint32_t _Min_Stack_Size;
extern uint32_t _estack;

// Paint core 1's stack with a known value to make it easier to detect stack
// usage
void paint_stack_core1(void) {
    uint32_t stack_top = (uint32_t)&_estack;
    uint8_t paint_val = 0x55;
    uint32_t total_stack_size = (uint32_t)&_Min_Stack_Size;
    uint32_t core1_stack_size = total_stack_size / 2;
    uint32_t core1_stack_bottom = stack_top - total_stack_size;
    uint32_t core1_stack_top = core1_stack_bottom + core1_stack_size;
    DEBUG("Painting core 1 stack from 0x%08lx to 0x%08lx with 0x%02x",
          (unsigned long)core1_stack_bottom, (unsigned long)core1_stack_top,
          paint_val);
    for (uint32_t addr = core1_stack_bottom; addr < core1_stack_top; addr++) {
        ((uint8_t *)addr)[0] = paint_val;
    }
}
// Implemented in assembly, as this function clears this core's free stack.
void __attribute__((naked)) paint_stack_core0(void) {
    __asm volatile (
        "ldr  r0, =_estack          \n"  // r0 = top of all stack (_estack addr is the value)
        "ldr  r1, =_Min_Stack_Size  \n"  // r1 = total stack size (linker symbol addr is the value)
        "lsr  r1, r1, #1            \n"  // r1 = core 0 stack size (half of total)
        "sub  r2, r0, r1            \n"  // r2 = core 0 stack bottom (top - size)
        "mov  r3, sp                \n"  // r3 = current SP (caller's frame fully established)
        "movs r0, #0x33             \n"  // r0 = paint value
        "1:                         \n"  // loop start
        "cmp  r2, r3                \n"  // have we reached SP?
        "bhs  2f                    \n"  // if addr >= SP, done
        "strb r0, [r2]              \n"  // paint byte at addr
        "adds r2, r2, #1            \n"  // advance addr
        "b    1b                    \n"  // loop
        "2:                         \n"  // done
        "bx   lr                    \n"  // return
    );
}

void launch_core1(ora_plugin_entry_t plugin_entry, uint8_t entry_flags) {
    uint32_t core1_stack_top = (uint32_t)&_estack - 1024;

    // Paint core 1's stack
    paint_stack_core1();

    // Reset core 1
    DEBUG("Resetting core 1");
    reset_core1();

    uint32_t cmd_sequence[] = {
        0,
        0,
        1,
        SCB_VTOR,   // Share vector table with core 0
        core1_stack_top,
        (uint32_t)(uintptr_t)core1_main | 1, // Set thumb bit
    };

    uint32_t seq = 0;
    uint32_t count = sizeof(cmd_sequence) / sizeof(cmd_sequence[0]);

    do {
        uint32_t cmd = cmd_sequence[seq];
        if (!cmd) {
            fifo_drain();
            __asm volatile ("sev");
        }
        fifo_push_blocking(cmd);
        uint32_t response = fifo_pop_blocking();
        seq = (cmd == response) ? seq + 1 : 0;
    } while (seq < count);

    uint32_t entry = (uint32_t)(uintptr_t)plugin_entry | 1; // Set thumb bit
    fifo_push_blocking(entry);
    fifo_push_blocking(entry_flags);
}

SIZE_OPTIMISED
__attribute__((noinline)) ora_plugin_entry_t launch_plugins_inner(
    uint8_t *launched_plugins,
    uint8_t entry_flags
) {
    *launched_plugins = 0;

    // Launch any available system plugin on core 1
    const ora_plugin_header_t *system = system_plugin_to_launch();
    if (system != NULL) {
        launch_core1(system->entry,
                     entry_flags | usb_reserve(system, ORA_PLUGIN_TYPE_SYSTEM));
        *launched_plugins |= 1u;
    }

    // Launch any available user plugin on core 0 (this core)
    const ora_plugin_header_t *user = user_plugin_to_launch(system != NULL);
    if (user == NULL) {
        return NULL;
    }
    usb_reserve(user, ORA_PLUGIN_TYPE_USER);

    paint_stack_core0();

    // Set thumb bit
    uint32_t entry_addr = (uint32_t)(uintptr_t)user->entry | 1;
    return (ora_plugin_entry_t)(uintptr_t)entry_addr;
}

SIZE_OPTIMISED
void ora_launch_plugins(void) {
    uint8_t entry_flags = launch_prepare();
    uint8_t launched_plugins = 0;
    ora_plugin_entry_t core0_entry = launch_plugins_inner(&launched_plugins, entry_flags);

    // Set before the user plugin's entry, which doesn't return.
    set_firmware_states(FIRMWARE_STATE_PLUGINS_STARTED);

    // We launch the user plugin from this outer function in order to save as
    // much stack space as possible.  This function's frame comes out of the
    // user plugin's stack.
    if (core0_entry != NULL) {
        if (usb_reserved_by(ORA_PLUGIN_TYPE_USER)) {
            entry_flags |= ORA_ENTRY_FLAG_USB_RESERVED;
        }
        ora_entry_args_t args;
        plugin_entry_args(ORA_PLUGIN_TYPE_USER, entry_flags, RUNTIME->boot_slot_index, &args);
        core0_entry(ora_fn_lookup, ORA_PLUGIN_TYPE_USER, &args);
        ERR("User plugin returned unexpectedly");
    }

    if (launched_plugins &= 1u) {
        // No user plugin, so just yield to the system plugin forever.
        while (1) {
            ora_yield(NULL);
        }
    }

    // No system plugin, no need to yield, just return.
}

void irq_handler_timer0_irq_0(void) {
    if (RUNTIME->timer0_irq_0_handler) {
        ora_irq_handler_t handler = (ora_irq_handler_t)RUNTIME->timer0_irq_0_handler;
        handler();
    }
}

void irq_handler_timer0_irq_1(void) {
    // The alarm is one-shot: acknowledging it here and re-arming inside the
    // frame is what makes the next one land when the next LED needs it.
    TIMER0_INTR = TIMER0_INT_ALARM1;
    pio_led_frame();
}

// The interrupt that triggered the handler from IPSR's exception number.
static uint32_t irq_active(void) {
    uint32_t ipsr;
    __asm volatile ("mrs %0, ipsr" : "=r" (ipsr));
    return (ipsr & 0x1FFu) - 16u;
}

// Calls the interrupt handler of the plugin on this core if that plugin claimed
// this interrupt and has a handler.  Returns 0 if the handler wasn't called.
static uint8_t irq_to_plugin(uint32_t irq) {
    ora_plugin_type_t plugin = ora_calling_plugin();
    if (!irq_claimed(irq_claims(plugin), irq)) {
        return 0;
    }

    // Interrupt claims exist only for a plugin that has been launched, so its
    // slot contains a valid plugin header.
    const ora_plugin_header_t *header =
        (const ora_plugin_header_t *)(uintptr_t)METADATA->rom_slots[plugin].data;
    if (header->irq_handler == NULL) {
        return 0;
    }
    header->irq_handler((ora_irq_t)irq);
    return 1;
}

void irq_handler_plugin(void) {
    uint32_t irq = irq_active();
    if (!irq_to_plugin(irq)) {
        ora_enable_irq((ora_irq_t)irq, 0);
    }
}

void irq_handler_usbctrl_irq(void) {
    if (RUNTIME->usbctrl_irq_handler) {
        ora_irq_handler_t handler = (ora_irq_handler_t)RUNTIME->usbctrl_irq_handler;
        handler();
    } else {
        irq_handler_plugin();
    }
}

// IO_IRQ_BANK0 handler, on either core.  On core 0, vbus_connect_handler()
// enters the bootloader if the VBUS interrupt fired.  If irq_to_plugin()
// doesn't call a plugin handler, every GPIO interrupt that fired is stopped,
// with one write for each kind of interrupt:
// - acknowledging stops an edge interrupt
// - disabling stops a level interrupt
// - clearing the force bit stops a forced interrupt
SIZE_OPTIMISED
void irq_handler_io_bank0(void) {
    uint32_t core = SIO_CPUID;
    if (core == 0u) {
        vbus_connect_handler();
    }
    if (irq_to_plugin(IRQ_IO_IRQ_BANK0)) {
        return;
    }

    // When VBUS detection is enabled, the loop below skips the VBUS pin.  If
    // the VBUS pin's interrupt fired after vbus_connect_handler() checked,
    // this handler runs again immediately, and vbus_connect_handler() enters
    // the bootloader.
    uint32_t vbus_reg = IO_BANK0_INT_REG_COUNT;
    uint32_t vbus_bit = 0u;
    if ((core == 0u) && (RUNTIME->firmware_flags & FIRMWARE_FLAG_VBUS_DETECT)) {
        vbus_reg = HW->gpio_vbus / 8u;
        vbus_bit = 1u << (((HW->gpio_vbus % 8u) * 4u) + 3u);
    }
    for (uint32_t ii = 0; ii < IO_BANK0_INT_REG_COUNT; ii++) {
        uint32_t fired = IO_BANK0_PROC_INTS(core, ii);
        if (ii == vbus_reg) {
            fired &= ~vbus_bit;
        }
        IO_BANK0_PROC_INTE(core, ii) &= ~fired;
        IO_BANK0_PROC_INTF(core, ii) &= ~fired;
        IO_BANK0_INTR(ii) = fired;
    }
}

#endif // !TEST_BUILD
