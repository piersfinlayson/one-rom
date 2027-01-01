// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

#include "include.h"
#include "test/ffi.h"
#include "test/stub.h"
#include "piodma/piodma.h"
#include <epio.h>
#include <apio.h>

extern onerom_runtime_info_t onerom_runtime_info;

void *ffi_runtime_info_ptr(void) {
    return &onerom_runtime_info;
}

uint32_t ffi_runtime_info_size(void) {
    return (uint32_t)sizeof(onerom_runtime_info);
}

// The two plugin context slots, read where an interrupt handler on a device
// reads them.
//
// These are returned through a call rather than by binding the runtime info
// struct itself.  Binding it would put its layout, and the layout of every
// struct it contains, across the FFI boundary - and the bindings are parsed
// for the host while also being compiled for wasm, where the pointer width
// differs, so the sizes bindgen asserts do not hold there.
void *ffi_system_plugin_context(void) {
    return onerom_runtime_info.system_plugin_context;
}

void *ffi_user_plugin_context(void) {
    return onerom_runtime_info.user_plugin_context;
}

uint8_t ffi_limp_mode(void) {
    return (uint8_t)limp_mode_value;
}

uint8_t ffi_pios_enabled(void) {
    return (uint8_t)_apio_emulated_pio.pios_enabled;
}

// The image-select value the firmware read from the sel pins on this boot.
// Lets a test confirm the firmware selected the image the case drove the pins
// for, rather than trusting the stub's own view of what it drove.
uint8_t ffi_image_sel(void) {
    return (uint8_t)RUNTIME->image_sel;
}

// The board size the firmware recorded at boot, an onerom_board_size_t.
uint8_t ffi_board_size(void) {
    return (uint8_t)RUNTIME->board_size;
}

onerom_data_slew_drive_t ffi_runtime_data_slew_drive(void) {
    return RUNTIME->data_slew_drive;
}

// See ffi.h.
uint32_t ffi_firmware_states(void) {
    return RUNTIME->firmware_states;
}

void ffi_set_plugins_started(void) {
    set_firmware_states(FIRMWARE_STATE_PLUGINS_STARTED);
}

// See ffi.h.
uint8_t ffi_firmware_flags(void) {
    return RUNTIME->firmware_flags;
}

void ffi_set_firmware_flags(uint8_t flags) {
    RUNTIME->firmware_flags = flags;
}

uint16_t ffi_usb_dpram_pool_offset(void) {
    return RUNTIME->usb_dpram_pool_offset;
}

uint16_t ffi_log_channel_claims(void) {
    return RUNTIME->log_channel_claims;
}

uint16_t ffi_dma_channel_claims(void) {
    return RUNTIME->dma_channel_claims;
}

void ffi_set_dma_channel_claims(uint16_t claims) {
    RUNTIME->dma_channel_claims = claims;
}

uint8_t ffi_hw_claims(void) {
    return RUNTIME->hw_claims;
}

void ffi_set_hw_claims(uint8_t claims) {
    RUNTIME->hw_claims = claims;
}

uint64_t ffi_gpio_claims(void) {
    uint64_t claims = 0;
    for (unsigned ii = 0; ii < sizeof(RUNTIME->gpio_claims); ii++) {
        claims |= (uint64_t)RUNTIME->gpio_claims[ii] << (ii * 8);
    }
    return claims;
}

void ffi_set_gpio_claims(uint64_t claims) {
    for (unsigned ii = 0; ii < sizeof(RUNTIME->gpio_claims); ii++) {
        RUNTIME->gpio_claims[ii] = (uint8_t)(claims >> (ii * 8));
    }
}

uint8_t ffi_hw_claims2(void) {
    return RUNTIME->hw_claims2;
}

void ffi_set_hw_claims2(uint8_t claims) {
    RUNTIME->hw_claims2 = claims;
}

uint8_t ffi_timer_alarm_claims(void) {
    return RUNTIME->timer_alarm_claims;
}

void ffi_set_timer_alarm_claims(uint8_t claims) {
    RUNTIME->timer_alarm_claims = claims;
}

uint32_t ffi_spinlock_claims(void) {
    return RUNTIME->spinlock_claims;
}

void ffi_set_spinlock_claims(uint32_t claims) {
    RUNTIME->spinlock_claims = claims;
}

uint16_t ffi_pwm_slice_claims(void) {
    return RUNTIME->pwm_slice_claims;
}

