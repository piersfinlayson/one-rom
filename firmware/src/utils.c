// One ROM utils

// Copyright (C) 2025 Piers Finlayson <piers@piers.rocks>
//
// MIT License

#include "include.h"

// This function checks the state of the image select pins, and returns an
// integer value, as if the sel pins control bit 0, 1, 2, 3, etc in order of
// that integer.  The first sel pin in the array is bit 0, the second bit 1, 
// etc.
uint32_t check_sel_pins(uint32_t *sel_mask) {
    uint32_t num_sel_pins, sel_value;
    uint64_t orig_sel_mask, gpio_value, sel_flip_bits;
    uint8_t reserved = onerom_metadata_header_reserved_sel_pins(METADATA);

    // Setup the pins first.  Do this first to allow any pull-ups to settle
    // before reading.
    num_sel_pins = setup_sel_pins(reserved, &orig_sel_mask, &sel_flip_bits);
    if (num_sel_pins == 0) {
        DEBUG("No image select pins");
        disable_sel_pins(reserved);
        *sel_mask = 0;
        return 0;
    }

    // Read the actual GPIO value, masked appropriately
    gpio_value = get_sel_value(orig_sel_mask, sel_flip_bits);

    // SEGGER doesn't cope well with 64-bit values, so split into two 32-bit
    // parts for logging
    DEBUG("Sel GPIO val: 0x%08lX%08lX #: %lu mask 0x%08lX%08lX", 
        (uint32_t)(gpio_value >> 32), (uint32_t)gpio_value,
        (unsigned long)num_sel_pins,
        (uint32_t)(orig_sel_mask >> 32), (uint32_t)orig_sel_mask);

    disable_sel_pins(reserved);

    // Now turn the GPIO value into a SEL value, with the bits consecutive
    // starting from bit 0, based on which pin the SEL value is.  At the same
    // time we have to update sel_mask, to match.  This gives us an integer
    // which can be used as an index into the rom set
    *sel_mask = 0;
    sel_value = 0;
    for (int ii = 0; ii < MAX_IMG_SEL_PINS; ii++) {
        uint8_t pin = HW->gpio_sel[ii];
        if ((pin < MAX_GPIOS) && !(reserved & (1 << ii))) {
            if (gpio_value & (1ULL << pin)) {
                sel_value |= (1 << ii);
            }
            *sel_mask |= (1ULL << ii);
        }
    }

    DEBUG("Sel value: 0x%08lX mask: 0x%08lX", sel_value, *sel_mask);

    // Store the value of the pins
    RUNTIME->image_sel = sel_value;

    return sel_value;
}

// Set the data pins' slew rate and drive strength in runtime info.  The slot's
// value overrides the header's.  The default replaces a value that isn't set or
// isn't recognised.
static void set_data_slew_drive(const onerom_rom_slot_t *slot) {
    uint8_t slew = DATA_SLEW_NOT_SET;
    uint8_t drive = DATA_DRIVE_NOT_SET;

    const onerom_firmware_overrides_t *overrides = slot->firmware_overrides;
    if ((overrides != NULL) && (overrides != (void*)0xFFFFFFFF)) {
        onerom_override_states_t states =
            onerom_firmware_overrides_override_states(METADATA, overrides);
        slew = (states & OVERRIDE_DATA_SLEW) >> OVERRIDE_DATA_SLEW_SHIFT;
        drive = (states & OVERRIDE_DATA_DRIVE) >> OVERRIDE_DATA_DRIVE_SHIFT;
    }

    onerom_data_slew_drive_t global = onerom_metadata_header_data_slew_drive(METADATA);
    if (slew == DATA_SLEW_NOT_SET) {
        slew = (global & DATA_SLEW_DRIVE_SLEW) >> DATA_SLEW_DRIVE_SLEW_SHIFT;
    }
    if (drive == DATA_DRIVE_NOT_SET) {
        drive = (global & DATA_SLEW_DRIVE_DRIVE) >> DATA_SLEW_DRIVE_DRIVE_SHIFT;
    }

    if (slew != DATA_SLEW_SLOW) {
        slew = DATA_SLEW_FAST;
    }
    if ((drive < DATA_DRIVE_2MA) || (drive > DATA_DRIVE_12MA)) {
        drive = DATA_DRIVE_8MA;
    }
    RUNTIME->data_slew_drive = (slew << DATA_SLEW_DRIVE_SLEW_SHIFT) |
        (drive << DATA_SLEW_DRIVE_DRIVE_SHIFT);
}

