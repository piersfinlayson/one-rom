// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

// Plugin routines dependent on PIO function

#include "include.h"
#include "piodma/piodma.h"

// ---------------------------------------------------------------------------
// Address-monitor emulation hooks
//
// On real hardware the address-monitor DMA is configured by writing DMA
// channel registers, and its ring write position is held in the channel's
// write_addr register.  Under emulation there are no such registers, so the
// firmware routes both through injected hooks (mirroring sram_to_host /
// set_host_sram_ptr): pio_setup_address_monitor_dma calls the injected
// configure callback with its block/SM/ring (so a wrong block is caught,
// not masked), and the ring write position is read from a slot the
// harness points at epio's live capture write pointer.
// ---------------------------------------------------------------------------
#if !REAL_HARDWARE
static monitor_dma_configure_fn_t s_host_monitor_dma_configure = NULL;

void set_host_monitor_dma_configure(monitor_dma_configure_fn_t fn) {
    s_host_monitor_dma_configure = fn;
}

static volatile uint32_t * volatile *s_host_monitor_write_slot = NULL;

void set_host_monitor_write_slot(volatile uint32_t * volatile *slot) {
    s_host_monitor_write_slot = slot;
}

// Generic test-yield hook storage (the hook is declared in functions.h, since
// the harness binds to the setter).  Defined here, in a firmware source
// compiled into the test build.
void (*onerom_test_yield_hook)(void) = NULL;

void set_onerom_test_yield_hook(void (*hook)(void)) {
    onerom_test_yield_hook = hook;
}
#endif // !REAL_HARDWARE

// Hand control to the test harness from inside a busy-wait.
//
// Expands to nothing on a device build, so it costs not one instruction in the
// capture path — a guarantee at every optimisation level, which an empty
// inline function would leave to the compiler.
//
// Only call this where the loop cannot proceed without more captured
// data.  Under emulation nothing advances while the firmware runs, so a yield
// is a one-way handover: control passes to the harness, which drives the next
// bus cycle and continues.  A yield issued when the loop could have continued
// therefore hands over a turn that is never returned, and the firmware ends up
// running behind the bus without the harness detecting it.
#if !REAL_HARDWARE
#define ONEROM_TEST_YIELD()                     \
    do {                                        \
        if (onerom_test_yield_hook != NULL) {   \
            onerom_test_yield_hook();           \
        }                                       \
    } while (0)
#else
#define ONEROM_TEST_YIELD() do { } while (0)
#endif

// Location holding the address-monitor DMA's current ring write position.
// The pointed-to value is the current write pointer and advances as the ring
// fills.  The returned slot itself is stable for the monitor's lifetime.
static inline volatile uint32_t * volatile *monitor_ring_write_pos_slot(void) {
#if REAL_HARDWARE
    return (volatile uint32_t * volatile *)&DMA_CH_REG(DMA_CH_ADDR_MONITOR)->write_addr;
#else
    return s_host_monitor_write_slot;
#endif
}

// GPIOs for X1 and X2 within the address span.  GPIO_NONE when absent.
typedef struct {
    uint8_t x1_gpio;
    uint8_t x2_gpio;
} v2_x_pin_gpios_t;

// Returns the 2-bit GPIO input override type for gpio from
// gpio_override_config, or GPIO_OVER_NORMAL (0) if not present or if
// gpio_override_config is NULL.
static uint8_t v2_get_gpio_override(
    const onerom_rom_slot_t *slot,
    uint8_t gpio
) {
    const onerom_alg_override_config_t *ovr = slot->alg->gpio_override_config;
    if (ovr == NULL || ovr == (const onerom_alg_override_config_t *)0xFFFFFFFF) {
        return GPIO_OVER_NORMAL;
    }
    for (uint8_t i = 0; i < ovr->param_len; i++) {
        if ((ovr->params[i] & 0x3Fu) == gpio) {
            return (uint8_t)((ovr->params[i] >> 6u) & 0x03u);
        }
    }
    return GPIO_OVER_NORMAL;
}

// Identifies the X1 and X2 GPIOs within the address span for Multi/Banked
// slots using the hardware metadata arrays HW->gpio_x1[] / HW->gpio_x2[].
//
// For each GPIO g in [addr_base, addr_base + num_addr_pins):
//   - chip address pins (pin_map->addr[]) are skipped.
//   - the full CS range [cs_base, cs_base + num_cs_pins) is skipped.  This
//     covers both real CS lines and any cs_ignore_index gap, and applies to
//     all slot types (Banked sets also have CS lines as gap bits in the
//     address span).
//   - remaining GPIOs are matched against HW->gpio_x1[] / HW->gpio_x2[].
//     If no match is found an internal error is logged.
//
// Returns {GPIO_NONE, GPIO_NONE} for Single slots.
static v2_x_pin_gpios_t v2_get_x_pin_gpios(
    const onerom_rom_slot_t *slot,
    uint8_t addr_base
) {
    v2_x_pin_gpios_t result = { GPIO_NONE, GPIO_NONE };
 
    if (slot->slot_type != ROM_SLOT_TYPE_MULTI_ROM &&
        slot->slot_type != ROM_SLOT_TYPE_BANKED_ROM) {
        return result;
    }
 
    const onerom_alg_addr_config_t *addr_alg = slot->alg->alg_addr;
    const onerom_alg_cs_config_t   *cs_alg   = slot->alg->alg_cs;
    const onerom_rom_pin_map_t     *pin_map   = slot->roms[0]->pin_map;
 
    uint8_t cs_base = cs_alg->gpio_base + cs_alg->base_cs_pin;
    uint8_t cs_end  = cs_base + cs_alg->num_cs_pins;
 
    for (uint8_t g = addr_base;
         g < (uint8_t)(addr_base + addr_alg->num_addr_pins); g++) {
 
        // Skip chip address pins.
        uint8_t is_addr = 0;
        for (uint8_t n = 0; n < MAX_ADDR_PINS; n++) {
            if (pin_map->addr[n] >= GPIO_NONE) break;
            if (pin_map->addr[n] == g) { is_addr = 1; break; }
        }
        if (is_addr) continue;
 
        // Skip CS range (real CS lines and any cs_ignore_index gap).
        if (g >= cs_base && g < cs_end) continue;
 
        // Match against hardware X pin arrays.
        uint8_t matched = 0;
        for (uint8_t j = 0; j < MAX_X_PIN_GPIOS; j++) {
            if (HW->gpio_x1[j] == g) {
                result.x1_gpio = g;
                matched = 1;
                break;
            }
        }
        if (!matched) {
            for (uint8_t j = 0; j < MAX_X_PIN_GPIOS; j++) {
                if (HW->gpio_x2[j] == g) {
                    result.x2_gpio = g;
                    matched = 1;
                    break;
                }
            }
        }
        if (!matched) {
            ERR("v2_get_x_pin_gpios: unidentified GPIO %u in address span "
                "(slot_type=%d)", (unsigned)g, slot->slot_type);
        }
    }
 
    return result;
}

// Samples AlgCs0 releases on, and arms on without a minimum CS-active time.
// At MONITOR_CS_0_SAMPLE_CYCLES apart they span less than the CS window of one
// access and much less than the break between two.
#define MONITOR_CS_0_SAMPLES 3

// SET's value is five bits.
#define MONITOR_MAX_SET 31u

// PIO cycles between one arming sample and the next.  With a minimum CS-active
// time the detector arms on one sample more than its starting count, so a pulse
// no longer than that count times these cycles isn't captured.
#define MONITOR_CS_0_SAMPLE_CYCLES 3u
#define MONITOR_CS_1_LONE_SAMPLE_CYCLES 4u
#define MONITOR_CS_1_SPLIT_SAMPLE_CYCLES 7u
#define MONITOR_CS_2_SAMPLE_CYCLES 2u

// The help and docs state this figure.
STATIC_ASSERT(
    (MONITOR_CS_0_SAMPLES - 1) * MONITOR_CS_0_SAMPLE_CYCLES * 1000u
        == ADDR_MON_UNSET_MIN_CS_ACT_NS * TARGET_FREQ_MHZ,
    "AlgCs0's unset arming samples don't span ADDR_MON_UNSET_MIN_CS_ACT_NS"
);

#define MONITOR_MIN_CS_ACT_NOT_SET 0xFFFFFFFFu

static inline uint32_t div_ceil(uint32_t n, uint32_t d) {
    return (n + d - 1u) / d;
}

// The minimum CS-active time in PIO cycles at the running clock, or
// MONITOR_MIN_CS_ACT_NOT_SET.  A per-slot value overrides the header's.
static uint32_t monitor_min_cs_act_cycles(const onerom_rom_slot_t *slot) {
    uint8_t value = ADDR_MON_MIN_CS_ACT_NOT_SET;
    const onerom_firmware_overrides_t *overrides = slot->firmware_overrides;
    if ((overrides != NULL) && (overrides != (void*)0xFFFFFFFF)) {
        value = onerom_firmware_overrides_addr_mon_min_cs_act(METADATA, overrides);
    }
    if (value == ADDR_MON_MIN_CS_ACT_NOT_SET) {
        value = onerom_metadata_header_addr_mon_min_cs_act(METADATA);
    }
    if (value == ADDR_MON_MIN_CS_ACT_NOT_SET) {
        return MONITOR_MIN_CS_ACT_NOT_SET;
    }

    // Counted in system clock cycles, so the CS monitor's divider has to be 1.
    const onerom_alg_cs_config_t *cs_alg = slot->alg->alg_cs;
    if ((cs_alg->clkdiv_int != 1) || (cs_alg->clkdiv_frac != 0)) {
        // LCOV_UNREACHABLE_START - the generator always writes a divider of 1.
        ERR("CS clkdiv %u/%u lengthens min CS active time",
            (unsigned)cs_alg->clkdiv_int, (unsigned)cs_alg->clkdiv_frac);
        // LCOV_UNREACHABLE_STOP
    }

    uint32_t ns = (uint32_t)value * ADDR_MON_MIN_CS_ACT_UNIT_NS;
    return div_ceil(ns * ora_get_sysclk_mhz(), 1000u);
}

#define MONITOR_CS_1_NO_LONE_PIN 0xFFu

