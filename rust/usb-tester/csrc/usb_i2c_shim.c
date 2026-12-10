// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

// Host-side stand-ins for what the plugin's I2C slave reaches below the plugin
// API:
//
// 1. The registers it writes and reads.  The I2C block is modelled as the
//    RP2350's appears to a slave: a 16-byte receive FIFO whose entries mark
//    the first byte after the address, the read request, stop and transmit
//    abort interrupts, and one byte waiting to be sent.  The reset, GPIO and
//    pad registers record what was written.  Any other address fails the run.
//
// 2. USB DPRAM, as the firmware stub's memory, for the plugin's allocation.
//
// 3. The picobootx core, for the I2C instance only.  picobootx has its own
//    conformance suite, so this reads a command from the transport, moves its
//    data and sets its status, through the same transport functions and in
//    the same order the library does.  The I2C transport is what is tested.

#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <plugin.h>

#include "picobootx.h"
#include "usb_shim.h"

char *stub_usb_dpram(void);

// ---------------------------------------------------------------------------
// USB DPRAM
// ---------------------------------------------------------------------------

void *usb_host_test_dpram_ptr(uint32_t addr) {
    return stub_usb_dpram() + (addr - ORA_USB_DPRAM_BASE_ADDR);
}

// ---------------------------------------------------------------------------
// Registers
// ---------------------------------------------------------------------------

#define RESETS_RESET_CLR    0x40023000u
#define RESETS_RESET_DONE   0x40020008u
#define IO_BANK0_CTRL_FIRST 0x40028004u
#define PADS_BANK0_FIRST    0x40038004u
#define I2C0_BASE           0x40090000u
#define I2C1_BASE           0x40098000u
#define I2C_REGS_SIZE       0x100u
#define NUM_GPIOS           48u

#define IC_CON              0x00u
#define IC_SAR              0x08u
#define IC_DATA_CMD         0x10u
#define IC_INTR_MASK        0x30u
#define IC_RAW_INTR_STAT    0x34u
#define IC_RX_TL            0x38u
#define IC_TX_TL            0x3Cu
#define IC_CLR_INTR         0x40u
#define IC_CLR_RD_REQ       0x50u
#define IC_CLR_TX_ABRT      0x54u
#define IC_CLR_STOP_DET     0x60u
#define IC_ENABLE           0x6Cu
#define IC_RXFLR            0x78u
#define IC_SDA_HOLD         0x7Cu
#define IC_ACK_GENERAL_CALL 0x98u

#define FIRST_DATA_BYTE     (1u << 11)
#define INTR_RX_FULL        (1u << 2)
#define INTR_RD_REQ         (1u << 5)
#define INTR_TX_ABRT        (1u << 6)
#define INTR_STOP_DET       (1u << 9)

#define RX_FIFO_DEPTH       16u

static struct {
    uint32_t base;
    uint32_t regs[I2C_REGS_SIZE / 4u];
    uint16_t rx[RX_FIFO_DEPTH];
    uint8_t  rx_head;
    uint8_t  rx_count;
    int16_t  tx;
    uint32_t latched;
    uint32_t gpio_ctrl[NUM_GPIOS];
    uint32_t pad[NUM_GPIOS];
    uint32_t resets_cleared;

    // Reset bits cleared and not yet read back as done.  A block reads as
    // reset until RESET_DONE has been read once after it was cleared.
    uint32_t resets_settling;
} s_hw;

static void hw_fail(const char *what, uint32_t addr) {
    fprintf(stderr, "onerom usb harness: the plugin %s 0x%08x, which isn't modelled\n",
            what, (unsigned)addr);
    abort();
}

// The I2C block an address is in, setting the block on first use.  Returns
// the register offset, or -1 if the address isn't an I2C register.
static int i2c_offset(uint32_t addr) {
    uint32_t base;
    if ((addr >= I2C0_BASE) && (addr < I2C0_BASE + I2C_REGS_SIZE)) {
        base = I2C0_BASE;
    } else if ((addr >= I2C1_BASE) && (addr < I2C1_BASE + I2C_REGS_SIZE)) {
        base = I2C1_BASE;
    } else {
        return -1;
    }
    if (s_hw.base == 0u) {
        s_hw.base = base;
    } else if (s_hw.base != base) {
        hw_fail("used a second I2C block at", addr);
    }
    return (int)(addr - base);
}

