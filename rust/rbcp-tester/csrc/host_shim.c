// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

// Host-side shim standing in for the parts of a plugin's device environment
// that do not exist when the plugin is compiled natively and run against the
// firmware emulator.
//
// Three kinds of thing live here:
//
// 1. The symbols the plugin's linker script would otherwise define.  On device
//    __nv_storage_start points at a reserved flash sector and the
//    __flash_erase_fn_* pair brackets a position-independent blob in the
//    plugin's .text; here they are ordinary host objects.
//
// 2. The emulation seams the ORA host-test macros route through.
//
// 3. The entry point the harness calls to start the plugin.
//
// This file is specific to one plugin (host-control): it names rbcp_main, and
// two plugins cannot share a binary in any case — each defines its own
// ora_plugin_header and its own file-scope state.

#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <plugin.h>

#include "flash_erase.h"
#include "host_shim.h"

// ---------------------------------------------------------------------------
// Firmware entry points we link against (from libonerom-test.a)
// ---------------------------------------------------------------------------

// firmware/src/plugin.c — the plugin API lookup the firmware hands a plugin.
void *ora_fn_lookup(api_id_t id);

// firmware/src/piodma/pioplugin.c — translates a device SRAM address into a
// pointer valid in this process.  Only meaningful once the emulator has called
// set_host_sram_ptr (i.e. after setup_epio).
uint8_t *sram_to_host(uint32_t addr);

// firmware/src/piodma/pioplugin.c — reports the bytes a reprogram writes.
void set_host_sram_write_hook(void (*hook)(uint32_t addr, uint8_t val));

// ---------------------------------------------------------------------------
// The plugin under test
// ---------------------------------------------------------------------------

void rbcp_main(
    ora_lookup_fn_t ora_lookup_fn,
    ora_plugin_type_t plugin_type,
    const ora_entry_args_t *entry_args
);

// The plugin's own header, as the firmware would read it before launching the
// plugin.  Useful to the harness for asserting the plugin's declared version
// and min_fw_version.
extern const ora_plugin_header_t ora_plugin_header;

// ---------------------------------------------------------------------------
// Linker symbols the plugin expects
// ---------------------------------------------------------------------------

// Must match NV_STORAGE_SIZE in the plugin.  Declared const on the plugin's
// side (it reads flash); writable here so the harness can seed it and check
// what a commit wrote.
#define SHIM_NV_STORAGE_SIZE 4096u

uint8_t __nv_storage_start[SHIM_NV_STORAGE_SIZE];

// Where this process pretends its NV region sits within the device's flash.
// Arbitrary, but not zero: a plugin that forgot to add the region's offset
// would then still land on it.  Sector-aligned, as a reserved region is.
#define SHIM_NV_FLASH_OFFSET 0x0003F000u

// Stand-ins for the linker symbols bracketing the position-independent erase
// routine.  Their *addresses* are what the plugin copies from, and their
// difference is meaningless here — these are unrelated objects, and the linker
// may lay them out in either order — which is exactly why the plugin asks
// ORA_STAGED_FN_SIZE rather than subtracting them.
//
// The real routine is copied onto the stack into a buffer with a fixed ceiling,
// so a stand-in above that ceiling would have the plugin refuse every commit
// here while working on hardware.  The bytes the plugin copies are never
// executed:
// ORA_STAGED_FN_PTR hands it the real `flash_erase_critical` compiled for this
// host instead.
#define SHIM_ERASE_FN_SIZE 64u
_Static_assert(SHIM_ERASE_FN_SIZE <= NV_ERASE_FN_MAX,
               "the stand-in routine must fit the buffer the plugin copies it into");

uint8_t __flash_erase_fn_start[SHIM_ERASE_FN_SIZE];

// Filled with a pattern rather than left zero, so a copy of it can be told
// apart from a buffer the copy never reached.
static void shim_fill_erase_fn(void) {
    for (uint32_t i = 0; i < SHIM_ERASE_FN_SIZE; i++) {
        __flash_erase_fn_start[i] = (uint8_t)((i * 0x9Du) ^ 0x5Bu);
    }
}
uint8_t __flash_erase_fn_end[1];