void ffi_set_pwm_slice_claims(uint16_t claims) {
    RUNTIME->pwm_slice_claims = claims;
}

static uint8_t *ffi_irq_claims_map(ora_plugin_type_t plugin) {
    return (plugin == ORA_PLUGIN_TYPE_SYSTEM) ? RUNTIME->irq_claims_system
                                              : RUNTIME->irq_claims_user;
}

uint64_t ffi_irq_claims(ora_plugin_type_t plugin) {
    const uint8_t *map = ffi_irq_claims_map(plugin);
    uint64_t claims = 0;
    for (unsigned ii = 0; ii < sizeof(RUNTIME->irq_claims_system); ii++) {
        claims |= (uint64_t)map[ii] << (ii * 8);
    }
    return claims;
}

void ffi_set_irq_claims(ora_plugin_type_t plugin, uint64_t claims) {
    uint8_t *map = ffi_irq_claims_map(plugin);
    for (unsigned ii = 0; ii < sizeof(RUNTIME->irq_claims_system); ii++) {
        map[ii] = (uint8_t)(claims >> (ii * 8));
    }
}

uint8_t ffi_usb_reserve(ora_plugin_type_t plugin, uint8_t properties1) {
    ora_plugin_header_t header = {0};
    header.properties1 = properties1;
    return usb_reserve(&header, plugin);
}

uint32_t ffi_pio_instr_claims(uint8_t block) {
    return RUNTIME->pio_instr_claims[block];
}

void ffi_set_pio_instr_claims(uint8_t block, uint32_t claims) {
    RUNTIME->pio_instr_claims[block] = claims;
}

uint16_t ffi_pio_block_claims(void) {
    return RUNTIME->pio_block_claims;
}

void ffi_set_pio_block_claims(uint16_t claims) {
    RUNTIME->pio_block_claims = claims;
}

uint8_t ffi_rgb_led_pio(void) {
    return RUNTIME->rgb_led_pio;
}

void ffi_set_rgb_led_pio(uint8_t pio) {
    RUNTIME->rgb_led_pio = pio;
}

uint8_t ffi_addr_monitor_pio(void) {
    return RUNTIME->addr_monitor_pio;
}

// See Emulator::poison_unclaimed_pio().
void ffi_poison_unclaimed_pio(uint8_t irq) {
    for (uint8_t block = 0; block < APIO_MAX_PIO_BLOCKS; block++) {
        for (uint8_t instr = 0; instr < APIO_MAX_PIO_INSTRS; instr++) {
            if (!(RUNTIME->pio_instr_claims[block] & (1u << instr))) {
                _apio_emulated_pio.instr[block][instr] = APIO_IRQ_SET_WAIT(irq);
            }
        }
    }
}

// See Emulator::unclaimed_pio_used().
int8_t ffi_unclaimed_pio_written(uint8_t irq) {
    for (uint8_t block = 0; block < APIO_MAX_PIO_BLOCKS; block++) {
        for (uint8_t instr = 0; instr < APIO_MAX_PIO_INSTRS; instr++) {
            if (!(RUNTIME->pio_instr_claims[block] & (1u << instr)) &&
                (_apio_emulated_pio.instr[block][instr] != APIO_IRQ_SET_WAIT(irq))) {
                return (int8_t)block;
            }
        }
    }
    return -1;
}

// See ffi.h.  gen-config.c defines the host build's metadata root, and leaves
// it writable so the harness can stand where the CLI does on a device.
extern onerom_metadata_header_t _metadata_start;

uint32_t ffi_metadata_generation(void) {
    return _metadata_start.version;
}

void ffi_set_metadata_generation(uint32_t generation) {
    // Metadata members are const-qualified, which is what stops firmware code
    // writing one.  The harness stands where the CLI does, not where the
    // firmware does.
    *(uint32_t *)(uintptr_t)&_metadata_start.version = generation;
}

void ffi_set_boot_slot_override(uint8_t boot_slot) {
    *(uint8_t *)(uintptr_t)&_metadata_start.boot_slot_override_stored = boot_slot;
}

void ffi_set_turbo_boot(uint8_t turbo_boot) {
    *(uint8_t *)(uintptr_t)&_metadata_start.turbo_boot = turbo_boot;
}

onerom_data_slew_drive_t ffi_data_slew_drive(void) {
    return _metadata_start.data_slew_drive_stored;
}

void ffi_set_data_slew_drive(onerom_data_slew_drive_t data_slew_drive) {
    *(onerom_data_slew_drive_t *)(uintptr_t)&_metadata_start.data_slew_drive_stored = data_slew_drive;
}