// AlgCs1's lone select pin as an offset from base_cs_pin, or
// MONITOR_CS_1_NO_LONE_PIN.  A lone select pin is the only one on its side of
// the ignored pin.  Where both sides have one it is the lower.
static uint8_t monitor_cs_1_lone_pin(const onerom_alg_cs_config_t *cs_alg) {
    const onerom_alg_cs1_param_t *params = (const onerom_alg_cs1_param_t *)cs_alg->params;
    if (params->cs_ignore_index == 1) {
        return 0;
    }
    if (params->cs_ignore_index == cs_alg->num_cs_pins - 2) {
        return cs_alg->num_cs_pins - 1;
    }
    return MONITOR_CS_1_NO_LONE_PIN;
}

// Instructions in each CS monitor program, claimed before any is built because
// APIO_ADD_INSTR doesn't bounds check.  Per program, because a 40 pin part in
// /BYTE mode has 12 left and one figure for all of them would fail monitors
// that fit.
#define MONITOR_CS_0_INSTRS 9
#define MONITOR_CS_1_INSTRS 20
#define MONITOR_CS_1_LONE_INSTRS 13
#define MONITOR_CS_1_SPLIT_INSTRS 17
#define MONITOR_CS_2_INSTRS 14
#define MONITOR_CS_2_COUNTED_INSTRS 13

static uint8_t monitor_cs_instrs(const onerom_alg_cs_config_t *cs_alg,
                                 uint32_t min_cycles) {
    switch (cs_alg->alg) {
        case ALG_CS_0: return MONITOR_CS_0_INSTRS;
        case ALG_CS_1:
            if (min_cycles == MONITOR_MIN_CS_ACT_NOT_SET) {
                return MONITOR_CS_1_INSTRS;
            }
            if (monitor_cs_1_lone_pin(cs_alg) != MONITOR_CS_1_NO_LONE_PIN) {
                return MONITOR_CS_1_LONE_INSTRS;
            }
            return MONITOR_CS_1_SPLIT_INSTRS;
        case ALG_CS_2:
            if (min_cycles == MONITOR_MIN_CS_ACT_NOT_SET) {
                return MONITOR_CS_2_INSTRS;
            }
            return MONITOR_CS_2_COUNTED_INSTRS;
        default:       return APIO_MAX_PIO_INSTRS;
    }
}

// Instructions in the address-read monitor program.
#define MONITOR_ADDR_INSTRS 2

static uint8_t monitor_addr_block(void) {
    return (RUNTIME->addr_monitor_pio & ADDR_MONITOR_PIO_ADDR_BLOCK) >>
           ADDR_MONITOR_PIO_ADDR_BLOCK_SHIFT;
}

static uint8_t monitor_addr_sm(void) {
    return (RUNTIME->addr_monitor_pio & ADDR_MONITOR_PIO_ADDR_SM) >>
           ADDR_MONITOR_PIO_ADDR_SM_SHIFT;
}

static uint8_t monitor_cs_block(void) {
    return (RUNTIME->addr_monitor_pio & ADDR_MONITOR_PIO_CS_BLOCK) >>
           ADDR_MONITOR_PIO_CS_BLOCK_SHIFT;
}

static uint8_t monitor_cs_sm(void) {
    return (RUNTIME->addr_monitor_pio & ADDR_MONITOR_PIO_CS_SM) >>
           ADDR_MONITOR_PIO_CS_SM_SHIFT;
}

static ora_pio_gpiobase_t monitor_gpiobase(uint8_t gpio_base) {
    return (gpio_base == 0) ? ORA_PIO_GPIOBASE_0 : ORA_PIO_GPIOBASE_16;
}