static uint32_t raw_intr(void) {
    uint32_t raw = s_hw.latched;
    if (s_hw.rx_count > s_hw.regs[IC_RX_TL / 4u]) {
        raw |= INTR_RX_FULL;
    }
    return raw;
}

void usb_host_test_reg_write(uint32_t addr, uint32_t val) {
    if (addr == RESETS_RESET_CLR) {
        s_hw.resets_cleared |= val;
        s_hw.resets_settling |= val;
        return;
    }
    if ((addr >= IO_BANK0_CTRL_FIRST) && (addr < IO_BANK0_CTRL_FIRST + (NUM_GPIOS * 8u))
        && (((addr - IO_BANK0_CTRL_FIRST) % 8u) == 0u)) {
        s_hw.gpio_ctrl[(addr - IO_BANK0_CTRL_FIRST) / 8u] = val;
        return;
    }
    if ((addr >= PADS_BANK0_FIRST) && (addr < PADS_BANK0_FIRST + (NUM_GPIOS * 4u))) {
        s_hw.pad[(addr - PADS_BANK0_FIRST) / 4u] = val;
        return;
    }
    int off = i2c_offset(addr);
    switch (off) {
        case IC_DATA_CMD:
            if (s_hw.tx >= 0) {
                hw_fail("wrote a second byte to send at", addr);
            }
            s_hw.tx = (int16_t)(val & 0xFFu);
            return;
        case IC_CON:
        case IC_SAR:
        case IC_INTR_MASK:
        case IC_RX_TL:
        case IC_TX_TL:
        case IC_ENABLE:
        case IC_SDA_HOLD:
        case IC_ACK_GENERAL_CALL:
            s_hw.regs[off / 4] = val;
            return;
        default:
            hw_fail("wrote", addr);
    }
}

uint32_t usb_host_test_reg_read(uint32_t addr) {
    if (addr == RESETS_RESET_DONE) {
        uint32_t done = s_hw.resets_cleared & ~s_hw.resets_settling;
        s_hw.resets_settling = 0u;
        return done;
    }
    int off = i2c_offset(addr);
    switch (off) {
        case IC_DATA_CMD: {
            if (s_hw.rx_count == 0u) {
                hw_fail("read an empty receive FIFO at", addr);
            }
            uint16_t entry = s_hw.rx[s_hw.rx_head];
            s_hw.rx_head = (uint8_t)((s_hw.rx_head + 1u) % RX_FIFO_DEPTH);
            s_hw.rx_count--;
            return entry;
        }
        case IC_RXFLR:
            return s_hw.rx_count;
        case IC_RAW_INTR_STAT:
            return raw_intr();
        case IC_CLR_RD_REQ:
            s_hw.latched &= ~INTR_RD_REQ;
            return 0u;
        case IC_CLR_TX_ABRT:
            s_hw.latched &= ~INTR_TX_ABRT;
            return 0u;
        case IC_CLR_STOP_DET:
            s_hw.latched &= ~INTR_STOP_DET;
            return 0u;
        case IC_CLR_INTR:
            s_hw.latched = 0u;
            return 0u;
        case IC_CON:
        case IC_SAR:
        case IC_INTR_MASK:
        case IC_ENABLE:
            return s_hw.regs[off / 4];
        default:
            hw_fail("read", addr);
            return 0u;
    }
}

int usb_host_test_i2c_block(void) {
    if (s_hw.base == 0u) {
        return -1;
    }
    return (s_hw.base == I2C0_BASE) ? 0 : 1;
}

uint32_t usb_host_test_i2c_reg(uint32_t offset) {
    return s_hw.regs[(offset % I2C_REGS_SIZE) / 4u];
}

uint32_t usb_host_test_gpio_ctrl(uint8_t gpio) {
    return s_hw.gpio_ctrl[gpio % NUM_GPIOS];
}

uint32_t usb_host_test_gpio_pad(uint8_t gpio) {
    return s_hw.pad[gpio % NUM_GPIOS];
}