// ---------------------------------------------------------------------------
// ORA host-test seams
// ---------------------------------------------------------------------------

// ORA_SRAM_PTR.  On device this is the identity; here the plugin's process is
// not the device's address space, so hand the address to the firmware's own
// translation.  Only valid once the emulator has called set_host_sram_ptr,
// which setup_epio does — before that sram_to_host returns into the firmware's
// own allocation rather than epio's, and the plugin would write somewhere the
// PIO does not serve from.
void *ora_host_test_sram_ptr(uint32_t addr) {
    return sram_to_host(addr);
}

// ORA_TEST_YIELD.  Installed by the harness thread that runs the plugin; the
// plugin calls this from inside a busy-wait, and the hook hands control back
// so the emulation can be advanced.  A NULL hook means nothing is driving the
// emulation, so the wait can never end: say so rather than spinning forever.
static void (*s_yield_hook)(void);

void ora_host_test_set_yield_hook(void (*hook)(void)) {
    s_yield_hook = hook;
}

void ora_host_test_yield(void) {
    if (s_yield_hook == NULL) {
        fprintf(stderr,
                "onerom plugin harness: plugin yielded with no hook installed — "
                "nothing can advance the emulation, so this wait would never "
                "end.  Install the hook on the thread that runs the plugin.\n");
        abort();
    }
    s_yield_hook();
}

// ---------------------------------------------------------------------------
// RAM slot write log
//
// The plugin runs a whole command between two of the harness's turns, so
// nothing read off the bus shows the order it wrote the header in.  This does.
//
// Two paths write a slot: the plugin's own stores through ORA_SRAM_WRITE8, and
// the firmware's pio_reprogram_ram_rom_slot through the hook below.
// ---------------------------------------------------------------------------

static ora_host_test_sram_log_t s_sram_log;

// Addresses to record, or none at all, which records every write.  A whole-slot
// copy reports every byte it wrote, so the bounds are what keeps the common
// case to one comparison rather than a scan of the list.
static uint32_t s_sram_watch[ORA_HOST_TEST_SRAM_WATCH_MAX];
static uint32_t s_sram_watch_count;
static uint32_t s_sram_watch_lo;
static uint32_t s_sram_watch_hi;

static bool sram_watched(uint32_t addr) {
    if (s_sram_watch_count == 0u) {
        return true;
    }
    if ((addr < s_sram_watch_lo) || (addr > s_sram_watch_hi)) {
        return false;
    }
    for (uint32_t i = 0u; i < s_sram_watch_count; i++) {
        if (s_sram_watch[i] == addr) {
            return true;
        }
    }
    return false;
}

static void note_sram_write(uint32_t addr, uint8_t val) {
    if (!sram_watched(addr)) {
        return;
    }
    if (s_sram_log.count >= ORA_HOST_TEST_SRAM_LOG_MAX) {
        s_sram_log.overflowed = 1;
        return;
    }
    s_sram_log.writes[s_sram_log.count].addr = addr;
    s_sram_log.writes[s_sram_log.count].val  = val;
    s_sram_log.count++;
}

// ORA_SRAM_WRITE8.  Writes the byte where the plugin asked, and records it.
void ora_host_test_sram_write8(uint32_t addr, uint8_t val) {
    *(volatile uint8_t *)sram_to_host(addr) = val;
    note_sram_write(addr, val);
}

const ora_host_test_sram_log_t *ora_host_test_sram_log(void) {
    return &s_sram_log;
}

void ora_host_test_reset_sram_log(void) {
    s_sram_log.count = 0;
    s_sram_log.overflowed = 0;
    s_sram_watch_count = 0;
    // Armed here rather than at start-up: this is the only entry point the
    // harness is obliged to call, and installing twice costs nothing.
    set_host_sram_write_hook(note_sram_write);
}