static ora_result_t pio_setup_address_monitor_pios(void) {
    const onerom_rom_slot_t *slot = CURRENT_SLOT;
    const onerom_alg_cs_config_t *cs_alg = slot->alg->alg_cs;
    const onerom_alg_addr_config_t *addr_alg = slot->alg->alg_addr;

    // APIO_ASM_CONTINUE() rather than APIO_ASM_INIT(): this function extends
    // the PIO configuration built at boot rather than starting from scratch.
    // In emulation mode APIO_ASM_CONTINUE() is a no-op, preserving the
    // accumulated apio state so that epio_update_from_apio() can pick up the
    // new SM programs written here without disturbing already-running SMs.
    APIO_ASM_CONTINUE();

    // The monitor reuses the ROM serving blocks (keeping the third PIO block
    // free for user plugins): the CS monitor SM shares the CS/Data block and
    // the address-read monitor SM shares the address block.  Read both now.
    uint8_t cs_data_block = GET_PIO_BLOCK_INFO(RUNTIME->cs_data_pio_block_info);
    uint8_t addr_block = GET_PIO_BLOCK_INFO(RUNTIME->addr_pio_block_info);

    // The CS monitor (built first, below) signals "CS active" to the
    // address-read monitor SM via ADDR_MONITOR_IRQ.  PIO IRQ flags are
    // per-block, so when the two SMs are in different blocks the CS monitor
    // must set the flag in the address block using the cross-instance PREV/NEXT
    // form.  Derive the direction from the two block numbers so this survives
    // any future change to the block assignment, and keep the flag in the
    // (in-use) address block rather than the unused monitor block, so it is
    // clear which IRQs those blocks consume.
    uint16_t irq_set_instr;
    {
        uint8_t prev = (cs_data_block == 0) ? (uint8_t)(APIO_MAX_PIO_BLOCKS - 1)
                                            : (uint8_t)(cs_data_block - 1);
        uint8_t next = (uint8_t)((cs_data_block + 1) % APIO_MAX_PIO_BLOCKS);
        if (addr_block == cs_data_block) {
            irq_set_instr = APIO_IRQ_SET(ADDR_MONITOR_IRQ);
        } else if (addr_block == prev) {
            irq_set_instr = APIO_IRQ_SET_PREV(ADDR_MONITOR_IRQ);
        } else if (addr_block == next) {
            irq_set_instr = APIO_IRQ_SET_NEXT(ADDR_MONITOR_IRQ);
        } else {
            ERR("Address/CS monitor blocks %u/%u not adjacent",
                addr_block, cs_data_block);
            return ORA_RESULT_INTERNAL_ERROR;
        }
    }

    // Every JMP target below is relative to the program's start, so a program
    // works wherever its instructions are claimed.
    uint32_t min_cycles = monitor_min_cs_act_cycles(slot);
    uint8_t cs_monitor_instrs = monitor_cs_instrs(cs_alg, min_cycles);
    uint32_t cs_block = cs_data_block;
    uint32_t cs_sm = ORA_PIO_SM_ANY;
    uint32_t cs_first = ORA_PIO_INSTR_ANY;
    ora_result_t rc = ora_claim_pio(&cs_block, &cs_sm, &cs_first, cs_monitor_instrs,
                                    monitor_gpiobase(cs_alg->gpio_base), 0);
    if (rc != ORA_RESULT_OK) {
        return rc;
    }
    uint32_t addr_claim_block = addr_block;
    uint32_t addr_sm = ORA_PIO_SM_ANY;
    uint32_t addr_first = ORA_PIO_INSTR_ANY;
    rc = ora_claim_pio(&addr_claim_block, &addr_sm, &addr_first, MONITOR_ADDR_INSTRS,
                       monitor_gpiobase(addr_alg->gpio_base), 0);
    if (rc != ORA_RESULT_OK) {
        pio_release((uint8_t)cs_block, (uint8_t)cs_sm, (uint8_t)cs_first, cs_monitor_instrs);
        return rc;
    }
    uint8_t addr_monitor_pio = (uint8_t)(
        (addr_claim_block << ADDR_MONITOR_PIO_ADDR_BLOCK_SHIFT) |
        (addr_sm << ADDR_MONITOR_PIO_ADDR_SM_SHIFT) |
        (cs_block << ADDR_MONITOR_PIO_CS_BLOCK_SHIFT) |
        (cs_sm << ADDR_MONITOR_PIO_CS_SM_SHIFT));
    if (!addr_monitor_pio_record(addr_monitor_pio)) {
        pio_release((uint8_t)cs_block, (uint8_t)cs_sm, (uint8_t)cs_first, cs_monitor_instrs);
        pio_release((uint8_t)addr_claim_block, (uint8_t)addr_sm, (uint8_t)addr_first,
                    MONITOR_ADDR_INSTRS);
        return ORA_RESULT_IN_USE;
    }

    APIO_SET_BLOCK_FROM_VAR(cs_block, cs_first);

    //
    // CS Monitor
    //
    APIO_SET_SM_VAR(cs_sm);
    uint8_t base_cs_pin = cs_alg->base_cs_pin;
    uint8_t num_cs_pins = cs_alg->num_cs_pins;
    uint32_t execctrl = 0;
    uint32_t out_shiftdir = APIO_OUT_SHIFTDIR_L;
    switch (cs_alg->alg) {
        case ALG_CS_0: {
            // All CS pins contiguous - CS active == zero
            const onerom_alg_cs0_param_t *params = (const onerom_alg_cs0_param_t *)cs_alg->params;

            // Y counts samples that agree and is reloaded by any that does
            // not, so only an unbroken run moves the detector on.  Releasing
            // used to take one sample, so a CS glitch within an access re-armed
            // the detector and the address was captured twice.
            APIO_WRAP_BOTTOM();
            APIO_LABEL_NEW(cs_inactive);
            if (min_cycles == MONITOR_MIN_CS_ACT_NOT_SET) {
                APIO_ADD_INSTR(APIO_SET_Y(MONITOR_CS_0_SAMPLES - 1));
            } else {
                // The count can be too large for SET, so it is preloaded into
                // OSR below.
                APIO_ADD_INSTR(APIO_MOV_Y_OSR);
            }
            APIO_LABEL_NEW(cs_arming);
            APIO_ADD_INSTR(APIO_MOV_X_PINS);
            if (params->serve_cs_low_0 == 0) {
                // CS active == zero, so a non-zero sample is inactive
                APIO_ADD_INSTR(APIO_JMP_X_DEC(APIO_LABEL(cs_inactive)));
            } else {
                // CS active == non-zero (pins inverted)
                APIO_ADD_INSTR(APIO_JMP_NOT_X(APIO_LABEL(cs_inactive)));
            }
            APIO_ADD_INSTR(APIO_JMP_Y_DEC(APIO_LABEL(cs_arming)));

            APIO_ADD_INSTR(irq_set_instr);

            APIO_LABEL_NEW(cs_active);
            APIO_ADD_INSTR(APIO_SET_Y(MONITOR_CS_0_SAMPLES - 1));
            APIO_LABEL_NEW(cs_releasing);
            APIO_ADD_INSTR(APIO_MOV_X_PINS);
            if (params->serve_cs_low_0 == 0) {
                // a zero sample is still active
                APIO_ADD_INSTR(APIO_JMP_NOT_X(APIO_LABEL(cs_active)));
            } else {
                APIO_ADD_INSTR(APIO_JMP_X_DEC(APIO_LABEL(cs_active)));
            }
            APIO_WRAP_TOP();
            APIO_ADD_INSTR(APIO_JMP_Y_DEC(APIO_LABEL(cs_releasing)));

            // If multi-ROM mode, use only the first ROM's CS pins
            if ((params->first_rom_num_cs_pins > 0) && (params->first_rom_num_cs_pins < 0xFF)) {
                base_cs_pin = params->first_rom_cs_base;
                num_cs_pins = params->first_rom_num_cs_pins;
            }

            if (min_cycles != MONITOR_MIN_CS_ACT_NOT_SET) {
                APIO_TXF = div_ceil(min_cycles, MONITOR_CS_0_SAMPLE_CYCLES);
                APIO_SM_EXEC_INSTR(APIO_PULL_BLOCK);
            }
            break;
        }

        case ALG_CS_1: {
            const onerom_alg_cs1_param_t *params = (const onerom_alg_cs1_param_t *)cs_alg->params;
            uint8_t lone_pin = monitor_cs_1_lone_pin(cs_alg);

            if ((min_cycles != MONITOR_MIN_CS_ACT_NOT_SET) &&
                (lone_pin != MONITOR_CS_1_NO_LONE_PIN)) {
                // JMP PIN reads the lone select pin and the IN pins are the
                // select pins on the other side.  Neither includes the ignored
                // pin, so Y counts the arming samples instead of holding its
                // mask.
                APIO_WRAP_BOTTOM();
                APIO_LABEL_NEW(cs_inactive);
                APIO_ADD_INSTR(APIO_MOV_Y_OSR);
                APIO_LABEL_NEW(cs_arming);
                APIO_ADD_INSTR(APIO_JMP_PIN(APIO_LABEL(cs_inactive)));
                APIO_ADD_INSTR(APIO_MOV_X_PINS);
                APIO_ADD_INSTR(APIO_JMP_X_DEC(APIO_LABEL(cs_inactive)));
                APIO_ADD_INSTR(APIO_JMP_Y_DEC(APIO_LABEL(cs_arming)));

                APIO_ADD_INSTR(irq_set_instr);

                APIO_LABEL_NEW(cs_active);
                APIO_LABEL_NEW_OFFSET(cs_releasing, 3);
                APIO_ADD_INSTR(APIO_JMP_PIN(APIO_LABEL(cs_releasing)));
                APIO_ADD_INSTR(APIO_MOV_X_PINS);
                APIO_ADD_INSTR(APIO_JMP_NOT_X(APIO_LABEL(cs_active)));

                // cs_releasing: the delay puts the second look three cycles
                // after the first, as in test_if_inactive below.  Still active
                // on the second look means it was a glitch.
                APIO_ADD_INSTR(APIO_ADD_DELAY(APIO_NOP, 1));
                APIO_ADD_INSTR(APIO_JMP_PIN(APIO_LABEL(cs_inactive)));
                APIO_ADD_INSTR(APIO_MOV_X_PINS);
                APIO_WRAP_TOP();
                APIO_ADD_INSTR(APIO_JMP_NOT_X(APIO_LABEL(cs_active)));

                execctrl = APIO_EXECCTRL_JMP_PIN(base_cs_pin + lone_pin);
                if (lone_pin == 0) {
                    base_cs_pin += 2;
                }
                num_cs_pins -= 2;

                // JMP PIN reads a cycle before MOV, so a pulse one cycle
                // shorter is captured where the lone pin's edges lead the
                // others' by a cycle.
                APIO_TXF = div_ceil(min_cycles + 1, MONITOR_CS_1_LONE_SAMPLE_CYCLES);
                APIO_SM_EXEC_INSTR(APIO_PULL_BLOCK);
                break;
            }

            APIO_LABEL_NEW(cs_inactive);
            if (min_cycles == MONITOR_MIN_CS_ACT_NOT_SET) {
                APIO_ADD_INSTR(APIO_MOV_X_PINS);
                APIO_LABEL_NEW_OFFSET(check2, 2);
                APIO_ADD_INSTR(APIO_JMP_NOT_X(APIO_LABEL(check2)));
                APIO_ADD_INSTR(APIO_JMP_X_NOT_Y(APIO_LABEL(cs_inactive)));
                APIO_ADD_INSTR(APIO_MOV_X_PINS);
                APIO_LABEL_NEW_OFFSET(check3, 2);
                APIO_ADD_INSTR(APIO_JMP_NOT_X(APIO_LABEL(check3)));
                APIO_ADD_INSTR(APIO_JMP_X_NOT_Y(APIO_LABEL(cs_inactive)));
                APIO_ADD_INSTR(APIO_MOV_X_PINS);
                APIO_LABEL_NEW_OFFSET(check4, 2);
                APIO_ADD_INSTR(APIO_JMP_NOT_X(APIO_LABEL(check4)));
                APIO_ADD_INSTR(APIO_JMP_X_NOT_Y(APIO_LABEL(cs_inactive)));
                APIO_ADD_INSTR(APIO_MOV_X_PINS);
                APIO_LABEL_NEW_OFFSET(cs_active, 2);
                APIO_ADD_INSTR(APIO_JMP_NOT_X(APIO_LABEL(cs_active)));
                APIO_ADD_INSTR(APIO_JMP_X_NOT_Y(APIO_LABEL(cs_inactive)));

                // cs_active:
                APIO_ADD_INSTR(irq_set_instr);

                // Preload Y with the mask of the ignored CS pin
                APIO_TXF = (1 << params->cs_ignore_index);
                APIO_SM_EXEC_INSTR(APIO_PULL_BLOCK);
                APIO_SM_EXEC_INSTR(APIO_MOV_Y_OSR);
            } else {
                // Both sides of the ignored pin have two or more select pins.
                // Each read is shifted out of OSR with the ignored pin's bit
                // discarded, so Y counts the arming samples from a value
                // preloaded into ISR.
                uint32_t ignore_mask = 1u << params->cs_ignore_index;
                if (ignore_mask > MONITOR_MAX_SET) {
                    // LCOV_UNREACHABLE_START - no chip type has more than four
                    // select pins, so with two or more on each side the
                    // ignored pin is the third.
                    ERR("AlgCs1 ignored pin %u is out of SET's range",
                        (unsigned)params->cs_ignore_index);
                    return ORA_RESULT_INTERNAL_ERROR;
                    // LCOV_UNREACHABLE_STOP
                }

                APIO_ADD_INSTR(APIO_MOV_Y_ISR);
                APIO_LABEL_NEW(cs_arming);
                APIO_ADD_INSTR(APIO_MOV_OSR_PINS);
                APIO_ADD_INSTR(APIO_OUT_X(params->cs_ignore_index));
                APIO_ADD_INSTR(APIO_JMP_X_DEC(APIO_LABEL(cs_inactive)));
                APIO_ADD_INSTR(APIO_OUT_NULL(1));
                APIO_ADD_INSTR(APIO_OUT_X(num_cs_pins - params->cs_ignore_index - 1));
                APIO_ADD_INSTR(APIO_JMP_X_DEC(APIO_LABEL(cs_inactive)));
                APIO_ADD_INSTR(APIO_JMP_Y_DEC(APIO_LABEL(cs_arming)));

                APIO_ADD_INSTR(irq_set_instr);
                APIO_ADD_INSTR(APIO_SET_Y(ignore_mask));

                out_shiftdir = APIO_OUT_SHIFTDIR_R;

                APIO_TXF = div_ceil(min_cycles, MONITOR_CS_1_SPLIT_SAMPLE_CYCLES);
                APIO_SM_EXEC_INSTR(APIO_PULL_BLOCK);
                APIO_SM_EXEC_INSTR(APIO_MOV_ISR_OSR);
            }

            // Releasing is confirmed by a second sample, as in AlgCs0.  Two
            // rather than three because Y is taken by the ignored pin's mask.
            APIO_WRAP_BOTTOM();
            APIO_LABEL_NEW(test_if_inactive);
            APIO_ADD_INSTR(APIO_MOV_X_PINS);
            APIO_ADD_INSTR(APIO_JMP_NOT_X(APIO_LABEL(test_if_inactive)));
            APIO_LABEL_NEW_OFFSET(releasing, 2);
            APIO_ADD_INSTR(APIO_JMP_X_NOT_Y(APIO_LABEL(releasing)));
            APIO_ADD_INSTR(APIO_JMP(APIO_LABEL(test_if_inactive)));

            // releasing: still active on a second look means it was a glitch
            APIO_ADD_INSTR(APIO_MOV_X_PINS);
            APIO_ADD_INSTR(APIO_JMP_NOT_X(APIO_LABEL(test_if_inactive)));
            APIO_WRAP_TOP();
            APIO_ADD_INSTR(APIO_JMP_X_NOT_Y(APIO_LABEL(cs_inactive)));
            // cs_pin_2nd_match still active - wrap back to test_if_inactive
            break;
        }

        case ALG_CS_2: {
            // Enable + address-qualified select (23QL384).  The chip is
            // selected when the enable line is asserted AND the qualifier pins
            // do not match the deselect pattern.  The CS-active predicate here
            // must track the serving SM's, built in setup_serving_pios()
            // (piorom2.c) - if one changes, so must the other.
            //
            // Unlike the serving SM this debounces, as the AlgCs0/AlgCs1
            // monitors do: four consecutive active samples before an access is
            // taken as real, or enough to span the minimum CS-active time where
            // one is set.  Only the enable is debounced.  The qualifiers are
            // address lines, which settle ahead of the enable being asserted,
            // and are read once the enable has held low - so sampling them once
            // at that point is later, not earlier, than debouncing them.
            const onerom_alg_cs2_param_t *params =
                (const onerom_alg_cs2_param_t *)cs_alg->params;

            APIO_WRAP_BOTTOM();
            APIO_LABEL_NEW(cs_inactive);
            if (min_cycles == MONITOR_MIN_CS_ACT_NOT_SET) {
                APIO_ADD_INSTR(APIO_JMP_PIN(APIO_LABEL(cs_inactive)));
                APIO_ADD_INSTR(APIO_JMP_PIN(APIO_LABEL(cs_inactive)));
                APIO_ADD_INSTR(APIO_JMP_PIN(APIO_LABEL(cs_inactive)));
                APIO_ADD_INSTR(APIO_JMP_PIN(APIO_LABEL(cs_inactive)));
            } else {
                // Y holds the deselect pattern, so X counts the samples from a
                // value preloaded into OSR below.
                APIO_ADD_INSTR(APIO_MOV_X_OSR);
                APIO_LABEL_NEW(cs_arming);
                APIO_ADD_INSTR(APIO_JMP_PIN(APIO_LABEL(cs_inactive)));
                APIO_ADD_INSTR(APIO_JMP_X_DEC(APIO_LABEL(cs_arming)));
            }

            // Enable held low: selected unless the qualifier pins read the
            // deselect pattern preloaded into Y.
            APIO_ADD_INSTR(APIO_MOV_X_PINS);
            APIO_LABEL_NEW_OFFSET(cs_active, 2);
            APIO_ADD_INSTR(APIO_JMP_X_NOT_Y(APIO_LABEL(cs_active)));
            APIO_ADD_INSTR(APIO_JMP(APIO_LABEL(cs_inactive)));

            // cs_active:
            APIO_ADD_INSTR(irq_set_instr);

            // Hold until the enable is released or the host addresses a
            // deselected range.  Either way, re-arm through the debounce: a
            // host that walks the address from a deselected range back into a
            // selected one, without ever releasing the enable, is a fresh
            // access and must produce a fresh capture.
            // Either release is confirmed by a second look, as in AlgCs0.
            // Both the enable and the qualifiers can glitch.
            APIO_LABEL_NEW(cs_active_poll);
            APIO_LABEL_NEW_OFFSET(cs_releasing, 3);
            APIO_ADD_INSTR(APIO_JMP_PIN(APIO_LABEL(cs_releasing)));
            APIO_ADD_INSTR(APIO_MOV_X_PINS);
            APIO_ADD_INSTR(APIO_JMP_X_NOT_Y(APIO_LABEL(cs_active_poll)));

            // cs_releasing: back either way means it was a glitch
            APIO_ADD_INSTR(APIO_JMP_PIN(APIO_LABEL(cs_inactive)));
            APIO_ADD_INSTR(APIO_MOV_X_PINS);
            APIO_WRAP_TOP();
            APIO_ADD_INSTR(APIO_JMP_X_NOT_Y(APIO_LABEL(cs_active_poll)));

            // This SM's IN pins are the qualifier span, not the CS range, and
            // JMP_PIN is the enable line (an offset from gpio_base, as in the
            // serving SM).  Read base_cs_pin before overwriting it.
            execctrl = APIO_EXECCTRL_JMP_PIN(cs_alg->base_cs_pin);
            base_cs_pin = params->base_qualifier_pin;
            num_cs_pins = params->num_qualifier_pins;

            // Preload Y with the qualifier deselect pattern via TXF rather
            // than SET_Y, as the pattern may exceed the 5-bit SET immediate.
            APIO_TXF = params->qualifier_inactive_pattern;
            APIO_SM_EXEC_INSTR(APIO_PULL_BLOCK);
            APIO_SM_EXEC_INSTR(APIO_MOV_Y_OSR);

            if (min_cycles != MONITOR_MIN_CS_ACT_NOT_SET) {
                // The qualifier pins are read after the last sample, so a pulse
                // they end must be longer to be captured.  A select by the
                // qualifier pins alone, with the enable held active, isn't
                // timed.
                APIO_TXF = div_ceil(min_cycles, MONITOR_CS_2_SAMPLE_CYCLES);
                APIO_SM_EXEC_INSTR(APIO_PULL_BLOCK);
            }
            break;
        }

        default:
            ERR("Unsupported CS algorithm: %d", cs_alg->alg);
            break;
    }

    APIO_SM_CLKDIV_SET(cs_alg->clkdiv_int, cs_alg->clkdiv_frac);
    APIO_SM_EXECCTRL_SET(execctrl);
    APIO_SM_SHIFTCTRL_SET(
        APIO_IN_COUNT(num_cs_pins) |
        APIO_IN_SHIFTDIR_L |
        out_shiftdir
    );
    APIO_SM_PINCTRL_SET(
        APIO_IN_BASE(base_cs_pin)
    );
    APIO_SM_JMP_TO_START();

    APIO_END_BLOCK_FROM(cs_first);

    //
    // Address read monitor
    //
    // There is currently only a single address algorithm.  Its block's
    // GPIOBASE may differ from the CS/data block's — 32-pin ROMs have the
    // address pins in the upper GPIO bank (base 16) while CS/data stay in the
    // lower bank (base 0).  Each claim above passes its own block's GPIOBASE.
    APIO_SET_BLOCK_FROM_VAR(addr_claim_block, addr_first);
    APIO_SET_SM_VAR(addr_sm);

    APIO_ADD_INSTR(APIO_WAIT_IRQ_HIGH(ADDR_MONITOR_IRQ));
    APIO_WRAP_TOP();
    APIO_ADD_INSTR(APIO_IN_PINS(addr_alg->num_addr_pins));

    APIO_SM_CLKDIV_SET(1, 0);
    APIO_SM_EXECCTRL_SET(0);
    APIO_SM_SHIFTCTRL_SET(
        APIO_AUTOPUSH        |
        APIO_PUSH_THRESH(addr_alg->num_addr_pins) |
        APIO_IN_SHIFTDIR_L
    );
    APIO_SM_PINCTRL_SET(
        APIO_IN_BASE(addr_alg->base_addr_pin)
    );
    APIO_SM_JMP_TO_START();

    APIO_END_BLOCK_FROM(addr_first);

    return ORA_RESULT_OK;
}