uint32_t usb_host_test_resets_cleared(void) {
    return s_hw.resets_cleared;
}

bool usb_host_test_i2c_irq_pending(void) {
    return (s_hw.regs[IC_ENABLE / 4u] & 1u)
        && ((raw_intr() & s_hw.regs[IC_INTR_MASK / 4u]) != 0u);
}

bool usb_host_test_i2c_push(uint8_t byte, bool first) {
    if (s_hw.rx_count == RX_FIFO_DEPTH) {
        return false;
    }
    uint8_t tail = (uint8_t)((s_hw.rx_head + s_hw.rx_count) % RX_FIFO_DEPTH);
    s_hw.rx[tail] = (uint16_t)(byte | (first ? FIRST_DATA_BYTE : 0u));
    s_hw.rx_count++;
    return true;
}


void usb_host_test_i2c_stop(void) {
    s_hw.latched |= INTR_STOP_DET;
}

void usb_host_test_i2c_read_request(void) {
    s_hw.latched |= INTR_RD_REQ;
}

bool usb_host_test_i2c_read_request_pending(void) {
    return (s_hw.latched & INTR_RD_REQ) != 0u;
}

// The transmit abort a slave raises when a read ends unexpectedly, for
// example with bytes left in its transmit FIFO.
void usb_host_test_i2c_tx_abort(void) {
    s_hw.latched |= INTR_TX_ABRT;
}

bool usb_host_test_i2c_tx_abort_pending(void) {
    return (s_hw.latched & INTR_TX_ABRT) != 0u;
}

int usb_host_test_i2c_take_tx(void) {
    int byte = s_hw.tx;
    s_hw.tx = -1;
    return byte;
}

// ---------------------------------------------------------------------------
// picobootx core, for the I2C instance
// ---------------------------------------------------------------------------

enum { PB_IDLE, PB_DATA_IN, PB_DATA_OUT, PB_ERASE };

// FLASH_ERASE, and the size of the block erased on each pass
#define PB_CMD_FLASH_ERASE  0x03u
#define PB_ERASE_BLOCK_SIZE 0x10000u

#define PB_OUT_MAX 1024u

static struct {
    pb_state_block_t *state;
    pb_tctx_t t;
    picoboot_status_t status;
    uint8_t lib_state;
    uint8_t busy_elsewhere;
    uint32_t remaining;
    uint32_t produced;
    uint32_t commands;
    uint32_t resets;
    uint32_t aborts;
    uint32_t erase_blocks_left;
    uint32_t erase_blocks_done;
    picoboot_cmd_t cmd;
    uint8_t out[PB_OUT_MAX];
    uint32_t out_len;

    // An interrupt to raise from inside the next task, as one pending when the
    // main loop masked the I2C interrupts does, and what it found
    uint8_t irq_in_task;
    uint8_t irq_in_task_done;
    uint8_t irq_in_task_rx_before;
    uint8_t irq_in_task_rx_after;
    uint32_t irq_in_task_mask_after;
} s_pb;

static const picoboot_transport_t *pb_t(void) {
    return *s_pb.t;
}

bool usb_host_test_pb_is_i2c(const pb_state_block_t *state) {
    return (state != NULL) && (state == s_pb.state);
}

void usb_host_test_pb_i2c_init(pb_state_block_t *state, pb_tctx_t transport) {
    memset(&s_pb, 0, sizeof(s_pb));
    s_pb.state = state;
    s_pb.t = transport;
}

static void pb_finish(pb_status_t code) {
    s_pb.status.status_code = code;
    s_pb.status.in_progress = 0u;
    s_pb.lib_state = PB_IDLE;
    pb_t()->phase(s_pb.t, PB_PHASE_COMMAND);
}

// The byte at offset i of every IN transfer
uint8_t usb_host_test_pb_in_byte(uint32_t i) {
    return (uint8_t)((i * 7u) + 3u);
}