void ora_host_test_reset_sram_log_watching(const uint32_t *addrs, uint32_t count) {
    ora_host_test_reset_sram_log();
    if (count > ORA_HOST_TEST_SRAM_WATCH_MAX) {
        count = ORA_HOST_TEST_SRAM_WATCH_MAX;
    }
    s_sram_watch_lo = 0xFFFFFFFFu;
    s_sram_watch_hi = 0u;
    for (uint32_t i = 0u; i < count; i++) {
        s_sram_watch[i] = addrs[i];
        if (addrs[i] < s_sram_watch_lo) s_sram_watch_lo = addrs[i];
        if (addrs[i] > s_sram_watch_hi) s_sram_watch_hi = addrs[i];
    }
    s_sram_watch_count = count;
}

// ---------------------------------------------------------------------------
// Device facts, and a flash model to make them mean something
//
// The plugin's NV commit path reaches past the plugin API to the chip it runs
// on: the bootrom's function table, the QMI clock divisor, the base of mapped
// flash, and the Thumb-bit pointer to the erase routine it staged in SRAM.
// Each goes through its own ORA macro (see "Device facts" in ora/api.h), and
// each lands here.
//
// What the stand-ins model is a flash sector: erase sets it to 0xFF, program
// writes it.  That is enough for a scenario to assert what a commit did — and
// enough for one to notice that it erased the wrong range, or programmed
// before erasing.  The arguments of every call are recorded, so a scenario can
// also assert *how* the device asked, not only what came out.
// ---------------------------------------------------------------------------

// Increments on every flash call, so the log records the order they arrived in
// and not merely that they did.
static uint32_t s_seq;

static uint32_t next_seq(void) {
    return ++s_seq;
}

static ora_host_test_flash_log_t s_flash_log;

const ora_host_test_flash_log_t *ora_host_test_flash_log(void) {
    return &s_flash_log;
}

// How many nested masked regions the plugin is inside.  A device masks
// interrupts around the flash sequence because the handlers it would otherwise
// run live in flash, which is unreadable for the duration.  Nothing in this
// process is interruptible, so the depth is all there is to check - but a
// commit that stopped masking would be a device that faults the moment
// anything on its core takes an interrupt, and that is worth catching here
// rather than on hardware.
static uint32_t s_irq_depth;

uint32_t ora_host_test_irq_disable(void) {
    uint32_t previous = s_irq_depth;
    s_irq_depth++;
    return previous;
}

void ora_host_test_irq_restore(uint32_t primask) {
    // The plugin hands back what it saved, so this models save-and-restore
    // rather than a decrement, and an unbalanced pair shows as a depth that
    // never returns to zero.
    s_irq_depth = primask;
}

// Record a flash call made with interrupts unmasked.  Every call in the commit
// sequence is made from inside the masked region, connect included: by then the
// flash has been taken off the settings the running system configured.
static void note_masked(void) {
    if (s_irq_depth == 0u) {
        s_flash_log.bad_unmasked = 1;
    }
}

// Clear the plugin's claim record and the firmware's claim table together, so
// they agree.  See onerom_test_reset() in firmware/test/stub_rp235x.c.
void host_control_test_reset(void);
void ora_log_reset_claims(void);

void rbcp_host_test_reset_plugin(void) {
    host_control_test_reset();
    ora_log_reset_claims();
}

void ora_host_test_reset_flash_log(void) {
    s_flash_log = (ora_host_test_flash_log_t){0};
    shim_fill_erase_fn();
    // A device is running from XIP when a commit starts; that is what the
    // erase sequence has to take it out of and put it back into.
    s_flash_log.xip_active = 1;
    s_seq = 0;
    s_irq_depth = 0;
}

// The XIP clock divisor a device would have configured.  Any non-zero value
// will do; the point is that the plugin reads it before disabling XIP and
// hands that same value back to the routine that restores it.
#define SHIM_XIP_CLKDIV 4u