#if REAL_HARDWARE
// RX FIFO register pointer for an arbitrary PIO block/SM, built on the public
// per-block APIO macros (block index N addresses APIO instance N).  Used so the
// address-monitor DMA reads from whichever block the monitor SM is in, rather
// than a fixed block.
static inline volatile uint32_t *sm_rxf_ptr(uint8_t block, uint8_t sm) {
    switch (block) {
        case 0:  return &APIO0_SM_RXF(sm);
        case 1:  return &APIO1_SM_RXF(sm);
        default: return &APIO2_SM_RXF(sm);
    }
}
#endif // REAL_HARDWARE

static void pio_setup_address_monitor_dma(
    uint8_t dma_ch,
    uint8_t block,
    uint8_t sm_addr_read,
    volatile uint32_t *ring_buf,
    uint8_t ring_size_log2,
    uint8_t data_size,
    uint8_t high_priority
) {
#if REAL_HARDWARE
    uint32_t dma_data_size;
    if (data_size == 8) {
        dma_data_size = DMA_CTRL_TRIG_DATA_SIZE_8BIT;
    } else if (data_size == 16) {
        dma_data_size = DMA_CTRL_TRIG_DATA_SIZE_16BIT;
    } else {
        dma_data_size = DMA_CTRL_TRIG_DATA_SIZE_32BIT;
    }

    // SM RX FIFO -> ring_buf circular write.  Read from the block the monitor
    // address-read SM was placed in, not a fixed block.
    volatile dma_ch_reg_t *dma_reg = DMA_CH_REG(dma_ch);
    dma_reg->read_addr = (uint32_t)sm_rxf_ptr(block, sm_addr_read);
    dma_reg->write_addr = (uint32_t)ring_buf;
    dma_reg->transfer_count = 0xffffffff;
    dma_reg->ctrl_trig =
        DMA_CTRL_TRIG_EN |
        dma_data_size |
        // ROM serving's channels (piorom2.c) run at normal priority, so at
        // high priority this channel is arbitrated ahead of them - see
        // ora_address_monitor_priority_t for the trade.
        (high_priority ? DMA_CTRL_TRIG_PRIORITY_HIGH : 0) |
        DMA_CTRL_RING_SIZE(ring_size_log2) |
        DMA_CTRL_RING_SEL |
        DMA_CTRL_INCR_WRITE |
        DMA_CTRL_TRIG_CHAIN_TO(dma_ch) |
        DMA_CTRL_TRIG_TREQ_SEL(
            APIO_DREQ_PIO_X_SM_Y_RX(
                block,
                sm_addr_read
            )
        );
#else // !REAL_HARDWARE
    // No DMA registers under emulation: pass the block/SM/ring to the injected
    // configure hook, which wires up epio's capture channel from them (so a
    // wrong block is caught).
    (void)dma_ch;
    (void)high_priority;
    if (s_host_monitor_dma_configure != NULL) {
        s_host_monitor_dma_configure(block, sm_addr_read, (void *)ring_buf,
                                     ring_size_log2, data_size);
    }
#endif // REAL_HARDWARE
}

ora_result_t pio_setup_address_monitor(
    volatile uint32_t *ring_buf,
    uint8_t ring_entries_log2,
    ora_monitor_mode_t mode,
    uint8_t data_size,
    const ora_address_monitor_options_t *options
) {
    (void)mode;

    // Read only the fields the caller's size covers.  Both fields shipped
    // together, so one check covers them.
    uint8_t high_priority = 0;
    if (options != NULL) {
        if (options->size < sizeof(ora_address_monitor_options_t)) {
            return ORA_RESULT_INVALID_SIZE;
        }
        if (options->priority > ORA_ADDRESS_MONITOR_PRIORITY_HIGH) {
            return ORA_RESULT_INVALID_ARG;
        }
        high_priority = (options->priority == ORA_ADDRESS_MONITOR_PRIORITY_HIGH);
    }

    uint32_t bytes_per_entry_log2 = __builtin_ctz(data_size / 8); // 8->0, 16->1, 32->2
    uint32_t ring_size_log2 = ring_entries_log2 + bytes_per_entry_log2;
    uint32_t ring_size = 1u << ring_size_log2;

    // Check ring_buf is valid and aligned to ring size
    if (ring_buf == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }
    if (((uintptr_t)ring_buf % ring_size) != 0) {
        return ORA_RESULT_INVALID_SIZE;
    }

    ora_result_t rc = pio_setup_address_monitor_pios();
    if (rc != ORA_RESULT_OK) {
        return rc;
    }
    pio_setup_address_monitor_dma(
        DMA_CH_ADDR_MONITOR,
        monitor_addr_block(),
        monitor_addr_sm(),
        ring_buf,
        ring_size_log2,
        data_size,
        high_priority
    );

    return ORA_RESULT_OK;
}