static void pb_take_command(void) {
    const picoboot_transport_t *t = pb_t();
    uint32_t avail = t->rx_available(s_pb.t);
    if (avail < PICOBOOT_CMD_LEN) {
        // picobootx discards a partial packet.
        if (avail > 1u) {
            t->rx_clear(s_pb.t);
        }
        return;
    }
    t->phase(s_pb.t, PB_PHASE_CLOSED);
    if (t->rx_read(s_pb.t, &s_pb.cmd, PICOBOOT_CMD_LEN) != PICOBOOT_CMD_LEN) {
        fprintf(stderr, "onerom usb harness: the I2C transport returned a short command\n");
        abort();
    }
    s_pb.commands++;
    s_pb.status.token = s_pb.cmd.token;
    s_pb.status.cmd_id = s_pb.cmd.cmd_id;
    s_pb.status.status_code = PB_STATUS_OK;
    s_pb.status.in_progress = 1u;

    if (s_pb.busy_elsewhere) {
        t->rx_clear(s_pb.t);
        t->tx_clear(s_pb.t);
        pb_finish(PB_STATUS_INVALID_STATE);
        return;
    }
    s_pb.remaining = s_pb.cmd.transfer_len;
    if (s_pb.cmd.cmd_id == PB_CMD_FLASH_ERASE) {
        // One block a pass, with the command in progress and the phase
        // closed until the last.
        uint32_t size;
        memcpy(&size, &s_pb.cmd.args[4], sizeof(size));
        s_pb.erase_blocks_left = (size + PB_ERASE_BLOCK_SIZE - 1u) / PB_ERASE_BLOCK_SIZE;
        s_pb.erase_blocks_done = 0u;
        s_pb.lib_state = PB_ERASE;
    } else if (s_pb.remaining == 0u) {
        pb_finish(PB_STATUS_OK);
    } else if (s_pb.cmd.cmd_id & PICOBOOT_DIR_IN) {
        s_pb.produced = 0u;
        s_pb.lib_state = PB_DATA_IN;
        t->phase(s_pb.t, PB_PHASE_IN);
    } else {
        s_pb.out_len = 0u;
        s_pb.lib_state = PB_DATA_OUT;
        t->phase(s_pb.t, PB_PHASE_OUT);
    }
}

static void pb_data_in(void) {
    const picoboot_transport_t *t = pb_t();
    uint8_t buf[64];
    while (s_pb.remaining > 0u) {
        uint32_t n = t->tx_available(s_pb.t);
        if (n > sizeof(buf)) n = sizeof(buf);
        if (n > s_pb.remaining) n = s_pb.remaining;
        if (n == 0u) {
            break;
        }
        for (uint32_t i = 0u; i < n; i++) {
            buf[i] = usb_host_test_pb_in_byte(s_pb.produced + i);
        }
        if (t->tx_write(s_pb.t, buf, n) != n) {
            fprintf(stderr, "onerom usb harness: the I2C transport took fewer bytes than it had room for\n");
            abort();
        }
        s_pb.produced += n;
        s_pb.remaining -= n;
    }
    t->tx_flush(s_pb.t);
    if ((s_pb.remaining == 0u) && !t->tx_pending(s_pb.t)) {
        pb_finish(PB_STATUS_OK);
    }
}

static void pb_data_out(void) {
    const picoboot_transport_t *t = pb_t();
    uint8_t buf[64];
    uint32_t n = t->rx_available(s_pb.t);
    if (n > sizeof(buf)) n = sizeof(buf);
    if (n > s_pb.remaining) n = s_pb.remaining;
    n = t->rx_read(s_pb.t, buf, n);
    for (uint32_t i = 0u; (i < n) && (s_pb.out_len < PB_OUT_MAX); i++) {
        s_pb.out[s_pb.out_len++] = buf[i];
    }
    s_pb.remaining -= n;
    if (s_pb.remaining == 0u) {
        pb_finish(PB_STATUS_OK);
    }
}

void usb_host_test_pb_i2c_irq_in_task(uint8_t irq) {
    s_pb.irq_in_task = irq;
}

// Whether the interrupt was raised, then the receive FIFO's level before and
// after it, and IC_INTR_MASK after it.
bool usb_host_test_pb_i2c_irq_in_task_result(uint8_t *rx_before, uint8_t *rx_after,
                                             uint32_t *mask_after) {
    *rx_before = s_pb.irq_in_task_rx_before;
    *rx_after = s_pb.irq_in_task_rx_after;
    *mask_after = s_pb.irq_in_task_mask_after;
    return s_pb.irq_in_task_done != 0u;
}