// See ffi.h.
uint32_t ffi_rom_slot_flash_addr(uint8_t index) {
    assert(index < METADATA->rom_slot_count);
    return host_rom_slot_flash_addrs[index];
}

void ffi_set_rom_slot_flash_addr(uint8_t index, uint32_t addr) {
    assert(index < METADATA->rom_slot_count);
    host_rom_slot_flash_addrs[index] = addr;
}

static onerom_rom_slot_t *slot_at(uint8_t index);

uint32_t ffi_rom_slot_size(uint8_t index) {
    return slot_at(index)->size;
}

uint8_t ffi_rom_slot_in_flash(uint8_t index) {
    assert(index < METADATA->rom_slot_count);
    return rom_slot_in_flash(&ROM_SLOTS[index]);
}

uint8_t ffi_check_plugin_valid(
    uint8_t index,
    ora_plugin_type_t expected_type,
    uint8_t plugin_index
) {
    assert(index < METADATA->rom_slot_count);
    return check_plugin_valid(&ROM_SLOTS[index], expected_type, plugin_index);
}

// See ffi.h.
static ora_plugin_header_t plugin_headers[2];

static onerom_rom_info_t plugin_roms[2] = {
    {
        .rom_type = "system_plugin",
        .chip_size = SYSTEM_PLUGIN_SIZE,
        .rbcp_rom_type = CHIP_TYPE_SYSTEM_PLUGIN,
    },
    {
        .rom_type = "user_plugin",
        .chip_size = USER_PLUGIN_SIZE,
        .rbcp_rom_type = CHIP_TYPE_USER_PLUGIN,
    },
};
static const onerom_rom_info_t *const plugin_rom_ptrs[2][1] = {
    { &plugin_roms[0] },
    { &plugin_roms[1] },
};

static const onerom_rom_slot_t plugin_slots[2] = {
    {
        .data = (const uint8_t *)&plugin_headers[0],
        .size = SYSTEM_PLUGIN_SIZE,
        .roms = plugin_rom_ptrs[0],
        .rom_count = 1,
        .slot_type = ROM_SLOT_TYPE_PLUGIN_SYSTEM,
    },
    {
        .data = (const uint8_t *)&plugin_headers[1],
        .size = USER_PLUGIN_SIZE,
        .roms = plugin_rom_ptrs[1],
        .rom_count = 1,
        .slot_type = ROM_SLOT_TYPE_PLUGIN_USER,
    },
};

// See ffi.h.  The metadata's slots and what they point to are const, so a
// change copies the slot table to host memory and makes it there.  Entry
// count is a spare past the last, which starts as a copy of the slot
// current_rom_slot points at.
static const onerom_rom_slot_t *metadata_rom_slots;
static uint8_t metadata_rom_slot_count;
static uint8_t rom_slots_saved;
static onerom_rom_slot_t override_slots[UINT8_MAX];

// current_rom_slot while the metadata's slots are saved, so a test that
// points it at the copied table doesn't leave it there.
static const onerom_rom_slot_t *saved_current_slot;

static void save_rom_slots(void) {
    if (!rom_slots_saved) {
        metadata_rom_slots = _metadata_start.rom_slots;
        metadata_rom_slot_count = _metadata_start.rom_slot_count;
        saved_current_slot = RUNTIME->current_rom_slot;
        rom_slots_saved = 1;
    }
}

static void copy_rom_slots(void) {
    if (_metadata_start.rom_slots == override_slots) {
        return;
    }
    save_rom_slots();
    uint8_t count = METADATA->rom_slot_count;
    assert((count > 0) && (count < UINT8_MAX));
    memcpy(override_slots, _metadata_start.rom_slots, count * sizeof(onerom_rom_slot_t));
    const onerom_rom_slot_t *current = RUNTIME->current_rom_slot;
    memcpy(&override_slots[count], (current != NULL) ? current : &override_slots[0],
           sizeof(onerom_rom_slot_t));
    _metadata_start.rom_slots = override_slots;
}

// The ROM slot at index, which may be the spare once the table is copied.
static onerom_rom_slot_t *slot_at(uint8_t index) {
    uint8_t count = METADATA->rom_slot_count;
    if (_metadata_start.rom_slots == override_slots) {
        count = metadata_rom_slot_count;
        assert(index <= count);
        return &override_slots[index];
    }
    assert(index < count);
    return (onerom_rom_slot_t *)(uintptr_t)&ROM_SLOTS[index];
}