// Maps a logical chip address (host-visible A_n values, chip0) to the SRAM
// table index where that address's data is stored.
//
// Word size and A-1:
//   word_size == 8:  logical_addr is a plain byte address. Every address
//                    line, including the least-significant, is a scattered
//                    GPIO in pin_map->addr[]. addr[n] holds A_n's GPIO.
//   word_size == 16: the ROM serves 16-bit words as two adjacent bytes in
//                    the table. The least-significant logical address bit
//                    is A-1 — it selects the low (A-1=0) or high (A-1=1)
//                    byte within a word and is NOT a scattered GPIO: it is
//                    bit 0 of the table index. pin_map->addr[] holds
//                    A0..A_n (the word-address lines) only. So the word
//                    address is (logical_addr >> 1), scattered through
//                    addr[], and A-1 (logical_addr & 1) is OR'd back in as
//                    the table-index LSB: index = (scatter(word) << 1) | A-1.
//
// Step 1: scatter logical address bits to their GPIO bit positions.
//   NORMAL:     table bit = logical bit.
//   INVERT:     table bit = ~logical bit.  The GPIO is inverted so the PIO
//               sees ~A_n.  The pre-processor indexes the table by that
//               post-override value, so the table bit for A_n = b is ~b.
//   GPIO_OVER_LOW:  table bit = 0 regardless.
//   GPIO_OVER_HIGH: table bit = 1 regardless.
//
// Step 2: CS bits (Multi only).
//   For Multi, chip0's CS line(s) must be 1 in the table index (active-high
//   serving convention - serve_cs_low_0 == 1).  INVERT on a CS line normalises
//   the physical GPIO polarity to produce this state, so the target bit value
//   is always 1 for chip0 CS active and no INVERT check is needed here.  Only
//   GPIO_OVER_LOW prevents the target being met.
//   Single/Banked sets need no action: CS bits default to 0, which is the
//   correct active-low state for those types.
//
// Step 3: Banked X bits.
//   Currently targets bank 0 only (X bits remain 0).
//   TODO: add explicit bank selection when required.
uint32_t pio_map_addr_to_phys(
    const onerom_rom_slot_t *slot,
    uint32_t logical_addr
) {
    const onerom_alg_addr_config_t *addr_alg = slot->alg->alg_addr;
    const onerom_alg_data_config_t *data_alg = slot->alg->alg_data;
    const onerom_rom_pin_map_t     *pin_map   = slot->roms[0]->pin_map;
    uint8_t  addr_base = addr_alg->gpio_base + addr_alg->base_addr_pin;
    uint32_t physical  = 0;

    // For 16-bit serving, A-1 is the least-significant logical address bit
    // and maps directly to the table-index LSB (selecting the low/high byte
    // of the adjacent-byte word pair), rather than to a scattered GPIO in
    // addr[].  Split it off here.  addr[] is scattered over the word address
    // (logical_addr >> 1), and a_minus_1 is re-applied as bit 0 at the end.
    uint8_t  word_size = data_alg->word_size;
    uint32_t a_minus_1 = 0;
    uint32_t addr_bits = logical_addr;
    if (word_size == 16u) {
        a_minus_1 = logical_addr & 1u;
        addr_bits = logical_addr >> 1;
    }

    // Step 1: address bits.
    for (uint8_t n = 0; n < MAX_ADDR_PINS; n++) {
        uint8_t gpio = pin_map->addr[n];
        if (gpio >= GPIO_NONE) break;

        uint8_t bit_pos     = gpio - addr_base;
        uint8_t logical_bit = (uint8_t)((addr_bits >> n) & 1u);
        uint8_t override    = v2_get_gpio_override(slot, gpio);

        switch (override) {
            case GPIO_OVER_NORMAL:
                if (logical_bit) physical |= (1u << bit_pos);
                break;
            case GPIO_OVER_INVERT:
                if (!logical_bit) physical |= (1u << bit_pos);
                break;
            case GPIO_OVER_LOW:
                break;
            case GPIO_OVER_HIGH:
                physical |= (1u << bit_pos);
                break;
            default:
                break;
        }
    }

    // Step 2: CS bits (Multi only).
    if (slot->slot_type == ROM_SLOT_TYPE_MULTI_ROM) {
        const onerom_alg_cs_config_t *cs_alg = slot->alg->alg_cs;

        switch (cs_alg->alg) {
            case ALG_CS_0: {
                const onerom_alg_cs0_param_t *cs_params =
                    (const onerom_alg_cs0_param_t *)cs_alg->params;
                uint8_t cs_base = cs_alg->gpio_base + cs_params->first_rom_cs_base;
                uint8_t cs_end  = cs_base + cs_params->first_rom_num_cs_pins;
                for (uint8_t g = cs_base; g < cs_end; g++) {
                    uint8_t bit_pos  = g - addr_base;
                    uint8_t override = v2_get_gpio_override(slot, g);
                    switch (override) {
                        case GPIO_OVER_NORMAL:
                        case GPIO_OVER_INVERT:
                        case GPIO_OVER_HIGH:
                            physical |= (1u << bit_pos);
                            break;
                        case GPIO_OVER_LOW:
                            ERR("pio_map_addr_to_phys: CS GPIO %u GPIO_OVER_LOW in "
                                "Multi slot; chip0 CS cannot be made active",
                                (unsigned)g);
                            break;
                        default:
                            break;
                    }
                }
                break;
            }
            case ALG_CS_1: {
                const onerom_alg_cs1_param_t *cs_params =
                    (const onerom_alg_cs1_param_t *)cs_alg->params;
                uint8_t cs_base = cs_alg->gpio_base + cs_alg->base_cs_pin;
                for (uint8_t i = 0; i < cs_alg->num_cs_pins; i++) {
                    if (i == cs_params->cs_ignore_index) continue;
                    uint8_t g        = cs_base + i;
                    uint8_t bit_pos  = g - addr_base;
                    uint8_t override = v2_get_gpio_override(slot, g);
                    switch (override) {
                        case GPIO_OVER_NORMAL:
                        case GPIO_OVER_INVERT:
                        case GPIO_OVER_HIGH:
                            physical |= (1u << bit_pos);
                            break;
                        case GPIO_OVER_LOW:
                            ERR("pio_map_addr_to_phys: CS GPIO %u GPIO_OVER_LOW in "
                                "Multi slot", (unsigned)g);
                            break;
                        default:
                            break;
                    }
                }
                break;
            }
            case ALG_CS_2:
            default:
                // AlgCs2 selects on a single enable line plus address
                // qualifiers, which cannot express a Multi set's per-chip
                // select.  Every Multi combination of the only chip type that
                // resolves to it (23QL384) fails to generate, so reaching
                // here means the metadata is inconsistent.
                ERR("pio_map_addr_to_phys: unsupported CS algorithm %d for "
                    "Multi slot", cs_alg->alg);
                break;
        }
    }

    // Step 3: Banked X bits — target bank 0 only (X bits remain 0).
    // TODO: add explicit bank selection when required.

    // Step 4: 16-bit A-1 — the byte-within-word select is the table-index
    // LSB.  The scatter above produced the word-address index in the GPIO
    // bit positions.  Shift it up by one and OR in A-1 so that adjacent
    // logical bytes map to adjacent table offsets.
    if (word_size == 16u) {
        physical = (physical << 1) | a_minus_1;
    }

    return physical;
}

// Maps a logical data byte to the physical byte to store in the SRAM table.
// Scatters logical data bit d to bit position (data_pin_gpios[d] - data_base)
// applying the GPIO override at each position.
uint32_t pio_map_data_to_phys(
    const onerom_rom_slot_t *slot,
    uint32_t logical_data
) {
    const onerom_alg_data_config_t *data_alg = slot->alg->alg_data;
    const onerom_rom_pin_map_t     *pin_map   = slot->roms[0]->pin_map;
    uint8_t  data_base = data_alg->gpio_base + data_alg->base_data_pin;
    uint8_t  num_data  = data_alg->word_size;   /* 8 or 16 */
    uint32_t physical  = 0;
 
    for (uint8_t d = 0; d < num_data; d++) {
        uint8_t gpio = pin_map->data[d];
        if (gpio >= GPIO_NONE) continue;
 
        uint8_t bit_pos     = gpio - data_base;
        uint8_t logical_bit = (uint8_t)((logical_data >> d) & 1u);
        uint8_t override    = v2_get_gpio_override(slot, gpio);
 
        switch (override) {
            case GPIO_OVER_NORMAL:
                if (logical_bit) physical |= (1u << bit_pos);
                break;
            case GPIO_OVER_INVERT:
                if (!logical_bit) physical |= (1u << bit_pos);
                break;
            case GPIO_OVER_LOW:
                break;
            case GPIO_OVER_HIGH:
                physical |= (1u << bit_pos);
                break;
            default:
                break;
        }
    }
 
    return physical;
}