uint8_t ora_host_test_xip_clkdiv(void) {
    return SHIM_XIP_CLKDIV;
}

uint32_t ora_host_test_flash_offset(const void *addr) {
    // Only the plugin's own NV region has a meaningful offset here.
    if ((const uint8_t *)addr == __nv_storage_start) {
        return SHIM_NV_FLASH_OFFSET;
    }
    fprintf(stderr,
            "onerom plugin harness: ORA_FLASH_OFFSET of a pointer that is not "
            "the NV region — this process models one flash region, not the "
            "device's whole address map.\n");
    abort();
}

uint32_t ora_host_test_staged_fn_size(const void *start, const void *end) {
    // Deliberately ignores both: they are unrelated objects here, and their
    // difference is what this seam exists to avoid computing.
    (void)start;
    (void)end;
    return SHIM_ERASE_FN_SIZE;
}

// --- the bootrom stand-ins ------------------------------------------------

static void shim_connect_internal_flash(void) {
    note_masked();
    s_flash_log.connect_calls++;
    s_flash_log.connect_seq = next_seq();
}

static void shim_flash_exit_xip(void) {
    note_masked();
    s_flash_log.exit_xip_calls++;
    s_flash_log.exit_xip_seq = next_seq();
    s_flash_log.xip_active = 0;
}

static void shim_flash_range_erase(uint32_t offs, uint32_t count, uint32_t block_size,
                                   uint8_t block_cmd) {
    note_masked();
    s_flash_log.erase_calls++;
    s_flash_log.erase_seq = next_seq();
    s_flash_log.erase_offs = offs;
    s_flash_log.erase_count = count;
    s_flash_log.erase_block_size = block_size;
    s_flash_log.erase_block_cmd = block_cmd;
    if (!s_flash_log.xip_active && offs == SHIM_NV_FLASH_OFFSET
        && count <= SHIM_NV_STORAGE_SIZE) {
        memset(__nv_storage_start, 0xFF, count);
    } else {
        s_flash_log.bad_erase = 1;
    }
}

static void shim_flash_flush_cache(void) {
    note_masked();
    s_flash_log.flush_calls++;
    s_flash_log.flush_seq = next_seq();
}

static void shim_flash_select_xip_read_mode(uint8_t mode, uint8_t clkdiv) {
    note_masked();
    s_flash_log.select_xip_calls++;
    s_flash_log.select_xip_seq = next_seq();
    s_flash_log.select_xip_mode = mode;
    s_flash_log.select_xip_clkdiv = clkdiv;
    s_flash_log.xip_active = 1;
}

static void shim_flash_range_program(uint32_t offs, const uint8_t *data, uint32_t count) {
    note_masked();
    s_flash_log.program_calls++;
    s_flash_log.program_seq = next_seq();
    s_flash_log.program_offs = offs;
    s_flash_log.program_count = count;
    // A program addresses a page, not the region.  A device that writes back
    // less than the whole sector erases all of it and writes one page, which
    // need not be the page the region starts with.
    uint32_t within = offs - SHIM_NV_FLASH_OFFSET;
    if (!s_flash_log.xip_active && offs >= SHIM_NV_FLASH_OFFSET
        && within < SHIM_NV_STORAGE_SIZE
        && count <= SHIM_NV_STORAGE_SIZE - within) {
        // Real flash can only clear bits; a program over unerased storage
        // leaves the AND of the two.  Modelling that rather than a plain copy
        // is what makes an erase the device skipped visible in the result.
        for (uint32_t i = 0; i < count; i++) {
            __nv_storage_start[within + i] &= data[i];
        }
    } else {
        s_flash_log.bad_program = 1;
    }
}