void usb_host_test_pb_i2c_task(void) {
    if (s_pb.irq_in_task) {
        s_pb.irq_in_task_rx_before = s_hw.rx_count;
        usb_host_test_header_irq(s_pb.irq_in_task);
        s_pb.irq_in_task_rx_after = s_hw.rx_count;
        s_pb.irq_in_task_mask_after = s_hw.regs[IC_INTR_MASK / 4u];
        s_pb.irq_in_task = 0u;
        s_pb.irq_in_task_done = 1u;
    }
    switch (s_pb.lib_state) {
        case PB_IDLE:
            pb_take_command();
            break;
        case PB_DATA_IN:
            pb_data_in();
            break;
        case PB_DATA_OUT:
            pb_data_out();
            break;
        case PB_ERASE:
            s_pb.erase_blocks_done++;
            if (--s_pb.erase_blocks_left == 0u) {
                pb_finish(PB_STATUS_OK);
            }
            break;
        default:
            break;
    }
}

void usb_host_test_pb_i2c_reset(void) {
    const picoboot_transport_t *t = pb_t();
    t->rx_clear(s_pb.t);
    t->tx_clear(s_pb.t);
    s_pb.lib_state = PB_IDLE;
    t->phase(s_pb.t, PB_PHASE_COMMAND);
    s_pb.status.token       = 0u;
    s_pb.status.status_code = PB_STATUS_OK;
    s_pb.status.cmd_id      = 0u;
    s_pb.status.in_progress = 0u;
    s_pb.resets++;
}

// picoboot_abort, as picobootx does it on a transport without halts: a command
// waiting on the host for data fails, discarding both queues, and anything else
// is left alone.
void usb_host_test_pb_i2c_abort(void) {
    if ((s_pb.lib_state != PB_DATA_IN) && (s_pb.lib_state != PB_DATA_OUT)) {
        return;
    }
    const picoboot_transport_t *t = pb_t();
    t->rx_clear(s_pb.t);
    t->tx_clear(s_pb.t);
    pb_finish(PB_STATUS_UNKNOWN_ERROR);
    s_pb.aborts++;
}

uint32_t usb_host_test_pb_i2c_aborts(void) {
    return s_pb.aborts;
}

const picoboot_status_t *usb_host_test_pb_i2c_status(void) {
    return &s_pb.status;
}

bool usb_host_test_pb_i2c_present(void) {
    return s_pb.state != NULL;
}

void usb_host_test_pb_set_busy_elsewhere(uint8_t busy) {
    s_pb.busy_elsewhere = busy;
}

uint32_t usb_host_test_pb_i2c_commands(void) {
    return s_pb.commands;
}

uint32_t usb_host_test_pb_i2c_erase_blocks_done(void) {
    return s_pb.erase_blocks_done;
}

uint32_t usb_host_test_pb_i2c_resets(void) {
    return s_pb.resets;
}

// The I2C transport's functions, called as picobootx calls them.
uint32_t usb_host_test_pb_i2c_rx_available(void) {
    return pb_t()->rx_available(s_pb.t);
}

uint32_t usb_host_test_pb_i2c_rx_read(uint8_t *buf, uint32_t len) {
    return pb_t()->rx_read(s_pb.t, buf, len);
}

uint32_t usb_host_test_pb_i2c_tx_write(const uint8_t *buf, uint32_t len) {
    return pb_t()->tx_write(s_pb.t, buf, len);
}

uint32_t usb_host_test_pb_i2c_take_out(uint8_t *buf, uint32_t max_len) {
    uint32_t n = (s_pb.out_len < max_len) ? s_pb.out_len : max_len;
    memcpy(buf, s_pb.out, n);
    return n;
}

// Called between scenarios, with usb_host_test_reset_plugin().
void usb_host_test_reset_i2c(void) {
    memset(&s_hw, 0, sizeof(s_hw));
    s_hw.tx = -1;
    memset(&s_pb, 0, sizeof(s_pb));
}