// pio_demangle_observed_addr: converts a ring buffer entry (post-override
// PIO-visible GPIO bitmap) to the address observed on the device's address
// lines, with optional control pin activity checking.  This is the body shared
// with pio_demangle_addr, which wraps it with the 16-bit A-1 fold.  See the ORA
// API docs (ora_demangle_observed_addr_fn_t / ora_demangle_addr_fn_t) for the
// observed-vs-logical-byte-address distinction.
//
// physical_addr is post-override: PIOs always read post-override values from
// IN PINS, so ring buffer entries already reflect PIO-visible values.  Address
// bits are extracted from pin_map->addr[] at their raw GPIO bit positions (no
// A-1 fold), which is the value present on the observed lines.
//
// Control pin check (check_control_pins != 0):
//   AlgCs0, Single/Banked: verify all CS pins are in the active-low state (0).
//   AlgCs0, Multi:         verify chip0 CS sub-range is active-high (1), then
//                          verify X pins are inactive (0).
//   AlgCs1, Single/Banked: verify real CS pins (excluding cs_ignore_index)
//                          are in the active-low state (0).
//   AlgCs2, Single/Banked: verify the enable line is active-low (0), then that
//                          the qualifier field does not read the deselect
//                          pattern (which would mean the host addressed a range
//                          the chip does not serve).
//
// Address extraction:
//   NORMAL:     logical bit = physical bit.
//   INVERT:     logical bit = ~physical bit (ring buffer has post-INVERT value -
//               invert to recover original chip pin value).
//   GPIO_OVER_LOW:  logical bit = 0 (forced - contains no information).
//   GPIO_OVER_HIGH: logical bit = 1.
ora_result_t pio_demangle_observed_addr(
    const onerom_rom_slot_t *slot,
    uint32_t physical_addr,
    uint32_t *logical_addr_out,
    uint8_t check_control_pins
) {
    if (logical_addr_out == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }

    const onerom_alg_addr_config_t *addr_alg = slot->alg->alg_addr;
    const onerom_alg_cs_config_t   *cs_alg   = slot->alg->alg_cs;
    const onerom_rom_pin_map_t     *pin_map   = slot->roms[0]->pin_map;
    uint8_t addr_base = addr_alg->gpio_base + addr_alg->base_addr_pin;

    if (check_control_pins) {
        switch (cs_alg->alg) {
            case ALG_CS_0: {
                const onerom_alg_cs0_param_t *cs_params =
                    (const onerom_alg_cs0_param_t *)cs_alg->params;
                uint8_t expected_active = cs_params->serve_cs_low_0;

                // For Multi, check only chip0's CS sub-range.  Checking the
                // full CS range would include X pins (which are 0 for a chip0
                // access) and return false positives against expected_active=1.
                uint8_t cs_check_base, cs_check_count;
                if (slot->slot_type == ROM_SLOT_TYPE_MULTI_ROM) {
                    cs_check_base  = cs_alg->gpio_base
                                   + cs_params->first_rom_cs_base;
                    cs_check_count = cs_params->first_rom_num_cs_pins;
                } else {
                    cs_check_base  = cs_alg->gpio_base + cs_alg->base_cs_pin;
                    cs_check_count = cs_alg->num_cs_pins;
                }

                for (uint8_t i = 0; i < cs_check_count; i++) {
                    uint8_t g            = cs_check_base + i;
                    uint8_t bit_pos      = g - addr_base;
                    uint8_t physical_bit = (uint8_t)((physical_addr >> bit_pos)
                                                      & 1u);
                    uint8_t override     = v2_get_gpio_override(slot, g);

                    switch (override) {
                        case GPIO_OVER_NORMAL:
                        case GPIO_OVER_INVERT:
                            // physical_addr is post-override.  Compare directly.
                            if (physical_bit != expected_active) {
                                return ORA_RESULT_CONTROL_PIN_ACTIVE;
                            }
                            break;
                        case GPIO_OVER_LOW:
                            if (expected_active != 0u) {
                                return ORA_RESULT_CONTROL_PIN_ACTIVE;
                            }
                            break;
                        case GPIO_OVER_HIGH:
                            if (expected_active != 1u) {
                                return ORA_RESULT_CONTROL_PIN_ACTIVE;
                            }
                            break;
                        default:
                            break;
                    }
                }

                // Multi: fail if any X pin is active (=1), indicating a
                // secondary chip is being addressed.
                if (slot->slot_type == ROM_SLOT_TYPE_MULTI_ROM) {
                    v2_x_pin_gpios_t xp = v2_get_x_pin_gpios(slot, addr_base);
                    uint8_t x_gpios[2]  = { xp.x1_gpio, xp.x2_gpio };
                    for (uint8_t xi = 0; xi < 2; xi++) {
                        if (x_gpios[xi] >= GPIO_NONE) continue;
                        uint8_t bit_pos = x_gpios[xi] - addr_base;
                        if ((uint8_t)((physical_addr >> bit_pos) & 1u) != 0u) {
                            return ORA_RESULT_CONTROL_PIN_ACTIVE;
                        }
                    }
                }
                break;
            }

            case ALG_CS_1: {
                // AlgCs1 is Single/Banked only.  Active-low (expected = 0).
                const onerom_alg_cs1_param_t *cs_params =
                    (const onerom_alg_cs1_param_t *)cs_alg->params;
                uint8_t cs_base = cs_alg->gpio_base + cs_alg->base_cs_pin;

                for (uint8_t i = 0; i < cs_alg->num_cs_pins; i++) {
                    if (i == cs_params->cs_ignore_index) continue;
                    uint8_t g            = cs_base + i;
                    uint8_t bit_pos      = g - addr_base;
                    uint8_t physical_bit = (uint8_t)((physical_addr >> bit_pos)
                                                      & 1u);
                    uint8_t override     = v2_get_gpio_override(slot, g);

                    switch (override) {
                        case GPIO_OVER_NORMAL:
                        case GPIO_OVER_INVERT:
                            if (physical_bit != 0u) {
                                return ORA_RESULT_CONTROL_PIN_ACTIVE;
                            }
                            break;
                        case GPIO_OVER_LOW:
                            /* forced to 0 = active - always passes */
                            break;
                        case GPIO_OVER_HIGH:
                            /* forced to 1 = inactive - always fails */
                            return ORA_RESULT_CONTROL_PIN_ACTIVE;
                        default:
                            break;
                    }
                }
                break;
            }

            case ALG_CS_2: {
                // Enable + address-qualified select.  Two conditions, matching
                // the CS monitor SM: the enable line must be asserted (active
                // low, like AlgCs1), and the qualifier field must not read the
                // deselect pattern.
                const onerom_alg_cs2_param_t *cs_params =
                    (const onerom_alg_cs2_param_t *)cs_alg->params;

                uint8_t enable_gpio = cs_alg->gpio_base + cs_alg->base_cs_pin;
                uint8_t bit_pos     = enable_gpio - addr_base;
                uint8_t override    = v2_get_gpio_override(slot, enable_gpio);

                switch (override) {
                    case GPIO_OVER_NORMAL:
                    case GPIO_OVER_INVERT:
                        if ((uint8_t)((physical_addr >> bit_pos) & 1u) != 0u) {
                            return ORA_RESULT_CONTROL_PIN_ACTIVE;
                        }
                        break;
                    case GPIO_OVER_LOW:
                        /* forced to 0 = active - always passes */
                        break;
                    case GPIO_OVER_HIGH:
                        /* forced to 1 = inactive - always fails */
                        return ORA_RESULT_CONTROL_PIN_ACTIVE;
                    default:
                        break;
                }

                // The qualifier field is compared whole, exactly as the PIO
                // compares it against Y - the pattern is expressed over the
                // whole span, so any non-qualifier GPIO inside it is 0.
                // The only such GPIO is the enable line (on fire-28-c/d it is
                // between the two qualifier pins), which the check above has
                // already established reads 0 here.  Rebase the span from
                // gpio_base to the captured entry's own base to line the two
                // up.
                uint8_t qual_gpio = cs_alg->gpio_base
                                  + cs_params->base_qualifier_pin;
                uint8_t qual_shift = qual_gpio - addr_base;
                uint32_t qual_mask =
                    (cs_params->num_qualifier_pins >= 32u)
                        ? 0xFFFFFFFFu
                        : ((1u << cs_params->num_qualifier_pins) - 1u);
                uint32_t qual_field = (physical_addr >> qual_shift) & qual_mask;

                if (qual_field == (uint32_t)cs_params->qualifier_inactive_pattern) {
                    // Deselected address range - the chip served nothing here.
                    return ORA_RESULT_CONTROL_PIN_ACTIVE;
                }
                break;
            }

            default:
                ERR("pio_demangle_addr: unsupported CS algorithm %d",
                    cs_alg->alg);
                return ORA_RESULT_ERROR;
        }
    }

    // Address extraction.
    uint32_t logical = 0;
    for (uint8_t n = 0; n < MAX_ADDR_PINS; n++) {
        uint8_t gpio = pin_map->addr[n];
        if (gpio >= GPIO_NONE) break;

        uint8_t bit_pos      = gpio - addr_base;
        uint8_t physical_bit = (uint8_t)((physical_addr >> bit_pos) & 1u);
        uint8_t override     = v2_get_gpio_override(slot, gpio);

        switch (override) {
            case GPIO_OVER_NORMAL:
                if (physical_bit) logical |= (1u << n);
                break;
            case GPIO_OVER_INVERT:
                // Invert to recover original chip pin value from post-override
                // ring buffer entry.
                if (!physical_bit) logical |= (1u << n);
                break;
            case GPIO_OVER_LOW:
                /* always 0 - contributes 0 */
                break;
            case GPIO_OVER_HIGH:
                logical |= (1u << n);
                break;
            default:
                break;
        }
    }

    *logical_addr_out = logical;
    return ORA_RESULT_OK;
}

// Wraps pio_demangle_observed_addr with the 16-bit A-1 fold so the result is
// the logical byte address (the inverse of pio_map_addr_to_phys), rather than
// the observed bus address.  For word_size == 8 the two are identical.  This is
// the cold path (inverse-of-map use).  pio_demangle_observed_addr is the hot
// path used to decode address-monitor captures.
ora_result_t pio_demangle_addr(
    const onerom_rom_slot_t *slot,
    uint32_t physical_addr,
    uint32_t *logical_addr_out,
    uint8_t check_control_pins
) {
    uint8_t  word_size = slot->alg->alg_data->word_size;
    uint32_t a_minus_1 = 0;
    if (word_size == 16u) {
        a_minus_1     = physical_addr & 1u;
        physical_addr = physical_addr >> 1;
    }
    ora_result_t r = pio_demangle_observed_addr(
        slot, physical_addr, logical_addr_out, check_control_pins);
    if (r == ORA_RESULT_OK && word_size == 16u) {
        *logical_addr_out = (*logical_addr_out << 1) | a_minus_1;
    }
    return r;
}

// Number of least-significant logical-address bits the device does not observe
// on its monitored address lines for this ROM: num_rom_table_bits (the full
// logical byte-address width) minus num_addr_pins (the observed lines).  0 on
// 24/28/32-pin variants, 1 on the 40-pin variant.  See
// ora_get_unobserved_addr_bits_fn_t.
ora_result_t pio_get_unobserved_addr_bits(
    const onerom_rom_slot_t *slot,
    uint8_t *bits_out
) {
    if (bits_out == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }
    const onerom_alg_addr_config_t *addr_alg = slot->alg->alg_addr;
    *bits_out = (uint8_t)(addr_alg->num_rom_table_bits - addr_alg->num_addr_pins);
    return ORA_RESULT_OK;
}

// ---------------------------------------------------------------------------
// pio_demangle_data
// ---------------------------------------------------------------------------
 