// Write a const-qualified member of a host copy.
#define SET_MEMBER(ptr, type, member, value) do {                            \
    __typeof__(((type *)0)->member) value_ = (value);                        \
    memcpy((uint8_t *)(ptr) + offsetof(type, member), &value_, sizeof(value_)); \
} while (0)

// The plugin slots go in slots 0 and 1.  current_rom_slot points into the
// metadata's own table, which this doesn't touch, so the slot One ROM serves
// with is still there.
static void install_plugins(void) {
    memcpy(override_slots, plugin_slots, sizeof(plugin_slots));
}

void ffi_install_plugin_slots(void) {
    assert(METADATA->rom_slot_count >= 2);
    copy_rom_slots();
    install_plugins();
    *(uint8_t *)(uintptr_t)&_metadata_start.rom_slot_count = 2;
}

// See ffi.h.
void ffi_overlay_plugin_slots(void) {
    assert(METADATA->rom_slot_count >= 3);
    copy_rom_slots();
    install_plugins();
}

// The structures ROM slots point to once a change detaches them from the
// metadata's.  A slot is detached at its first change of one.
#define BUILT_SLOTS     4
#define BUILT_ROMS      8
#define ALG_PARTS       6
#define ALG_PART_MAX    (sizeof(onerom_alg_cs_config_t) + UINT8_MAX)
STATIC_ASSERT(ALG_PART_MAX <= FFI_ROM_SLOT_BYTES_MAX, "FFI_ROM_SLOT_BYTES_MAX");

static const uint8_t alg_part_size[ALG_PARTS] = {
    sizeof(onerom_alg_cs_config_t),
    sizeof(onerom_alg_addr_config_t),
    sizeof(onerom_alg_data_config_t),
    sizeof(onerom_alg_dma_config_t),
    sizeof(onerom_alg_pull_config_t),
    sizeof(onerom_alg_override_config_t),
};
static const uint8_t alg_part_len_at[ALG_PARTS] = {
    offsetof(onerom_alg_cs_config_t, param_len),
    offsetof(onerom_alg_addr_config_t, param_len),
    offsetof(onerom_alg_data_config_t, param_len),
    offsetof(onerom_alg_dma_config_t, param_len),
    offsetof(onerom_alg_pull_config_t, param_len),
    offsetof(onerom_alg_override_config_t, param_len),
};

typedef struct {
    const void *parts[ALG_PARTS];
    uint8_t reserved[8];
} alg_parts_t;
STATIC_ASSERT(sizeof(alg_parts_t) == sizeof(onerom_alg_config_t),
              "alg_parts_t must match onerom_alg_config_t");

static struct {
    uint8_t index;
    union {
        onerom_alg_config_t alg;
        alg_parts_t parts;
    } alg;
    uint32_t parts[ALG_PARTS][(ALG_PART_MAX + 3) / 4];
    union {
        onerom_firmware_overrides_t overrides;
        uint8_t bytes[sizeof(onerom_firmware_overrides_t)];
    } overrides;
    onerom_rom_info_t roms[BUILT_ROMS];
    const onerom_rom_info_t *rom_ptrs[BUILT_ROMS];
    onerom_rom_pin_map_t pin_maps[BUILT_ROMS];
} built[BUILT_SLOTS];
static uint8_t built_count;

static uint16_t alg_part_len(uint8_t part, const void *bytes) {
    uint16_t len = alg_part_size[part] + ((const uint8_t *)bytes)[alg_part_len_at[part]];
    assert(len <= ALG_PART_MAX);
    return len;
}