// Read in firmware overrides from the selected ROM set
void process_firmware_overrides(const onerom_rom_slot_t *slot) {
    const onerom_firmware_overrides_t *overrides = slot->firmware_overrides;
    if ((overrides != NULL) && (overrides != (void*)0xFFFFFFFF)) {
        if (overrides->override_present[0] & (1 << 2)) {
            RUNTIME->fire_freq = overrides->fire_freq;
            LOG("Fire freq override: %d", RUNTIME->fire_freq);
        }
        if (overrides->override_present[0] & (1 << 3)) {
            RUNTIME->overclock_enabled = overrides->override_value[0] & (1 << 1) ? 1 : 0;
            LOG("Fire overclock override: %d", RUNTIME->overclock_enabled);
        }
        if (overrides->override_present[0] & (1 << 4)) {
            RUNTIME->fire_vreg = overrides->fire_vreg;
            LOG("Fire VREG override: %d", RUNTIME->fire_vreg);
        }
        if (overrides->override_present[0] & (1 << 5)) {
            RUNTIME->status_led_enabled = overrides->override_value[0] & (1 << 2) ? 1 : 0;
            LOG("Status LED override: %d", RUNTIME->status_led_enabled);
        }
        if (overrides->override_present[0] & (1 << 6)) {
            RUNTIME->swd_enabled = overrides->override_value[0] & (1 << 3) ? 1 : 0;
            LOG("SWD enabled override: %d", RUNTIME->swd_enabled);
        }

        onerom_override_states_t states =
            onerom_firmware_overrides_override_states(METADATA, overrides);
        if (((states & OVERRIDE_STANDBY) >> OVERRIDE_STANDBY_SHIFT) == OVERRIDE_STATE_ON) {
            RUNTIME->firmware_flags |= FIRMWARE_FLAG_STANDBY;
            LOG("Standby override");
        }
    }

    set_data_slew_drive(slot);
}

// Checks for minimal metadata presence and validity.
//
// If this function returns non-zero, subsequent code can assume the top-level
// metadata structure is present and valid, as are hardware_info and
// firmware_config and can be read from safely.
uint8_t metadata_valid(void) {
    // Check if the metadata structure exists
    if (METADATA == NULL || METADATA == (void*)0xFFFFFFFF) {
        return 0;
    }

    if (METADATA->turbo_boot) {
        return 1;
    }

    // Make sure the header is as expected.  Pre-v0.7.0 metadata carries
    // different magic, so this is what separates the two.
    for (int ii = 0; ii < 16; ii++) {
        if (METADATA->magic[ii] != ONEROM_METADATA_MAGIC[ii]) {
            return 0;
        }
    }

    // The generation is deliberately not a gate.  Whichever way the metadata
    // and the firmware differ in age, every field this firmware knows is
    // readable, so refusing would mean not serving at all.

    // Make sure the hardware info pointer is valid
    if (HW == NULL || HW == (void*)0xFFFFFFFF) {
        return 0;
    }

    // Make sure the firmware config pointer is valid
    if (FW == NULL || FW == (void*)0xFFFFFFFF) {
        return 0;
    }

    // Check we have a hardware revision string
    if (HW->hw_rev == NULL || HW->hw_rev == (void*)0xFFFFFFFF) {
        return 0;
    }
    LOG("Board: %s", HW->hw_rev);

    if (HW->rp235x != RUNTIME->rp235x) {
        ERR("Runtime RP235X %c vs metadata %c", RUNTIME->rp235x == RP235XA ? 'A' : 'B', HW->rp235x ? 'A' : 'B');
        return 0;
    }
    LOG("MCU: RP235X%c", RUNTIME->rp235x == RP235XA ? 'A' : 'B');

    return 1;
}

void update_runtime_from_metadata(void) {
    RUNTIME->swd_enabled = METADATA->swd_enabled;
    RUNTIME->boot_logging = METADATA->boot_logging;
}

#if REAL_HARDWARE
void limp_mode(limp_mode_pattern_t pattern) {
    LOG("Limp mode %d", pattern);

    RUNTIME->limp_mode = pattern;

    uint32_t on_time, off_time;

    // Force the status LED on so the limp-mode error pattern is visible, even
    // if it was disabled by a per-slot firmware override.  blink_pattern()
    // gates on status_led_enabled, so the flag must be set, not just the pin.
    if (!RUNTIME->status_led_enabled) {
        DEBUG("Enabled status LED");
        RUNTIME->status_led_enabled = 1;
        setup_status_led();
    }

    if (pattern >= NUM_LIMP_MODE_PATTERNS) {
        DEBUG("!!! Invalid limp mode pattern");
        pattern = LIMP_MODE_NONE;
    }

    on_time = limp_mode_patterns[pattern].on_time;
    off_time = limp_mode_patterns[pattern].off_time;

    while (1) {
        blink_pattern(on_time, off_time, 1);
    }
}
#endif // REAL_HARDWARE