// Reverses the data pin permutation: extracts the logical byte from a
// physically stored (mangled) SRAM table byte.
uint8_t pio_demangle_data(
    const onerom_rom_slot_t *slot,
    uint8_t physical_data
) {
    const onerom_alg_data_config_t *data_alg = slot->alg->alg_data;
    const onerom_rom_pin_map_t     *pin_map   = slot->roms[0]->pin_map;
    uint8_t data_base = data_alg->gpio_base + data_alg->base_data_pin;
    uint8_t num_data  = data_alg->word_size;
    uint8_t logical   = 0;
 
    for (uint8_t d = 0; d < num_data; d++) {
        uint8_t gpio = pin_map->data[d];
        if (gpio >= GPIO_NONE) continue;
 
        uint8_t bit_pos      = gpio - data_base;
        uint8_t physical_bit = (physical_data >> bit_pos) & 1u;
        uint8_t override     = v2_get_gpio_override(slot, gpio);
 
        switch (override) {
            case GPIO_OVER_NORMAL:
                if (physical_bit) logical |= (1u << d);
                break;
            case GPIO_OVER_INVERT:
                if (!physical_bit) logical |= (1u << d);
                break;
            case GPIO_OVER_LOW:
                /* always 0 - contributes 0 */
                break;
            case GPIO_OVER_HIGH:
                logical |= (1u << d);
                break;
            default:
                break;
        }
    }
 
    return logical;
}


// Precomputes mask and match values for knock detection against ring buffer
// entries (post-override PIO-visible values).
//
// Mask: bit positions of knock_bits address GPIOs.  Forced GPIOs are excluded
// (they contain no information).
//
// Match values: ring buffer entries are post-override, so INVERT bits appear
// flipped relative to logical knock sequence values.
//
// CS mask: bit positions of real CS pins within the address span, for
// debounce filtering.
//
// X mask (Multi only): bit positions of X pins within the address span.
ora_result_t pio_init_knock(
    const uint32_t *knock_seq,
    uint8_t         knock_len,
    uint8_t         knock_bits,
    uint8_t         data_size,
    ora_knock_t    *knock
) {
    if (knock_seq == NULL || knock == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }
    if (knock_len == 0u || knock_bits == 0u || knock_bits > MAX_ADDR_PINS) {
        return ORA_RESULT_INVALID_ARG;
    }
 
    const onerom_rom_slot_t        *slot     = CURRENT_SLOT;
    const onerom_alg_addr_config_t *addr_alg = slot->alg->alg_addr;
    const onerom_alg_cs_config_t   *cs_alg   = slot->alg->alg_cs;
    const onerom_rom_pin_map_t     *pin_map   = slot->roms[0]->pin_map;
    uint8_t addr_base = addr_alg->gpio_base + addr_alg->base_addr_pin;
 
    // Mask.
    knock->mask = 0;
    for (uint8_t i = 0; i < knock_bits; i++) {
        uint8_t gpio = pin_map->addr[i];
        if (gpio >= GPIO_NONE) {
            return ORA_RESULT_INTERNAL_ERROR;
        }
        uint8_t override = v2_get_gpio_override(slot, gpio);
        switch (override) {
            case GPIO_OVER_NORMAL:
            case GPIO_OVER_INVERT:
                knock->mask |= (1u << (gpio - addr_base));
                break;
            case GPIO_OVER_LOW:
            case GPIO_OVER_HIGH:
                /* exclude forced bits from mask */
                break;
            default:
                break;
        }
    }
 
    // Match values.
    for (uint8_t k = 0; k < knock_len; k++) {
        knock->matches[k] = 0;
        for (uint8_t i = 0; i < knock_bits; i++) {
            uint8_t gpio = pin_map->addr[i];
            if (gpio >= GPIO_NONE) continue;
 
            uint8_t bit_pos     = gpio - addr_base;
            uint8_t override    = v2_get_gpio_override(slot, gpio);
            uint8_t logical_bit = (uint8_t)((knock_seq[k] >> i) & 1u);
 
            switch (override) {
                case GPIO_OVER_NORMAL:
                    if (logical_bit) knock->matches[k] |= (1u << bit_pos);
                    break;
                case GPIO_OVER_INVERT:
                    // Ring buffer has ~logical for inverted GPIOs.
                    if (!logical_bit) knock->matches[k] |= (1u << bit_pos);
                    break;
                case GPIO_OVER_LOW:
                case GPIO_OVER_HIGH:
                    /* excluded from mask and match */
                    break;
                default:
                    break;
            }
        }
    }
 
    // CS mask.
    uint32_t cs_mask = 0;
    switch (cs_alg->alg) {
        case ALG_CS_0: {
            uint8_t cs_base = cs_alg->gpio_base + cs_alg->base_cs_pin;
            for (uint8_t i = 0; i < cs_alg->num_cs_pins; i++) {
                uint8_t g = cs_base + i;
                if (g >= addr_base &&
                    g < (uint8_t)(addr_base + addr_alg->num_addr_pins)) {
                    cs_mask |= (1u << (g - addr_base));
                }
            }
            break;
        }
        case ALG_CS_1: {
            const onerom_alg_cs1_param_t *cs_params =
                (const onerom_alg_cs1_param_t *)cs_alg->params;
            uint8_t cs_base = cs_alg->gpio_base + cs_alg->base_cs_pin;
            for (uint8_t i = 0; i < cs_alg->num_cs_pins; i++) {
                if (i == cs_params->cs_ignore_index) continue;
                uint8_t g = cs_base + i;
                if (g >= addr_base &&
                    g < (uint8_t)(addr_base + addr_alg->num_addr_pins)) {
                    cs_mask |= (1u << (g - addr_base));
                }
            }
            break;
        }
        case ALG_CS_2: {
            // The enable line only.  The qualifier pins are address lines, and
            // masking those would remove address bits from the debounce test.
            uint8_t g = cs_alg->gpio_base + cs_alg->base_cs_pin;
            if (g >= addr_base &&
                g < (uint8_t)(addr_base + addr_alg->num_addr_pins)) {
                cs_mask |= (1u << (g - addr_base));
            }
            break;
        }
        default:
            ERR("pio_init_knock: unsupported CS algorithm %d", cs_alg->alg);
            return ORA_RESULT_ERROR;
    }
 
    // X mask (Multi only).
    uint32_t x_mask = 0;
    if (slot->slot_type == ROM_SLOT_TYPE_MULTI_ROM) {
        v2_x_pin_gpios_t xp         = v2_get_x_pin_gpios(slot, addr_base);
        uint8_t          x_gpios[2] = { xp.x1_gpio, xp.x2_gpio };
        for (uint8_t xi = 0; xi < 2; xi++) {
            if (x_gpios[xi] >= GPIO_NONE) continue;
            if (x_gpios[xi] >= addr_base &&
                x_gpios[xi] < (uint8_t)(addr_base + addr_alg->num_addr_pins)) {
                x_mask |= (1u << (x_gpios[xi] - addr_base));
            }
        }
    }
 
    knock->len            = knock_len;
    knock->bits           = knock_bits;
    knock->data_size      = data_size;
    knock->multi_rom_mode = (slot->slot_type == ROM_SLOT_TYPE_MULTI_ROM)
                            ? 1u : 0u;
    knock->cs_mask        = cs_mask;
    knock->x_mask         = x_mask;
 
    return ORA_RESULT_OK;
}

#if !REAL_HARDWARE
// Pointer to an externally-provided SRAM buffer, set by set_host_sram_ptr().
// When non-NULL, sram_to_host() returns into this buffer instead of the
// firmware's own allocation, allowing fw-emulator to unify the two backing
// stores so that all firmware SRAM writes are immediately visible to epio.
static uint8_t *s_host_sram_ptr = NULL;

void set_host_sram_ptr(uint8_t *ptr) {
    s_host_sram_ptr = ptr;
}

// A hook rather than a direct call, because the test library is linked by
// testers that don't have a recorder to call.
static void (*s_sram_write_hook)(uint32_t addr, uint8_t val);

void set_host_sram_write_hook(void (*hook)(uint32_t addr, uint8_t val)) {
    s_sram_write_hook = hook;
}

void report_host_sram_write(uint32_t addr, uint8_t val) {
    if (s_sram_write_hook != NULL) {
        s_sram_write_hook(addr, val);
    }
}

uint8_t *sram_to_host(uint32_t addr) {
    if (s_host_sram_ptr != NULL) {
        return s_host_sram_ptr + (addr - SRAM_BASE);
    }
    return (uint8_t *)get_ram_rom_image_table_aligned() + (addr - SRAM_BASE);
}
#endif

// Reads a contiguous logical region of a RAM slot into buf, reversing the
// address and data mappings.  Counterpart to pio_reprogram_ram_rom_slot.
//
// rom_slot provides the pin map and algorithm config for the mappings.
// ram_slot is the RAM slot index to read from.
//
// Reads are always permitted from the active slot.  No allow_active flag is
// needed (the caller is responsible for any consistency requirements).
ora_result_t pio_read_ram_rom_slot(
    const onerom_rom_slot_t *rom_slot,
    uint8_t   ram_slot,
    uint32_t  offset,
    uint8_t  *buf,
    uint32_t  len
) {
    if (buf == NULL || len == 0u) {
        return ORA_RESULT_INVALID_ARG;
    }
 
    uint32_t     addr, size;
    ora_result_t result = ora_get_ram_slot_info(ram_slot, &addr, &size, NULL);
    if (result != ORA_RESULT_OK) {
        return result;
    }
 
    if (offset + len > size) {
        return ORA_RESULT_INVALID_ARG;
    }
 
#if REAL_HARDWARE
    const uint8_t *sram = (const uint8_t *)(uintptr_t)addr;
#else
    const uint8_t *sram = sram_to_host(addr);
#endif
    for (uint32_t i = 0u; i < len; i++) {
        uint32_t physical_offset = pio_map_addr_to_phys(rom_slot, offset + i);
        buf[i] = pio_demangle_data(rom_slot, sram[physical_offset]);
    }
 
    return ORA_RESULT_OK;
}

