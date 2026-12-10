// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

// One ROM user plugin to identify the slot served by using the RGB LED

#include "plugin.h"

ORA_USER_PLUGIN(
    slot_colour_setup,
    slot_colour_loop,
    0, 1, 2, 0,     // Plugin version
    0, 7, 2         // Minimum One ROM firmware version required
);

#define BRIGHTNESS_PERCENT  50u

static const uint8_t COLOURS[][3] = {
    { 255,   0,   0 },  // Red
    {   0, 255,   0 },  // Green
    {   0,   0, 255 },  // Blue
    { 255, 255,   0 },  // Yellow
    {   0, 255, 255 },  // Cyan
    { 255,   0, 255 },  // Magenta
    { 255, 128,   0 },  // Orange
    { 255, 255, 255 },  // White
};
#define NUM_COLOURS (sizeof(COLOURS) / sizeof(COLOURS[0]))

// The lookup function is kept as the plugin's context, so the loop can reach the
// API without static RAM.
static ora_lookup_fn_t lookup(void) {
    return *(ora_lookup_fn_t *)ORA_GET_PLUGIN_CONTEXT_USER;
}

// The ROM_SLOT_INDEX the LED was last set for.
static uint8_t shown_slot_index = 0xFF;

static uint8_t rom_slot_index(void) {
    ora_get_metadata_uint_fn_t get_metadata_uint = lookup()(ORA_ID_GET_METADATA_UINT);
    uint32_t index;
    if (get_metadata_uint(ORA_METADATA_KEY_ROM_SLOT_INDEX, &index) != ORA_RESULT_OK) {
        return 0xFF;
    }
    return (uint8_t)index;
}

// ROM_SLOT_INDEX includes the plugin slots.  0xFF means no flash slot is
// served, and turns the LED off.
static void show_slot_colour(uint8_t index) {
    ora_log_fn_t log = lookup()(ORA_ID_LOG);
    ora_get_flash_slot_count_fn_t get_flash_slot_count =
        lookup()(ORA_ID_GET_FLASH_SLOT_COUNT);
    ora_led_set_fn_t led_set = lookup()(ORA_ID_LED_SET);

    shown_slot_index = index;
    if (index == 0xFF) {
        ora_led_request_t off = {
            .size = (uint8_t)sizeof(off),
            .led  = ORA_LED_RGB,
            .mode = ORA_LED_MODE_OFF,
        };
        ora_result_t result = led_set(&off);
        if (result != ORA_RESULT_OK) {
            log("Slot colour: turning the RGB LED off failed: %d", (int)result);
            return;
        }
        log("Slot colour: no slot");
        return;
    }
    if (index >= get_flash_slot_count(0u)) {
        log("Slot colour: slot unknown");
        return;
    }
    uint32_t plugin_slots = get_flash_slot_count(0u) -
        get_flash_slot_count(ORA_FLASH_SLOT_FLAG_EXCLUDE_PLUGINS);
    if (index < plugin_slots) {
        log("Slot colour: slot %u is a plugin slot", (unsigned)index);
        return;
    }
    uint32_t slot = index - plugin_slots;
    const uint8_t *colour = COLOURS[slot % NUM_COLOURS];

    ora_led_request_t req = {
        .size       = (uint8_t)sizeof(req),
        .led        = ORA_LED_RGB,
        .mode       = ORA_LED_MODE_ON,
        .brightness = BRIGHTNESS_PERCENT,
        .red        = colour[0],
        .green      = colour[1],
        .blue       = colour[2],
    };
    ora_result_t result = led_set(&req);
    if (result != ORA_RESULT_OK) {
        log("Slot colour: setting the RGB LED failed: %d", (int)result);
        return;
    }
    log("Slot colour: slot %u", (unsigned)slot);
}

void slot_colour_setup(
    ora_lookup_fn_t ora_lookup_fn,
    ora_plugin_type_t plugin_type,
    const ora_entry_args_t *entry_args
) {
    (void)entry_args;

    ora_set_plugin_context_fn_t set_context = ora_lookup_fn(ORA_ID_SET_PLUGIN_CONTEXT);
    set_context(plugin_type, (void *)ora_lookup_fn);

    show_slot_colour(rom_slot_index());
}

void slot_colour_loop(void) {
    uint8_t index = rom_slot_index();
    if (index != shown_slot_index) {
        show_slot_colour(index);
    }
}