//
// Functions to handle copying functions to and executing them from RAM
//

#if !defined(REAL_HARDWARE)
// Copies a function from flash to RAM
void copy_func_to_ram(void (*fn)(void), uint32_t ram_addr, size_t size) {
    // Copy the function to RAM
    memcpy((void*)ram_addr, (void*)((uint32_t)fn & ~1), size);
}

void execute_ram_func(uint32_t ram_addr) {
    // Execute the function in RAM
    void (*ram_func)() = (void(*)(void))(ram_addr | 1);
    ram_func();
}
#endif // REAL_HARDWARE

// Simple delay function
void delay(volatile uint32_t count) {
    while(count--);
}

// Pull in the RAM ROM image start/end locations from the linker
extern uint32_t _ram_rom_image_start[];
extern uint32_t _ram_rom_image_end[];

// Get the index of the ROM slot to boot
//
// Returns the index
uint8_t get_rom_slot_index(uint32_t sel_pins, uint32_t sel_mask, uint8_t plugins) {
    uint8_t rom_sel, rom_index;

    // Shift the sel pins to read from 0.  Do this by shifting each present
    // bit (usig sel_mask) the appropriate number of bits right
    rom_sel = 0;
    int bit_pos = 0;
    for (int ii = 0; ii < 32; ii++) {
        if (sel_mask & (1 << ii)) {
            if (sel_pins & (1 << ii)) {
                rom_sel |= (1 << bit_pos);
            }
            bit_pos++;
        }
    }

    // See what plugins we have
    uint8_t num_plugins = plugins & 1 ? 1 : 0;
    num_plugins += plugins & 2 ? 1 : 0;

    // Get the rom set count
    uint8_t rom_slot_count = METADATA->rom_slot_count;
    if (rom_slot_count <= num_plugins) {
        ERR("No ROM sets");
        limp_mode(LIMP_MODE_INVALID_CONFIG);
        return 0;
    }

    uint8_t stored = onerom_metadata_header_boot_slot_override(METADATA);
    if (stored != BOOT_SLOT_OVERRIDE_NOT_SET) {
        if ((stored >= num_plugins) && (stored < rom_slot_count)) {
            LOG("Stored boot slot %d", stored - num_plugins);
            return stored;
        }
        LOG("Stored boot slot %d not a ROM slot", stored);
    }

    // Calculate the ROM image index based on the selection bits and number of
    // images installed in this firmware.  For example, if image 4 was selected
    // but there are only 3 images, it will select image 1.
    rom_index = (rom_sel % (rom_slot_count - num_plugins)) + num_plugins;

    if (rom_index >= rom_slot_count) {
        ERR("ROM set cal error: %d", rom_index);
        limp_mode(LIMP_MODE_INVALID_CONFIG);
        return 0;
    }

    LOG("ROM sel/index %d/%d", rom_sel, rom_index);

    return rom_index;
}

// Only called on core 0 from thread code and the DMA copy channel's interrupt.
void set_firmware_states(uint32_t states) {
#if REAL_HARDWARE
    uint32_t primask;
    __asm volatile ("mrs %0, primask \n\t"
                    "cpsid i"
                    : "=r" (primask) :: "memory");
#endif // REAL_HARDWARE

    uint32_t reached = RUNTIME->firmware_states | states;
    const uint32_t startup =
        FIRMWARE_STATE_ROM_LOADED | FIRMWARE_STATE_PLUGINS_STARTED;
    if ((reached & startup) == startup) {
        reached |= FIRMWARE_STATE_STARTUP_DONE;
    }
    RUNTIME->firmware_states = reached;

#if REAL_HARDWARE
    __asm volatile ("msr primask, %0" :: "r" (primask) : "memory");
#endif // REAL_HARDWARE
}

// Returns 1 if `size` bytes from `addr` fit on a `chip_size` byte chip at
// `base`.  An address below `base` wraps to a large offset and fails.
static uint8_t on_flash_chip(
    uint32_t addr,
    uint32_t size,
    uint32_t base,
    uint32_t chip_size
) {
    uint32_t offset = addr - base;
    return (offset < chip_size) && (size <= chip_size - offset);
}

// Returns 1 if the whole of a ROM slot lies on one flash chip.
uint8_t rom_slot_in_flash(const onerom_rom_slot_t *slot) {
    onerom_flash_size_t cs0;
    onerom_flash_size_t cs1;
    otp_flash_sizes(&cs0, &cs1);

    uint32_t addr = rom_slot_flash_addr(slot);
    return on_flash_chip(addr, slot->size, FLASH_CS0_BASE_ADDR, flash_size_bytes(cs0))
        || on_flash_chip(addr, slot->size, FLASH_CS1_BASE_ADDR, flash_size_bytes(cs1));
}