// ROM slot index's structures, detached from the metadata's.
static __typeof__(built[0]) *detach(uint8_t index) {
    copy_rom_slots();
    for (uint8_t ii = 0; ii < built_count; ii++) {
        if (built[ii].index == index) {
            return &built[ii];
        }
    }
    assert(built_count < BUILT_SLOTS);
    __typeof__(built[0]) *b = &built[built_count++];
    onerom_rom_slot_t *slot = slot_at(index);
    assert(slot->alg != NULL);
    assert(slot->rom_count <= BUILT_ROMS);
    b->index = index;

    memcpy(&b->alg.alg, slot->alg, sizeof(b->alg.alg));
    for (uint8_t part = 0; part < ALG_PARTS; part++) {
        const void *from = b->alg.parts.parts[part];
        if (from != NULL) {
            memcpy(b->parts[part], from, alg_part_len(part, from));
            b->alg.parts.parts[part] = b->parts[part];
        }
    }
    SET_MEMBER(slot, onerom_rom_slot_t, alg, &b->alg.alg);

    if (slot->firmware_overrides != NULL) {
        memcpy(b->overrides.bytes, slot->firmware_overrides, sizeof(b->overrides.bytes));
        slot->firmware_overrides = &b->overrides.overrides;
    }

    for (uint8_t rom = 0; rom < slot->rom_count; rom++) {
        memcpy(&b->roms[rom], slot->roms[rom], sizeof(b->roms[rom]));
        if (slot->roms[rom]->pin_map != NULL) {
            memcpy(&b->pin_maps[rom], slot->roms[rom]->pin_map, sizeof(b->pin_maps[rom]));
            SET_MEMBER(&b->roms[rom], onerom_rom_info_t, pin_map, &b->pin_maps[rom]);
        }
        b->rom_ptrs[rom] = &b->roms[rom];
    }
    slot->roms = b->rom_ptrs;
    return b;
}

void ffi_restore_rom_slots(void) {
    if (!rom_slots_saved) {
        return;
    }
    _metadata_start.rom_slots = metadata_rom_slots;
    *(uint8_t *)(uintptr_t)&_metadata_start.rom_slot_count =
        metadata_rom_slot_count;
    RUNTIME->current_rom_slot = saved_current_slot;
    built_count = 0;
    rom_slots_saved = 0;
}

// See ffi.h.
void ffi_set_rom_slot_override_states(uint8_t index, uint8_t states) {
    __typeof__(built[0]) *b = detach(index);
    onerom_rom_slot_t *slot = slot_at(index);
    if (slot->firmware_overrides == NULL) {
        memset(b->overrides.bytes, 0, sizeof(b->overrides.bytes));
        slot->firmware_overrides = &b->overrides.overrides;
    }
    b->overrides.bytes[offsetof(onerom_firmware_overrides_t, override_states_stored)] =
        states;
}

// See ffi.h.  A slot detached before is attached to from's structures, and its
// next change detaches it again.
void ffi_copy_rom_slot(uint8_t index, uint8_t from) {
    copy_rom_slots();
    for (uint8_t ii = 0; ii < built_count; ii++) {
        if (built[ii].index == index) {
            built[ii].index = 0xFF;
        }
    }
    memcpy(slot_at(index), slot_at(from), sizeof(onerom_rom_slot_t));
}

// See ffi.h.
void ffi_set_rom_slot_no_image(uint8_t index) {
    copy_rom_slots();
    slot_at(index)->data = (const uint8_t *)(uintptr_t)ROM_SLOT_NO_IMAGE;
}

void ffi_set_rom_slot_size(uint8_t index, uint32_t size) {
    copy_rom_slots();
    SET_MEMBER(slot_at(index), onerom_rom_slot_t, size, size);
}

void ffi_set_rom_slot_rom_count(uint8_t index, uint8_t rom_count) {
    copy_rom_slots();
    SET_MEMBER(slot_at(index), onerom_rom_slot_t, rom_count, rom_count);
}

void ffi_set_rom_slot_type(uint8_t index, uint8_t slot_type) {
    copy_rom_slots();
    SET_MEMBER(slot_at(index), onerom_rom_slot_t, slot_type, (rom_slot_type_t)slot_type);
}

void ffi_set_rom_slot_overrides(uint8_t index, const uint8_t *bytes, uint16_t len) {
    __typeof__(built[0]) *b = detach(index);
    onerom_rom_slot_t *slot = slot_at(index);
    if (bytes == NULL) {
        slot->firmware_overrides = NULL;
    } else {
        assert(len == sizeof(b->overrides.bytes));
        memcpy(b->overrides.bytes, bytes, sizeof(b->overrides.bytes));
        slot->firmware_overrides = &b->overrides.overrides;
    }
}

void ffi_set_rom_slot_alg_part(uint8_t index, uint8_t part, const uint8_t *bytes,
                               uint16_t len) {
    assert(part < ALG_PARTS);
    __typeof__(built[0]) *b = detach(index);
    if (bytes == NULL) {
        b->alg.parts.parts[part] = NULL;
    } else {
        assert((len >= alg_part_size[part]) && (len == alg_part_len(part, bytes)));
        memcpy(b->parts[part], bytes, len);
        b->alg.parts.parts[part] = b->parts[part];
    }
}