void *ora_host_test_bootrom_lookup(uint32_t code, uint32_t mask) {
    (void)mask;
    switch (code) {
        case ORA_SHIM_ROM_CODE('I', 'F'): return (void *)shim_connect_internal_flash;
        case ORA_SHIM_ROM_CODE('E', 'X'): return (void *)shim_flash_exit_xip;
        case ORA_SHIM_ROM_CODE('R', 'E'): return (void *)shim_flash_range_erase;
        case ORA_SHIM_ROM_CODE('F', 'C'): return (void *)shim_flash_flush_cache;
        case ORA_SHIM_ROM_CODE('X', 'M'): return (void *)shim_flash_select_xip_read_mode;
        case ORA_SHIM_ROM_CODE('R', 'P'): return (void *)shim_flash_range_program;
        default: return NULL;
    }
}

// The plugin copies `flash_erase_critical` into a RAM slot and calls it there.
// Those bytes are not executable in this process, so hand back the routine
// itself, compiled for this host — which means the sequence under test is the
// plugin's real one, not a re-description of it.
//
// The address is checked rather than ignored: the plugin is required to stage
// the routine immediately above the staging buffer, and a scenario would
// otherwise not notice if it called through a pointer to somewhere else.
void *ora_host_test_staged_fn_ptr(uintptr_t addr) {
    s_flash_log.staged_fn_addr = (uint32_t)addr;

    // Nothing here executes the copied bytes - the real flash_erase_critical
    // is handed back instead - so this is the only check that the plugin
    // copied the routine, and copied all of it.
    const uint8_t *copy = (const uint8_t *)addr;
    for (uint32_t i = 0; i < SHIM_ERASE_FN_SIZE; i++) {
        if (copy[i] != __flash_erase_fn_start[i]) {
            s_flash_log.bad_staged_copy = 1;
            break;
        }
    }
    return (void *)flash_erase_critical;
}

// ---------------------------------------------------------------------------
// Ring buffer
// ---------------------------------------------------------------------------

// Under ORA_HOST_TEST the plugin's ORA_RING_BUF_DECLARE_32BIT declares a
// pointer rather than an array, so the harness can place the ring inside the
// SRAM the emulator serves from — the capture DMA writes there and nowhere
// else.  The name is the plugin's own; this shim is plugin-specific anyway.
extern volatile uint32_t *ring_buf;

void ora_host_test_set_ring_buf(volatile uint32_t *p) {
    ring_buf = p;
}

// ---------------------------------------------------------------------------
// NV storage access, for the harness
// ---------------------------------------------------------------------------

uint8_t *ora_host_test_nv_storage(void) {
    return __nv_storage_start;
}

uint32_t ora_host_test_nv_storage_size(void) {
    return SHIM_NV_STORAGE_SIZE;
}

// ---------------------------------------------------------------------------
// Metadata stand-in
// ---------------------------------------------------------------------------

// Replaces the firmware's metadata calls for keys the firmware doesn't define,
// so a scenario can test plugin failures the firmware's metadata can't
// produce:
// - a key whose most significant byte is 0xAA succeeds
// - the harness's array key returns the harness's elements
// Every other key is passed to the firmware.

#define STAND_IN_MAX_ELEMS 4u

static uint32_t stand_in_key;
static uint32_t stand_in_elems[STAND_IN_MAX_ELEMS];
static uint32_t stand_in_count;

// Enable the stand-in with an array key and its elements, or disable it with a
// count of 0.  Set before the plugin starts, as the plugin looks up its
// pointers then.
void rbcp_host_test_metadata_stand_in(uint32_t key, const uint32_t *elems, uint32_t count) {
    if (count > STAND_IN_MAX_ELEMS) {
        count = STAND_IN_MAX_ELEMS;
    }
    for (uint32_t i = 0; i < count; i++) {
        stand_in_elems[i] = elems[i];
    }
    stand_in_key = key;
    stand_in_count = count;
}

static bool stand_in_reserved(ora_metadata_key_t key) {
    return ((uint32_t)key >> 24) == 0xAAu;
}