#if REAL_HARDWARE

void preload_rom_image(void) {
    // Get ROM slot information
    const onerom_rom_slot_t *slot = RUNTIME->current_rom_slot;
    uint32_t img_size = slot->size;
    uint32_t *img_src = (uint32_t *)(slot->data);
    uint32_t *img_dst = _ram_rom_image_start;

    // Set up the runtime ROM table pointer and size now, before any early
    // return.
    RUNTIME->rom_table = (void *)img_dst;
    RUNTIME->rom_table_size = img_size;

    if ((uintptr_t)img_src == ROM_SLOT_NO_IMAGE) {
        LOG("No RAM image");
        set_firmware_states(FIRMWARE_STATE_ROM_LOADED);
        return;
    }

    if (!rom_slot_in_flash(slot)) {
        ERR("ROM slot %d at 0x%08lX outside flash", RUNTIME->rom_slot_index,
            (unsigned long)rom_slot_flash_addr(slot));
        limp_mode(LIMP_MODE_INVALID_CONFIG);
        return;
    }

    const char *filename = "";
    if (slot->roms[0]->filename != NULL) {
        filename = slot->roms[0]->filename;
    }
    LOG("ROM preload %s from 0x%08lX to 0x%08lX size 0x%08lX bytes",
        filename, (uint32_t)(uintptr_t)img_src, (uint32_t)(uintptr_t)img_dst, img_size);

    if ((((uint32_t)img_src % 4) != 0) || (((uint32_t)img_dst % 4) != 0)) {
        ERR("ROM src/dest unaligned: 0x%08lX 0x%08lX", (unsigned long)img_src,
            (unsigned long)img_dst);
        limp_mode(LIMP_MODE_INVALID_CONFIG);
    }
    dma_copy((uint32_t)img_src, (uint32_t)img_dst, (img_size + 3) / 4);
    LOG("DMA preload initiated from 0x%08lX to 0x%08lX size 0x%08lX %s",
        (uint32_t)(uintptr_t)img_src, (uint32_t)(uintptr_t)img_dst, img_size, filename);

    LOG("Slot ROM count: %d", slot->rom_count);

    return;
}

#else // !REAL_HARDWARE

void preload_rom_image(void) {
    // Get ROM slot information
    const onerom_rom_slot_t *slot = RUNTIME->current_rom_slot;
    uint64_t *ram_table_ptr = get_ram_rom_image_table_aligned();
    uint32_t img_size = slot->size;
    uint64_t *img_src = (uint64_t *)(slot->data);

    // Set up the runtime ROM table pointer and size now, before any early return.  For
    RUNTIME->rom_table_size = img_size;
    RUNTIME->rom_table = (void *)(uintptr_t)0x20000000;

    if ((uintptr_t)img_src == ROM_SLOT_NO_IMAGE) {
        LOG("No RAM image");
        set_firmware_states(FIRMWARE_STATE_ROM_LOADED);
        return;
    }

    if (!rom_slot_in_flash(slot)) {
        ERR("ROM slot %d at 0x%08lX outside flash", RUNTIME->rom_slot_index,
            (unsigned long)rom_slot_flash_addr(slot));
        limp_mode(LIMP_MODE_INVALID_CONFIG);
        return;
    }

    uint64_t *img_dst = ram_table_ptr;

    const char *filename = "";
    if (slot->roms[0]->filename != NULL) {
        filename = slot->roms[0]->filename;
    }
    LOG("ROM preload %s from 0x%08X to 0x%08X size 0x%08X bytes",
        filename, (uint32_t)(uintptr_t)img_src, (uint32_t)(uintptr_t)img_dst, img_size);

    // Set image (either single ROM or multiple ROMs) has been fully
    // pre-processed before embedding in the flash.
    memcpy(img_dst, img_src, img_size);
    set_firmware_states(FIRMWARE_STATE_ROM_LOADED);
    LOG("CPU preload complete from 0x%08X to 0x%08X size 0x%08X %s",
        (uint32_t)(uintptr_t)img_src, (uint32_t)(uintptr_t)img_dst, img_size, filename);

    LOG("Slot ROM count: %d", slot->rom_count);
    // For testing, pretend we wrote to 0x20000000 (start of SRAM). The tester
    // copies the data from where it was actually written to the PIO emulator.
    RUNTIME->rom_table = (void *)(uintptr_t)0x20000000;

    return;
}

#endif // REAL_HARDWARE