void ffi_set_rom_slot_pin_map(uint8_t index, uint8_t rom, const uint8_t *bytes,
                              uint16_t len) {
    __typeof__(built[0]) *b = detach(index);
    assert((rom < slot_at(index)->rom_count) && (len == sizeof(b->pin_maps[rom])));
    memcpy(&b->pin_maps[rom], bytes, sizeof(b->pin_maps[rom]));
    SET_MEMBER(&b->roms[rom], onerom_rom_info_t, pin_map, &b->pin_maps[rom]);
}

void ffi_set_rom_slot_erased(uint8_t index) {
    __typeof__(built[0]) *b = detach(index);
    onerom_rom_slot_t *slot = slot_at(index);
    const void *erased = (const void *)(uintptr_t)0xFFFFFFFFu;
    if (slot->firmware_overrides == NULL) {
        slot->firmware_overrides = erased;
    }
    for (uint8_t part = 0; part < ALG_PARTS; part++) {
        if (b->alg.parts.parts[part] == NULL) {
            b->alg.parts.parts[part] = erased;
        }
    }
}

uint8_t ffi_rom_slot_has_image(uint8_t index) {
    return (uintptr_t)slot_at(index)->data != ROM_SLOT_NO_IMAGE;
}

uint8_t ffi_rom_slot_rom_count(uint8_t index) {
    return slot_at(index)->rom_count;
}

uint8_t ffi_rom_slot_type(uint8_t index) {
    return (uint8_t)slot_at(index)->slot_type;
}

uint16_t ffi_rom_slot_overrides(uint8_t index,
                                uint8_t out[FFI_ROM_SLOT_BYTES_MAX]) {
    const onerom_firmware_overrides_t *overrides = slot_at(index)->firmware_overrides;
    if (overrides == NULL) {
        return 0;
    }
    memcpy(out, overrides, sizeof(*overrides));
    return sizeof(*overrides);
}

uint16_t ffi_rom_slot_alg_part(uint8_t index, uint8_t part,
                               uint8_t out[FFI_ROM_SLOT_BYTES_MAX]) {
    assert(part < ALG_PARTS);
    const onerom_rom_slot_t *slot = slot_at(index);
    assert(slot->alg != NULL);
    const void *from = ((const alg_parts_t *)(const void *)slot->alg)->parts[part];
    if (from == NULL) {
        return 0;
    }
    uint16_t len = alg_part_len(part, from);
    memcpy(out, from, len);
    return len;
}

uint16_t ffi_rom_slot_pin_map(uint8_t index, uint8_t rom,
                              uint8_t out[FFI_ROM_SLOT_BYTES_MAX]) {
    const onerom_rom_slot_t *slot = slot_at(index);
    assert(rom < slot->rom_count);
    if (slot->roms[rom]->pin_map == NULL) {
        return 0;
    }
    memcpy(out, slot->roms[rom]->pin_map, sizeof(onerom_rom_pin_map_t));
    return sizeof(onerom_rom_pin_map_t);
}

uint8_t ffi_boot_slot_index(void) {
    return RUNTIME->boot_slot_index;
}

void ffi_set_boot_slot_index(uint8_t index) {
    RUNTIME->boot_slot_index = index;
}

// current_rom_slot points into the table in use when it was set, which is the
// metadata's own or a copy.
uint8_t ffi_current_rom_slot(void) {
    const onerom_rom_slot_t *current = RUNTIME->current_rom_slot;
    if (current == NULL) {
        return 0xFF;
    }
    const onerom_rom_slot_t *tables[] = {
        _metadata_start.rom_slots,
        rom_slots_saved ? metadata_rom_slots : _metadata_start.rom_slots,
        override_slots,
    };
    uint8_t count = rom_slots_saved ? metadata_rom_slot_count : METADATA->rom_slot_count;
    for (uint8_t ii = 0; ii < (sizeof(tables) / sizeof(tables[0])); ii++) {
        if ((current >= tables[ii]) && (current <= &tables[ii][count])) {
            return (uint8_t)(current - tables[ii]);
        }
    }
    assert(0 && "current_rom_slot is outside the ROM slot tables");
    return 0xFE;
}

// See ffi.h.
void ffi_set_current_rom_slot(uint8_t index) {
    RUNTIME->current_rom_slot = (index == 0xFF) ? NULL : slot_at(index);
}