__attribute__((always_inline)) static inline uint8_t debounce(
    uint32_t entry,
    const ora_knock_t *knock
) {
    // Primary CS debouncing is now done in the address monitor PIO SM
    //if (!knock->multi_rom_mode) {
    //    if (knock->cs_mask && (entry & knock->cs_mask)) return 1;     // CS inactive - bit set (active low, not inverted)
    //} else {
    //    if (knock->cs_mask && !(entry & knock->cs_mask)) return 1;  // CS inactive - bit clear after inversion
    //}

    // So the only thing needed here is filtering if X pin(s) active
    if (knock->x_mask && (entry & knock->x_mask)) return 1;     // X pin active
    return 0;
}

// Written as a macro to allow multiple data sizes
#define KNOCK_DETECT_LOOP(TYPE) do {                                        \
    volatile TYPE *rp = (volatile TYPE *)read_ptr;                          \
    volatile TYPE *rb = (volatile TYPE *)ring_buf;                          \
    while (knock_pos < knock->len) {                                        \
        volatile TYPE *wp = (volatile TYPE *)*monitor_ring_write_pos_slot(); \
        while (rp != wp) {                                                  \
            uint32_t entry = (uint32_t)*rp;                                 \
            if (++rp >= rb + ring_entries) rp = rb;                         \
            if (debounce_cs) {                                              \
                if (debounce(entry, knock)) continue;                       \
            }                                                               \
            if ((entry & knock->mask) == knock->matches[knock_pos]) {       \
                knock_pos++;                                                \
                if (knock_pos >= knock->len) break;                         \
            } else {                                                        \
                knock_pos = ((entry & knock->mask) == knock->matches[0])    \
                    ? 1 : 0;                                                \
            }                                                               \
        }                                                                   \
        /* The inner loop exits either because the ring is drained or       \
           because the knock completed.  Only the first needs more captured \
           data.  Yielding on the second would hand over a turn we do not   \
           need.  See ONEROM_TEST_YIELD. */                                 \
        if (knock_pos < knock->len) {                                       \
            ONEROM_TEST_YIELD();                                            \
        }                                                                   \
    }                                                                       \
    read_ptr = (volatile uint32_t *)rp;                                     \
} while (0)

#define PAYLOAD_COLLECT_LOOP(TYPE) do {                                     \
    volatile TYPE *rp = (volatile TYPE *)read_ptr;                          \
    volatile TYPE *rb = (volatile TYPE *)ring_buf;                          \
    while (payload_pos < payload_len) {                                     \
        volatile TYPE *wp = (volatile TYPE *)*monitor_ring_write_pos_slot(); \
        while (rp != wp && payload_pos < payload_len) {                     \
            uint32_t entry = (uint32_t)*rp;                                 \
            if (++rp >= rb + ring_entries) rp = rb;                         \
            if (debounce_cs) {                                              \
                if (debounce(entry, knock)) continue;                       \
            }                                                               \
            payload_out[payload_pos++] = entry;                             \
        }                                                                   \
        /* As above: yield only when the ring ran dry, not when the payload \
           is complete and we are ready to run the command. */              \
        if (payload_pos < payload_len) {                                    \
            ONEROM_TEST_YIELD();                                            \
        }                                                                   \
    }                                                                       \
    read_ptr = (volatile uint32_t *)rp;                                     \
} while (0)

ora_result_t pio_wait_for_knock(
    const ora_knock_t *knock,
    volatile uint32_t *ring_buf,
    uint8_t ring_entries_log2,
    uint32_t flags,
    uint32_t *payload_out,
    uint8_t payload_len,
    volatile uint32_t *start_pos,
    volatile uint32_t **next_read_out
) {
    // Discard any captures that occurred before we were called.  Do this first
    // to avoid missing bytes, even before testing for a start_pos.
    volatile uint32_t *read_ptr = (volatile uint32_t *)*monitor_ring_write_pos_slot();
    if (start_pos != NULL) {
        // We have a start_pos so use that instead.
        read_ptr = start_pos;
    }

    // Next check the args
    if (knock == NULL || ring_buf == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }
    if (payload_len > 0 && payload_out == NULL) {
        return ORA_RESULT_INVALID_ARG;
    }

    uint32_t ring_entries = 1u << ring_entries_log2;
    uint8_t debounce_cs = (flags & ORA_WAIT_FOR_KNOCK_FLAG_DEBOUNCE_CS) != 0;

    // Knock detection loop
    uint8_t knock_pos = 0;
    switch (knock->data_size) {
        case 8:  KNOCK_DETECT_LOOP(uint8_t);  break;
        case 16: KNOCK_DETECT_LOOP(uint16_t); break;
        default: KNOCK_DETECT_LOOP(uint32_t); break;
    }

    // Payload collection
    uint8_t payload_pos = 0;
    switch (knock->data_size) {
        case 8:  PAYLOAD_COLLECT_LOOP(uint8_t);  break;
        case 16: PAYLOAD_COLLECT_LOOP(uint16_t); break;
        default: PAYLOAD_COLLECT_LOOP(uint32_t); break;
    }

    if (next_read_out != NULL) {
        *next_read_out = read_ptr;
    }
    return ORA_RESULT_OK;
}

ora_result_t pio_reprogram_ram_rom_slot(
    uint8_t slot,
    uint32_t offset,
    const uint8_t *data,
    uint32_t len,
    uint8_t allow_active
) {
    if (data == NULL || len == 0) {
        return ORA_RESULT_INVALID_ARG;
    }

    // Get the SRAM address and size of the target slot
    uint32_t addr, size;
    ora_result_t result = ora_get_ram_slot_info(slot, &addr, &size, NULL);
    if (result != ORA_RESULT_OK) {
        return result;
    }

    // Check the write stays within the slot
    if (offset + len > size) {
        return ORA_RESULT_INVALID_ARG;
    }

    // If allow_active is not set, fail a write to the currently active slot
    if (!allow_active) {
        uint8_t active_slot;
        result = ora_get_active_ram_slot(&active_slot);
        if (result == ORA_RESULT_OK && active_slot == slot) {
            return ORA_RESULT_SLOT_ACTIVE;
        }
    }

    // Remap logical addresses and data bytes to their physical representations
    // and write to the target slot in SRAM
#if REAL_HARDWARE
    uint8_t *sram = (uint8_t *)(uintptr_t)addr;
#else
    uint8_t *sram = sram_to_host(addr);
#endif
    const onerom_rom_slot_t *slot_layout = CURRENT_SLOT;
    for (uint32_t i = 0; i < len; i++) {
        uint32_t physical_addr = pio_map_addr_to_phys(slot_layout, offset + i);
        uint8_t  physical_data = pio_map_data_to_phys(slot_layout, data[i]);
        sram[physical_addr] = physical_data;
#if !REAL_HARDWARE
        // Under the device address, as ORA_SRAM_WRITE8 reports a plugin's own
        // stores, so the two interleave in one record.
        if (s_sram_write_hook != NULL) {
            s_sram_write_hook(addr + physical_addr, physical_data);
        }
#endif
    }

    return ORA_RESULT_OK;
}

ora_result_t pio_start_address_monitor(void) {
    // The monitor SMs are in the serving blocks (see
    // pio_setup_address_monitor_pios), so enable each in its own block rather
    // than in the unused monitor block.  The serving SMs are left as they are,
    // so the CS SM stays stopped in standby mode.
    if (RUNTIME->addr_monitor_pio == ADDR_MONITOR_PIO_NONE) {
        return ORA_RESULT_OK;
    }
    pio_enable_sms(monitor_addr_block(), (uint8_t)(1u << monitor_addr_sm()));
    pio_enable_sms(monitor_cs_block(), (uint8_t)(1u << monitor_cs_sm()));

    return ORA_RESULT_OK;
}

volatile uint32_t * volatile *pio_get_address_monitor_ring_write_pos(void) {
    return monitor_ring_write_pos_slot();
}

// Returns the number of bits used to index the ROM table — i.e. the low bits
// of the 32-bit PIO shift-register output that form the SRAM offset.
//
// This equals alg_addr->num_rom_table_bits, which already accounts for the
// extra bit used in 16-bit word mode (num_rom_table_bits = num_addr_pins + 1
// for ALG_DATA_1 / 16-bit, num_addr_pins for 8-bit).  The v1 equivalent was
// NUM_ADDR_PINS + (BIT_MODE == BIT_MODE_16 ? 1 : 0).
uint8_t pio_get_effective_addr_pins(void) {
    return CURRENT_SLOT->alg->alg_addr->num_rom_table_bits;
}
 
// Returns the number of bytes in one ROM table region, i.e. the number of
// table entries addressable by the PIO address SM in a single SRAM window.
uint32_t pio_get_rom_region_size(void) {
    return 1u << pio_get_effective_addr_pins();
}

// Atomically switches the SRAM region being served by updating the X register
// in the address-read SM with the high bits of new_region_addr.
//
// Input validation is the caller's responsibility.  ora_set_active_ram_slot
// validates the slot index and derives a correct address via
// ora_get_ram_slot_info before calling this function.
ora_result_t pio_switch_rom_region(uint32_t new_region_addr) {
    uint8_t  effective_addr_pins    = pio_get_effective_addr_pins();
    uint8_t  rom_table_prefix_bits  = 32u - effective_addr_pins;
    uint32_t high_bits_mask         = (1u << rom_table_prefix_bits) - 1u;
    uint32_t rom_table_high_bits    = (new_region_addr >> effective_addr_pins)
                                      & high_bits_mask;
 
    // Keep RUNTIME consistent with the switch.
    RUNTIME->rom_table = (void *)(uintptr_t)new_region_addr;
 
    // Update the X register in the address-read SM with the new SRAM region
    // base.  This delays the SM by a single cycle but is an atomic switch.
    //
    // APIO_ASM_CONTINUE() rather than APIO_ASM_INIT(): this function modifies
    // a live SM via APIO_SM_EXEC_INSTR without touching any PIO program
    // memory.  In emulation mode APIO_ASM_CONTINUE() is a no-op, preserving
    // the accumulated apio state so that epio_update_from_apio() sees only the
    // two pre_instrs added here and can apply them to the live epio SM without
    // disturbing any other SM state.
    APIO_ASM_CONTINUE();
    APIO_SET_BLOCK(BLOCK_ADDR);
    APIO_SET_SM(SM_ADDR_READ);
    APIO_TXF = rom_table_high_bits;
    APIO_SM_EXEC_INSTR(APIO_PULL_BLOCK);
    APIO_SM_EXEC_INSTR(APIO_MOV_X_OSR);
 
    return ORA_RESULT_OK;
}

uint8_t pio_get_active_ram_slot(void) {
    return RUNTIME->current_ram_slot;
}