static ora_result_t stand_in_str(ora_metadata_key_t key, const char **out) {
    if (stand_in_reserved(key)) {
        *out = "stand-in";
        return ORA_RESULT_OK;
    }
    ora_get_metadata_str_fn_t fw = ora_fn_lookup(ORA_ID_GET_METADATA_STR);
    return fw(key, out);
}

static ora_result_t stand_in_uint(ora_metadata_key_t key, uint32_t *out) {
    if (stand_in_reserved(key)) {
        *out = 0;
        return ORA_RESULT_OK;
    }
    ora_get_metadata_uint_fn_t fw = ora_fn_lookup(ORA_ID_GET_METADATA_UINT);
    return fw(key, out);
}

static ora_result_t stand_in_uint_at(ora_metadata_key_t key, uint32_t index, uint32_t *out) {
    if (stand_in_reserved(key) || ((uint32_t)key == stand_in_key)) {
        uint32_t count = stand_in_reserved(key) ? 1u : stand_in_count;
        if (index >= count) {
            return ORA_RESULT_INVALID_ARG;
        }
        *out = stand_in_reserved(key) ? 0u : stand_in_elems[index];
        return ORA_RESULT_OK;
    }
    ora_get_metadata_uint_at_fn_t fw = ora_fn_lookup(ORA_ID_GET_METADATA_UINT_AT);
    return fw(key, index, out);
}

// ---------------------------------------------------------------------------
// Plugin entry
// ---------------------------------------------------------------------------

// Identifiers the harness is withholding, and how many of them there are.
static uint32_t shim_withheld[ORA_HOST_TEST_WITHHOLD_MAX];
static uint32_t shim_withheld_count;

void ora_host_test_withhold_api(const uint32_t *ids, uint32_t count) {
    if (count > ORA_HOST_TEST_WITHHOLD_MAX) {
        count = ORA_HOST_TEST_WITHHOLD_MAX;
    }
    for (uint32_t i = 0; i < count; i++) {
        shim_withheld[i] = ids[i];
    }
    shim_withheld_count = count;
}

// The lookup the plugin is given.  Stands in front of the firmware's own so
// that a withheld identifier answers NULL, which is what a plugin sees on
// firmware older than the call, and to put the metadata stand-in in place of
// the firmware's metadata calls.
static void *shim_fn_lookup(api_id_t id) {
    for (uint32_t i = 0; i < shim_withheld_count; i++) {
        if (shim_withheld[i] == (uint32_t)id) {
            return NULL;
        }
    }
    if (stand_in_count != 0) {
        switch (id) {
            case ORA_ID_GET_METADATA_STR:
                return stand_in_str;
            case ORA_ID_GET_METADATA_UINT:
                return stand_in_uint;
            case ORA_ID_GET_METADATA_UINT_AT:
                return stand_in_uint_at;
            default:
                break;
        }
    }
    return ora_fn_lookup(id);
}

// The entry arguments.  The plugin reads the flags and the boot slot.  Their
// static RAM and stack fields describe a device, and on a host the plugin's
// data and stack are the host's, so those stay zero rather than an invented
// layout that nothing would honour.
static ora_entry_args_t shim_entry_args;

void rbcp_host_test_entry_args(uint8_t flags, uint8_t boot_slot) {
    shim_entry_args.flags = flags;
    shim_entry_args.boot_slot = boot_slot;
}

// Start the plugin.  Does not return: the plugin's main loop is infinite by
// design, so the harness runs this on a thread it is willing to abandon.
void ora_host_test_run_plugin(void) {
    rbcp_main(shim_fn_lookup, ORA_PLUGIN_TYPE_USER, &shim_entry_args);
}

// Version fields from the plugin's own header, so the harness can report which
// build of the plugin it exercised.
uint32_t ora_host_test_plugin_version(void) {
    return ((uint32_t)ora_plugin_header.major_version << 24)
         | ((uint32_t)ora_plugin_header.minor_version << 16)
         | ((uint32_t)ora_plugin_header.patch_version << 8)
         | (uint32_t)ora_plugin_header.build_version;
}