void ffi_set_plugin_header(
    uint8_t index,
    uint32_t entry,
    uint8_t overrides1,
    uint8_t properties1
) {
    assert(index < 2);
    ora_plugin_header_t *header = &plugin_headers[index];
    memset(header, 0, sizeof(*header));
    header->magic = ORA_PLUGIN_MAGIC;
    header->api_version = ORA_PLUGIN_API_VERSION;
    header->entry = (ora_plugin_entry_t)(uintptr_t)entry;
    header->plugin_type =
        (index == 0) ? ORA_PLUGIN_TYPE_SYSTEM : ORA_PLUGIN_TYPE_USER;
    header->overrides1 = overrides1;
    header->properties1 = properties1;
}

// See ffi.h.
void ffi_set_plugin_boot_slot_addr(uint8_t index, uint32_t addr) {
    assert(index < 2);
    plugin_headers[index].boot_slot_addr = addr;
}

void ffi_set_plugin_usb_controller_dpram_size(uint8_t index, uint16_t size) {
    assert(index < 2);
    plugin_headers[index].usb_controller_dpram_size = size;
}

void ffi_set_plugin_channel_sizes(uint8_t index, uint16_t channel_2,
                                  uint16_t channel_3) {
    assert(index < 2);
    plugin_headers[index].channel_2_size = channel_2;
    plugin_headers[index].channel_3_size = channel_3;
}

void ffi_set_plugin_peer_data(uint8_t index, uint32_t addr) {
    assert(index < 2);
    plugin_headers[index].peer_data = addr;
}

void ffi_set_plugin_magic(uint8_t index, uint32_t magic) {
    assert(index < 2);
    plugin_headers[index].magic = magic;
}

void ffi_set_plugin_api_version(uint8_t index, uint32_t api_version) {
    assert(index < 2);
    plugin_headers[index].api_version = api_version;
}

void ffi_set_plugin_min_fw_version(
    uint8_t index,
    uint16_t major,
    uint16_t minor,
    uint16_t patch
) {
    assert(index < 2);
    ora_plugin_header_t *header = &plugin_headers[index];
    header->min_fw_major_version = major;
    header->min_fw_minor_version = minor;
    header->min_fw_patch_version = patch;
}

// See ffi.h.
void ffi_set_plugin_filename(uint8_t index, const char *filename) {
    assert(index < 2);
    plugin_roms[index].filename = filename;
}

// See ffi.h.
void ffi_set_rom_slot_count(uint8_t count) {
    assert(count <= METADATA->rom_slot_count);
    *(uint8_t *)(uintptr_t)&_metadata_start.rom_slot_count = count;
}

uint8_t ffi_user_plugin_to_start(void) {
    return (user_plugin_to_start() != NULL) ? 1u : 0u;
}

uint8_t ffi_system_plugin_to_launch(void) {
    return (system_plugin_to_launch() != NULL) ? 1u : 0u;
}

uint8_t ffi_user_plugin_to_launch(uint8_t system_launched) {
    return (user_plugin_to_launch(system_launched) != NULL) ? 1u : 0u;
}

// See ffi.h.
uint8_t ffi_rtt_up(uint8_t index, ffi_rtt_up_t *out) {
    assert(index < ONEROM_RTT_MAX_UP_BUFFERS);
    const onerom_rtt_ring_t *ring = &_SEGGER_RTT.up[index];
    if (ring->buffer == NULL) {
        return 0u;
    }
    out->is_usb_dpram_log = (ring->buffer == stub_usb_dpram_log()) ? 1u : 0u;
    out->size = ring->size;
    out->write_offset = ring->write_offset;
    out->read_offset = ring->read_offset;
    return 1u;
}

// See ffi.h.
uint32_t ffi_log_write(const uint8_t *buf, uint32_t len) {
    return onerom_rtt_write(ONEROM_RTT_CH_BOOT, buf, len);
}

uint32_t ffi_log_read(uint8_t *buf, uint32_t max_len) {
    return onerom_rtt_read(ONEROM_RTT_CH_BOOT, buf, max_len);
}

// See ffi.h.  base_addr_pin is an offset within the PIO's GPIOBASE window, so
// the absolute first GPIO sampled is gpio_base + base_addr_pin.
uint8_t ffi_serving_alg(ffi_serving_alg_t *out) {
    const onerom_rom_slot_t *slot = CURRENT_SLOT;
    if (out == NULL || slot == NULL || slot->alg == NULL) {
        return 0u;
    }
    const onerom_alg_config_t *alg = slot->alg;
    if (alg->alg_addr == NULL || alg->alg_cs == NULL || alg->alg_data == NULL) {
        return 0u;
    }

    out->addr_alg = (uint8_t)alg->alg_addr->alg;
    out->cs_alg = (uint8_t)alg->alg_cs->alg;
    out->data_alg = (uint8_t)alg->alg_data->alg;
    out->addr_window_base =
        (uint8_t)(alg->alg_addr->gpio_base + alg->alg_addr->base_addr_pin);
    out->addr_window_pins = alg->alg_addr->num_addr_pins;

    return 1u;
}

void ffi_epio_setup_sram(epio_t *epio) {
    uint64_t *source = get_ram_rom_image_table_aligned();
    epio_sram_set(epio, SRAM_BASE, (uint8_t *)source, RAM_ROM_TABLE_SIZE);
}

// See ffi.h.
void ffi_epio_update_from_apio(epio_t *epio) {
    for (uint8_t block = 0; block < APIO_MAX_PIO_BLOCKS; block++) {
        uint8_t enabled = _apio_emulated_pio.enabled_sms[block];
        for (uint8_t sm = 0; sm < APIO_MAX_SMS_PER_BLOCK; sm++) {
            if (!(enabled & (1u << sm)) && epio_is_sm_enabled(epio, block, sm)) {
                epio_disable_sm(epio, block, sm);
            }
        }
    }
    epio_update_from_apio(epio);
}

void ffi_epio_setup_dma_chain(epio_t *epio, uint8_t word_size) {
    epio_dma_setup_read_pio_chain(
        epio,
        DMA_CH_ADDR_READ,
        BLOCK_ADDR,
        SM_ADDR_READ,
        4,
        BLOCK_CS_DATA,
        SM_DATA_WRITE,
        4,
        word_size
    );
}

// Address-monitor capture DMA wiring.
//
// The firmware's pio_setup_address_monitor_dma has no DMA registers under
// emulation; it calls monitor_dma_configure_cb (installed by
// ffi_epio_arm_monitor) with the block/SM/ring it CHOSE.  We wire epio's
// capture channel from that choice — so a wrong block choice by the firmware
// is caught — and point the firmware's ring-write-position slot at epio's live
// capture write pointer.
static epio_t *s_monitor_epio;

static void monitor_dma_configure_cb(
    uint8_t src_block,
    uint8_t src_sm,
    void *ring_buf,
    uint8_t ring_size_log2,
    uint8_t data_size
) {
    uint32_t ring_base = SRAM_BASE +
        (uint32_t)((uint8_t *)ring_buf - epio_get_sram_ptr(s_monitor_epio));
    epio_dma_setup_capture_pio_ring(s_monitor_epio, DMA_CH_ADDR_MONITOR,
                                    src_block, src_sm, 1,
                                    ring_base, ring_size_log2, data_size);
    set_host_monitor_write_slot((volatile uint32_t * volatile *)
        epio_dma_capture_write_slot(s_monitor_epio, DMA_CH_ADDR_MONITOR));
}

// Arm the address-monitor emulation seam.  Call once after setup_epio and
// before the firmware configures the address monitor.
void ffi_epio_arm_monitor(epio_t *epio) {
    s_monitor_epio = epio;
    set_host_monitor_dma_configure(monitor_dma_configure_cb);
}

// The LED engine's frame, which a device reaches through TIMER0 alarm 1.  There
// is no alarm in this process, so a harness stands where the interrupt does:
// it moves the clock to ffi_led_next_deadline() and calls this.
void ffi_led_frame(void) {
    pio_led_frame();
}

// When the engine next wants a frame, in the milliseconds a plugin sees.
// Returns 0 when nothing is animating and no hold is running.
uint8_t ffi_led_next_deadline(uint32_t *ms_out) {
    return pio_led_next_deadline(ms_out);
}

// The last colour the engine sent to the RGB LED, and how many it has sent.
uint32_t ffi_led_last_pixel(uint32_t *count_out) {
    return pio_led_last_pixel(count_out);
}

// Take the engine back to the state it holds before boot sets an LED, so a
// test starts from a known one rather than from what the test before it left.
// Neither LED is driven from here - what a channel is doing is forgotten, not
// turned off - so a test that cares about the pin sets a mode after it.
void ffi_led_reset(void) {
    pio_led_reset();
}

void ffi_set_logging(uint8_t enabled) {
    logging_enabled = enabled;
}