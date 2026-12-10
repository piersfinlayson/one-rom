// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

// ORICP over the RP2350's I2C block, in Normal bus mode only.  See
// I2C-PROTOCOL.md.
//
// The I2C interrupt handler:
// - sets the register pointer
// - provides the data for reads
// - receives RBCP frames and picoboot(x) command packets
// - moves picoboot(x) data between the I2C block and a buffer
//
// The main loop:
// - runs the picoboot(x) instance
// - completes RBCP commands
//
// The main loop masks the I2C interrupt while it calls the picobootx library,
// so the handler can't run while the library is updating the instance's state
// or the buffer.  While the interrupt is masked, the I2C block holds SCL low
// once its 16-byte receive FIFO is full or a read is waiting for a byte.
//
// All state is in USB DPRAM, where an unaligned halfword or word access
// faults.  A pointer to it is stored in the system plugin's context slot, so
// it doesn't use the plugin's static RAM.

#include "usb_plugin.h"
#include "usb_i2c.h"
#include "picobootx.h"

// ---------------------------------------------------------------------------
// Hardware
// ---------------------------------------------------------------------------

#define RESETS_BASE         0x40020000u
#define RESETS_RESET_CLR    (RESETS_BASE + 0x3000u)
#define RESETS_RESET_DONE   (RESETS_BASE + 0x08u)
#define RESET_I2C0_BIT      4u

#define IO_BANK0_BASE       0x40028000u
#define GPIO_CTRL(gpio)     (IO_BANK0_BASE + 0x04u + ((gpio) * 8u))
#define GPIO_FUNC_I2C       3u

#define PADS_BANK0_BASE     0x40038000u
#define GPIO_PAD(gpio)      (PADS_BANK0_BASE + 0x04u + ((gpio) * 4u))
#define PAD_SCHMITT         (1u << 1)
#define PAD_DRIVE_4MA       (1u << 4)
#define PAD_IE              (1u << 6)

#define I2C0_BASE           0x40090000u
#define I2C_BLOCK_SPACING   0x8000u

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

#define IC_CON_SPEED_FAST           (2u << 1)
#define IC_CON_RESTART_EN           (1u << 5)
#define IC_CON_STOP_DET_IFADDRESSED (1u << 7)
#define IC_CON_RX_FIFO_FULL_HLD     (1u << 9)

#define IC_DATA_CMD_FIRST_DATA_BYTE (1u << 11)

#define IC_INTR_RX_FULL     (1u << 2)
#define IC_INTR_RD_REQ      (1u << 5)
#define IC_INTR_TX_ABRT     (1u << 6)
#define IC_INTR_STOP_DET    (1u << 9)

// SDA hold after SCL falls when transmitting, in nanoseconds.  Fast mode
// requires at least 300.
#define I2C_SDA_TX_HOLD_NS  300u

#if defined(ORA_HOST_TEST)
uint32_t usb_host_test_reg_read(uint32_t addr);
void usb_host_test_reg_write(uint32_t addr, uint32_t val);
void *usb_host_test_dpram_ptr(uint32_t addr);
#define REG_RD(addr)        usb_host_test_reg_read(addr)
#define REG_WR(addr, val)   usb_host_test_reg_write((addr), (val))
#define DPRAM_PTR(addr)     usb_host_test_dpram_ptr(addr)
#else
#define REG_RD(addr)        (*(volatile uint32_t *)(uintptr_t)(addr))
#define REG_WR(addr, val)   (*(volatile uint32_t *)(uintptr_t)(addr) = (val))
#define DPRAM_PTR(addr)     ((void *)(uintptr_t)(addr))
#endif

// ---------------------------------------------------------------------------
// Register map
// ---------------------------------------------------------------------------

#define PTR_RBCP_FRAME      0x00u
#define PTR_PB_FIRST        0xE0u
#define PTR_PB_CMD          0xE0u
#define PTR_PB_DATA         0xE1u
#define PTR_PB_STATUS       0xE2u
#define PTR_PB_RESET        0xE3u
#define PTR_IDENTITY        0xF0u

#define ORICP_VERSION_MAJOR 0u
#define ORICP_VERSION_MINOR 1u
#define ORICP_VERSION_PATCH 0u
#define ORICP_FLAG_PICOBOOT (1u << 1)
#define ORICP_REGION_SIZE   64u
#define ORICP_IDENTITY_SIZE 16u

static const uint8_t k_identity[ORICP_IDENTITY_SIZE] = {
    'O', 'R', 'I', 'C',
    ORICP_VERSION_MAJOR, ORICP_VERSION_MINOR, ORICP_VERSION_PATCH,
    ORICP_FLAG_PICOBOOT,
    ORICP_REGION_SIZE & 0xFFu, ORICP_REGION_SIZE >> 8,
    0u,
    0u, 0u, 0u, 0u, 0u,
};

#define RBCP_HDR_SIZE       8u
#define RBCP_HDR_LAST_GROUP 0u
#define RBCP_HDR_LAST_CMD   1u
#define RBCP_HDR_TOKEN_LSB  2u
#define RBCP_HDR_TOKEN_MSB  3u
#define RBCP_HDR_PROGRESS   4u
#define RBCP_HDR_RESPONSE   5u

#define RBCP_COMPLETE       0x01u
#define RBCP_PENDING        0xFEu
#define RBCP_STATUS_OK      0x01u
#define RBCP_FAILED         0xFEu

#define RBCP_GROUP_CONTROL  0x00u
#define RBCP_CMD_NOP        0x00u
#define RBCP_GROUP_RESET    0xAAu
#define RBCP_CMD_RESET      0xAAu

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

// Holds a command packet, then the command's OUT or IN data.  It must hold the
// largest piece picobootx writes to its transport at once.
#define I2C_BUF_SIZE        64u
#define I2C_BUF_MASK        (I2C_BUF_SIZE - 1u)
_Static_assert((I2C_BUF_SIZE & I2C_BUF_MASK) == 0u, "I2C_BUF_SIZE must be a power of 2");
_Static_assert(I2C_BUF_SIZE >= PICOBOOT_CMD_LEN, "A command packet must fit the buffer");

typedef struct {
    // The transport context passed to picoboot_init, which must be the first
    // word
    const picoboot_transport_t *table;

    uint32_t base;
    const picoboot_status_t *status;
    uint32_t last_activity_ms;

    // Data bytes the command has left to transfer at 0xE1
    uint32_t xfer_left;

    uint8_t buf[I2C_BUF_SIZE];
    uint8_t head;
    uint8_t count;

    // Register pointer, and bytes written and read since it in this transaction
    uint8_t ptr;
    uint8_t wpos;
    uint8_t rpos;

    // Whether a write is still collecting bytes
    uint8_t write_open;

    // Whether bytes after 0xE0 are going into buf as a command packet, and
    // whether there were more than 32 of them
    uint8_t cmd_collecting;
    uint8_t cmd_overflow;

    // Whether a complete command packet is waiting in buf for the instance
    uint8_t cmd_ready;

    // Whether the data at 0xE1 is IN data
    uint8_t xfer_in;

    // pb_phase_t
    uint8_t phase;

    // A read at 0xE1 is waiting for a byte, holding SCL low
    uint8_t rd_req_waiting;

    // Set by the interrupt for each transaction byte or stop, and cleared by
    // the main loop when it notes the time
    uint8_t activity;

    // The interrupt handler doesn't touch the I2C block while this is set
    uint8_t locked;

    // Set while the main loop resets the instance for a write at 0xE3, which
    // the interrupt handler has already applied to buf and the transfer
    uint8_t in_reset;

    // Writes at 0xE3 the interrupt handler has seen and the main loop has
    // reset the instance for
    uint8_t reset_requests;
    uint8_t resets_done;

    uint8_t rbcp_hdr[RBCP_HDR_SIZE];
    uint8_t rbcp_group;
    uint8_t rbcp_cmd;
    uint8_t rbcp_args;
    uint8_t rbcp_busy;
    uint8_t rbcp_ok;

    uint8_t reserved[3];

    _Alignas(4) uint8_t pb[PICOBOOT_STATE_SIZE];
} usb_i2c_t;
_Static_assert((sizeof(usb_i2c_t) % 4u) == 0u, "usb_i2c_t must be a whole number of words");

static usb_i2c_t *i2c_ctx(void) {
#if defined(ORA_HOST_TEST)
    // The context slot's device address doesn't exist in a host build.
    ora_get_plugin_context_fn_t get_plugin_context =
        context.ora_lookup_fn(ORA_ID_GET_PLUGIN_CONTEXT);
    return (usb_i2c_t *)get_plugin_context(ORA_PLUGIN_TYPE_SYSTEM);
#else
    return *(usb_i2c_t *volatile *)ORA_GET_PLUGIN_CONTEXT_SYSTEM;
#endif
}

static inline pb_state_block_t *i2c_pb(usb_i2c_t *i2c) {
    return (pb_state_block_t *)i2c->pb;
}

static inline usb_i2c_t *i2c_from_tctx(pb_tctx_t t) {
    return (usb_i2c_t *)(uintptr_t)t;
}

// ---------------------------------------------------------------------------
// Buffer
// ---------------------------------------------------------------------------

static void buf_clear(usb_i2c_t *i2c) {
    i2c->head = 0u;
    i2c->count = 0u;
}

static void buf_push(usb_i2c_t *i2c, uint8_t byte) {
    i2c->buf[(uint8_t)(i2c->head + i2c->count) & I2C_BUF_MASK] = byte;
    i2c->count++;
}

static uint8_t buf_pop(usb_i2c_t *i2c) {
    uint8_t byte = i2c->buf[i2c->head];
    i2c->head = (uint8_t)(i2c->head + 1u) & I2C_BUF_MASK;
    i2c->count--;
    return byte;
}

// ---------------------------------------------------------------------------
// picoboot(x) transport
// ---------------------------------------------------------------------------

static uint32_t t_rx_available(pb_tctx_t t) {
    usb_i2c_t *i2c = i2c_from_tctx(t);
    if (i2c->cmd_collecting || (i2c->phase == PB_PHASE_IN)) {
        return 0u;
    }
    return i2c->count;
}

static uint32_t t_rx_read(pb_tctx_t t, void *buf, uint32_t len) {
    usb_i2c_t *i2c = i2c_from_tctx(t);
    uint8_t *out = buf;
    uint32_t n = 0u;
    while ((n < len) && (i2c->count > 0u)) {
        out[n++] = buf_pop(i2c);
    }
    i2c->cmd_ready = 0u;
    return n;
}

// A write at 0xE3 has already emptied buf, and a command packet may have
// arrived since.
static void t_rx_clear(pb_tctx_t t) {
    usb_i2c_t *i2c = i2c_from_tctx(t);
    if (!i2c->in_reset) {
        buf_clear(i2c);
        i2c->cmd_ready = 0u;
    }
}

static void t_phase(pb_tctx_t t, pb_phase_t phase) {
    usb_i2c_t *i2c = i2c_from_tctx(t);
    i2c->phase = (uint8_t)phase;
    if ((phase == PB_PHASE_COMMAND) && !i2c->in_reset) {
        i2c->xfer_left = 0u;
    }
}

static uint32_t t_tx_available(pb_tctx_t t) {
    usb_i2c_t *i2c = i2c_from_tctx(t);
    return I2C_BUF_SIZE - i2c->count;
}

static uint32_t t_tx_write(pb_tctx_t t, const void *buf, uint32_t len) {
    usb_i2c_t *i2c = i2c_from_tctx(t);
    const uint8_t *in = buf;
    uint32_t n = 0u;
    while ((n < len) && (i2c->count < I2C_BUF_SIZE)) {
        buf_push(i2c, in[n++]);
    }
    return n;
}

// The interrupt handler sends a byte as the host reads it.
static void t_tx_flush(pb_tctx_t t) {
    (void)t;
}

static void t_tx_clear(pb_tctx_t t) {
    t_rx_clear(t);
}

static bool t_tx_pending(pb_tctx_t t) {
    return i2c_from_tctx(t)->count > 0u;
}

static const picoboot_transport_t k_i2c_transport = {
    .rx_available = t_rx_available,
    .rx_read      = t_rx_read,
    .rx_clear     = t_rx_clear,
    .phase        = t_phase,
    .tx_available = t_tx_available,
    .tx_write     = t_tx_write,
    .tx_flush     = t_tx_flush,
    .tx_clear     = t_tx_clear,
    .tx_pending   = t_tx_pending,
    .send_ack     = NULL,
    .is_stalled   = NULL,
    .set_stalled  = NULL,
};

// ---------------------------------------------------------------------------
// Transactions, run by the interrupt handler
// ---------------------------------------------------------------------------

static void rbcp_frame(usb_i2c_t *i2c) {
    if (i2c->rbcp_busy) {
        return;
    }
    if ((i2c->rbcp_group == RBCP_GROUP_RESET)
        && (i2c->rbcp_cmd == RBCP_CMD_RESET)
        && (i2c->rbcp_args == 0u)) {
        return;
    }

    uint8_t *hdr = i2c->rbcp_hdr;
    hdr[RBCP_HDR_PROGRESS] = RBCP_PENDING;
    hdr[RBCP_HDR_TOKEN_LSB]++;
    if (hdr[RBCP_HDR_TOKEN_LSB] == 0u) {
        hdr[RBCP_HDR_TOKEN_MSB]++;
    }
    hdr[RBCP_HDR_LAST_GROUP] = i2c->rbcp_group;
    hdr[RBCP_HDR_LAST_CMD] = i2c->rbcp_cmd;

    // NOP is the one RBCP command this device runs over I2C.
    i2c->rbcp_ok = (i2c->rbcp_group == RBCP_GROUP_CONTROL)
                && (i2c->rbcp_cmd == RBCP_CMD_NOP)
                && (i2c->rbcp_args == 0u);
    i2c->rbcp_busy = 1u;
}

// The command packet in buf is complete.  Its direction and dTransferLength set
// what the host may transfer at 0xE1.
static void pb_command_received(usb_i2c_t *i2c) {
    const uint8_t *b = i2c->buf;
    i2c->xfer_in = (b[8] & PICOBOOT_DIR_IN) ? 1u : 0u;
    i2c->xfer_left = (uint32_t)b[12]
                   | ((uint32_t)b[13] << 8)
                   | ((uint32_t)b[14] << 16)
                   | ((uint32_t)b[15] << 24);
    i2c->cmd_ready = 1u;
}

// The end of a write, at a stop, at the next transaction's register pointer,
// or at a read after a repeated start.
static void write_end(usb_i2c_t *i2c) {
    if (!i2c->write_open) {
        return;
    }
    i2c->write_open = 0u;

    if ((i2c->ptr == PTR_RBCP_FRAME) && (i2c->wpos >= 2u)) {
        rbcp_frame(i2c);
    } else if ((i2c->ptr == PTR_PB_CMD) && i2c->cmd_collecting) {
        i2c->cmd_collecting = 0u;
        if (!i2c->cmd_overflow && (i2c->count == PICOBOOT_CMD_LEN)) {
            pb_command_received(i2c);
        } else {
            buf_clear(i2c);
        }
    }
}

// A write at 0xE3, applied at once so that a command packet written straight
// after it is taken.  The main loop resets the instance.
static void pb_reset_requested(usb_i2c_t *i2c) {
    buf_clear(i2c);
    i2c->cmd_ready = 0u;
    i2c->xfer_left = 0u;
    i2c->phase = PB_PHASE_COMMAND;
    i2c->reset_requests++;
}

static void register_pointer(usb_i2c_t *i2c, uint8_t ptr) {
    write_end(i2c);
    i2c->ptr = ptr;
    i2c->wpos = 0u;
    i2c->rpos = 0u;
    i2c->write_open = 1u;

    if (ptr == PTR_PB_CMD) {
        if ((i2c->phase == PB_PHASE_COMMAND) && (i2c->count == 0u)) {
            buf_clear(i2c);
            i2c->cmd_collecting = 1u;
            i2c->cmd_overflow = 0u;
        }
    } else if (ptr == PTR_PB_RESET) {
        pb_reset_requested(i2c);
    }
}

static bool pb_out_open(const usb_i2c_t *i2c) {
    return !i2c->xfer_in && (i2c->xfer_left > 0u);
}

static void write_byte(usb_i2c_t *i2c, uint8_t byte) {
    switch (i2c->ptr) {
        case PTR_RBCP_FRAME:
            if (i2c->wpos == 0u) {
                i2c->rbcp_group = byte;
                i2c->rbcp_args = 0u;
            } else if (i2c->wpos == 1u) {
                i2c->rbcp_cmd = byte;
            } else if (i2c->rbcp_args < 0xFFu) {
                i2c->rbcp_args++;
            }
            break;

        case PTR_PB_CMD:
            if (i2c->cmd_collecting) {
                if (i2c->count < PICOBOOT_CMD_LEN) {
                    buf_push(i2c, byte);
                } else {
                    i2c->cmd_overflow = 1u;
                }
            }
            break;

        case PTR_PB_DATA:
            if (pb_out_open(i2c)) {
                buf_push(i2c, byte);
                i2c->xfer_left--;
            }
            break;

        default:
            break;
    }
    if (i2c->wpos < 0xFFu) {
        i2c->wpos++;
    }
}

// Whether the next byte in the receive FIFO can be taken.  OUT data waits in
// the FIFO while buf is full, and the I2C block holds SCL low once the FIFO is
// full too.
static bool rx_room(const usb_i2c_t *i2c) {
    return !(i2c->write_open
             && (i2c->ptr == PTR_PB_DATA)
             && pb_out_open(i2c)
             && (i2c->count == I2C_BUF_SIZE));
}

// The next byte of a read at 0xE1.  False where the read waits for a byte the
// instance hasn't produced yet.
static bool pb_in_byte(usb_i2c_t *i2c, uint8_t *byte) {
    *byte = 0u;
    if (!i2c->xfer_in || (i2c->xfer_left == 0u)) {
        return true;
    }
    // Until the instance reads the command, buf holds the command packet.
    if ((i2c->phase == PB_PHASE_IN) && (i2c->count > 0u)) {
        *byte = buf_pop(i2c);
        i2c->xfer_left--;
        return true;
    }
    if (!i2c->cmd_ready && (i2c->phase != PB_PHASE_IN)) {
        // picobootx sets the phase to PB_PHASE_COMMAND whenever it ends or
        // abandons a command, and that clears xfer_left.  Zeros here keep any
        // other state from holding SCL low for good.
        return true;
    }
    // The command is waiting to be read, or its data is being produced.
    return false;
}

// Byte pos of the command status of the packet in buf, as picobootx sets it
// once it reads the packet: the packet's token and command, OK, in progress.
static uint8_t pb_received_status_byte(const usb_i2c_t *i2c, uint32_t pos) {
    if (pos < 4u) {
        return i2c->buf[4u + pos];
    }
    if (pos == 8u) {
        return i2c->buf[8];
    }
    return (pos == 9u) ? 1u : 0u;
}

// The next byte of a read.  False where the read waits.
static bool read_byte(usb_i2c_t *i2c, uint8_t *byte) {
    uint8_t ptr = i2c->ptr;
    uint32_t pos = i2c->rpos;
    *byte = 0u;

    if (ptr < PTR_PB_FIRST) {
        uint32_t offset = ptr + pos;
        if (offset < RBCP_HDR_SIZE) {
            *byte = i2c->rbcp_hdr[offset];
        }
    } else if (ptr == PTR_PB_DATA) {
        if (!pb_in_byte(i2c, byte)) {
            return false;
        }
    } else if (ptr == PTR_PB_STATUS) {
        // Until picobootx reads the packet in buf, its status is the
        // previous command's.
        if (pos < PICOBOOT_STATUS_LEN) {
            *byte = i2c->cmd_ready ? pb_received_status_byte(i2c, pos)
                                   : ((const uint8_t *)i2c->status)[pos];
        }
    } else if (ptr >= PTR_IDENTITY) {
        uint32_t offset = (uint32_t)(ptr - PTR_IDENTITY) + pos;
        if (offset < ORICP_IDENTITY_SIZE) {
            *byte = k_identity[offset];
        }
    }

    if (i2c->rpos < 0xFFu) {
        i2c->rpos++;
    }
    return true;
}

// Serve everything the I2C block has waiting, then unmask the interrupts that
// can be served next.  Called with the I2C interrupts masked, from the
// interrupt handler or the main loop.
static void i2c_service(usb_i2c_t *i2c) {
    uint32_t base = i2c->base;

    while ((REG_RD(base + IC_RXFLR) > 0u) && rx_room(i2c)) {
        uint32_t data_cmd = REG_RD(base + IC_DATA_CMD);
        uint8_t byte = (uint8_t)data_cmd;
        i2c->activity = 1u;
        if (data_cmd & IC_DATA_CMD_FIRST_DATA_BYTE) {
            register_pointer(i2c, byte);
        } else {
            write_byte(i2c, byte);
        }
    }

    // A stop or a read belongs after every byte already received, so neither
    // is served while the receive FIFO holds any.
    bool rx_empty = (REG_RD(base + IC_RXFLR) == 0u);
    uint32_t raw = REG_RD(base + IC_RAW_INTR_STAT);

    if (raw & IC_INTR_TX_ABRT) {
        (void)REG_RD(base + IC_CLR_TX_ABRT);
    }

    if (rx_empty && (raw & IC_INTR_STOP_DET)) {
        (void)REG_RD(base + IC_CLR_STOP_DET);
        write_end(i2c);
        i2c->rpos = 0u;
        i2c->activity = 1u;
    }

    i2c->rd_req_waiting = 0u;
    if (rx_empty && (raw & IC_INTR_RD_REQ)) {
        write_end(i2c);
        uint8_t byte;
        if (read_byte(i2c, &byte)) {
            REG_WR(base + IC_DATA_CMD, byte);
            (void)REG_RD(base + IC_CLR_RD_REQ);
            i2c->activity = 1u;
        } else {
            i2c->rd_req_waiting = 1u;
        }
    }

    // While the FIFO holds bytes buf has no room for, the main loop serves
    // the rest once it has made room.
    uint32_t mask = 0u;
    if (rx_room(i2c)) {
        mask = IC_INTR_RX_FULL | IC_INTR_STOP_DET | IC_INTR_TX_ABRT;
        if (!i2c->rd_req_waiting) {
            mask |= IC_INTR_RD_REQ;
        }
    }
    REG_WR(base + IC_INTR_MASK, mask);
}

void usb_i2c_irq(void) {
    usb_i2c_t *i2c = i2c_ctx();
    if (i2c == NULL) {
        return;
    }
    if (i2c->locked) {
        // Pending from before the main loop masked the interrupts.
        REG_WR(i2c->base + IC_INTR_MASK, 0u);
        return;
    }
    i2c_service(i2c);
}

// ---------------------------------------------------------------------------
// Main loop
// ---------------------------------------------------------------------------

// The compiler may move the state's ordinary loads and stores across a
// register access, and the barriers keep them inside the locked region.
static void i2c_lock(usb_i2c_t *i2c) {
    i2c->locked = 1u;
    __asm__ volatile("" ::: "memory");
    REG_WR(i2c->base + IC_INTR_MASK, 0u);
    __asm__ volatile("" ::: "memory");
}

static void i2c_unlock(usb_i2c_t *i2c) {
    __asm__ volatile("" ::: "memory");
    i2c->locked = 0u;
    i2c_service(i2c);
}

static void rbcp_task(usb_i2c_t *i2c) {
    if (!i2c->rbcp_busy) {
        return;
    }
    i2c->rbcp_hdr[RBCP_HDR_RESPONSE] = i2c->rbcp_ok ? RBCP_STATUS_OK : RBCP_FAILED;
    i2c->rbcp_hdr[RBCP_HDR_PROGRESS] = RBCP_COMPLETE;
    i2c->rbcp_busy = 0u;
}

static void pb_idle_abort(usb_i2c_t *i2c) {
    uint32_t now = context.get_plugin_uptime_ms();
    if (i2c->activity) {
        i2c->activity = 0u;
        i2c->last_activity_ms = now;
    }
    bool waiting = (i2c->phase == PB_PHASE_IN) || (i2c->phase == PB_PHASE_OUT);
    if (waiting && ((now - i2c->last_activity_ms) >= USB_I2C_IDLE_ABORT_MS)) {
        LOG("I2C: picoboot command idle for %ums, aborting", USB_I2C_IDLE_ABORT_MS);
        picoboot_abort(i2c_pb(i2c));
        i2c->last_activity_ms = now;
    }
}

void usb_i2c_task(void) {
    usb_i2c_t *i2c = i2c_ctx();
    if (i2c == NULL) {
        return;
    }
    i2c_lock(i2c);

    if (i2c->resets_done != i2c->reset_requests) {
        i2c->resets_done = i2c->reset_requests;
        i2c->in_reset = 1u;
        picoboot_reset(i2c_pb(i2c));
        i2c->in_reset = 0u;
    }
    pb_idle_abort(i2c);
    picoboot_task(i2c_pb(i2c));
    rbcp_task(i2c);

    i2c_unlock(i2c);
}

// ---------------------------------------------------------------------------
// Set up
// ---------------------------------------------------------------------------

// SDA and SCL, from the reserved image select pins.  SDA is the even GPIO and
// both must reach the same I2C block.  Returns the block, or -1.
static int i2c_pins(uint8_t *sda, uint8_t *scl) {
    ora_get_metadata_uint_fn_t get_uint = context.ora_lookup_fn(ORA_ID_GET_METADATA_UINT);
    ora_get_metadata_uint_at_fn_t get_uint_at =
        context.ora_lookup_fn(ORA_ID_GET_METADATA_UINT_AT);
    if ((get_uint == NULL) || (get_uint_at == NULL)) {
        return -1;
    }

    // Left at none reserved where the firmware can't say.
    uint32_t reserved = 0u;
    (void)get_uint(ORA_METADATA_KEY_RESERVED_SEL_PINS, &reserved);

    uint8_t gpios[2];
    uint8_t found = 0u;
    for (uint32_t pin = 0u; pin < 8u; pin++) {
        if (!(reserved & (1u << pin))) {
            continue;
        }
        uint32_t gpio = ORA_GPIO_NONE;
        if ((found == 2u)
            || (get_uint_at(ORA_METADATA_KEY_GPIO_SEL, pin, &gpio) != ORA_RESULT_OK)
            || ((uint8_t)gpio == ORA_GPIO_NONE)) {
            LOG("I2C: off, as two reserved image select pins are required");
            return -1;
        }
        gpios[found++] = (uint8_t)gpio;
    }
    if (found != 2u) {
        LOG("I2C: off, as two reserved image select pins are required");
        return -1;
    }

    *sda = (gpios[0] & 1u) ? gpios[1] : gpios[0];
    *scl = (gpios[0] & 1u) ? gpios[0] : gpios[1];
    int block = (*sda >> 1) & 1;
    if ((*sda & 1u) || !(*scl & 1u) || (((*scl >> 1) & 1) != block)) {
        LOG("I2C: off, as GPIOs %u and %u aren't an I2C SDA and SCL pair",
            (unsigned)gpios[0], (unsigned)gpios[1]);
        return -1;
    }
    return block;
}

static void i2c_hw_init(usb_i2c_t *i2c, uint32_t block, uint8_t sda, uint8_t scl) {
    uint32_t base = i2c->base;

    REG_WR(RESETS_RESET_CLR, 1u << (RESET_I2C0_BIT + block));
    while (!(REG_RD(RESETS_RESET_DONE) & (1u << (RESET_I2C0_BIT + block)))) {
        ;
    }

    ora_get_sysclk_mhz_fn_t get_sysclk_mhz = context.ora_lookup_fn(ORA_ID_GET_SYSCLK_MHZ);
    uint32_t sysclk_mhz = get_sysclk_mhz ? get_sysclk_mhz() : 150u;

    REG_WR(base + IC_ENABLE, 0u);
    REG_WR(base + IC_CON, IC_CON_SPEED_FAST
                          | IC_CON_RESTART_EN
                          | IC_CON_STOP_DET_IFADDRESSED
                          | IC_CON_RX_FIFO_FULL_HLD);
    REG_WR(base + IC_SAR, USB_I2C_ADDRESS);
    REG_WR(base + IC_RX_TL, 0u);
    REG_WR(base + IC_TX_TL, 0u);
    REG_WR(base + IC_SDA_HOLD, ((sysclk_mhz * I2C_SDA_TX_HOLD_NS) / 1000u) + 1u);
    REG_WR(base + IC_ACK_GENERAL_CALL, 0u);
    REG_WR(base + IC_INTR_MASK, 0u);
    (void)REG_RD(base + IC_CLR_INTR);
    REG_WR(base + IC_ENABLE, 1u);

    // The bus provides the pull-ups.
    REG_WR(GPIO_CTRL(sda), GPIO_FUNC_I2C);
    REG_WR(GPIO_CTRL(scl), GPIO_FUNC_I2C);
    REG_WR(GPIO_PAD(sda), PAD_IE | PAD_DRIVE_4MA | PAD_SCHMITT);
    REG_WR(GPIO_PAD(scl), PAD_IE | PAD_DRIVE_4MA | PAD_SCHMITT);
}

void usb_i2c_init(void) {
    ora_lookup_fn_t lookup = context.ora_lookup_fn;
    ora_alloc_mem_fn_t alloc_mem = lookup(ORA_ID_ALLOC_MEM);
    ora_claim_hw_fn_t claim_hw = lookup(ORA_ID_CLAIM_HW);
    ora_claim_gpio_fn_t claim_gpio = lookup(ORA_ID_CLAIM_GPIO);
    ora_set_irq_enabled_fn_t set_irq_enabled = lookup(ORA_ID_SET_IRQ_ENABLED);
    ora_set_plugin_context_fn_t set_plugin_context = lookup(ORA_ID_SET_PLUGIN_CONTEXT);
    if ((alloc_mem == NULL) || (claim_hw == NULL) || (claim_gpio == NULL)
        || (set_irq_enabled == NULL) || (set_plugin_context == NULL)) {
        LOG("I2C: off, as the firmware doesn't support it");
        return;
    }

    uint8_t sda;
    uint8_t scl;
    int block = i2c_pins(&sda, &scl);
    if (block < 0) {
        return;
    }

    uint32_t instance = (uint32_t)block;
    uint32_t irq = ORA_IRQ_I2C0_IRQ + (uint32_t)block;
    if ((claim_hw(ORA_HW_I2C, &instance, 0u) != ORA_RESULT_OK)
        || (claim_hw(ORA_HW_IRQ, &irq, 0u) != ORA_RESULT_OK)
        || (claim_gpio(sda, 0u) != ORA_RESULT_OK)
        || (claim_gpio(scl, 0u) != ORA_RESULT_OK)) {
        LOG("I2C: off, as I2C%d or GPIOs %u and %u are in use",
            block, (unsigned)sda, (unsigned)scl);
        return;
    }

    ora_alloc_request_t req = {
        .size = sizeof(req),
        .max_access_cycles = 2u,  // USB DPRAM.  See ora_alloc_request_t.
        .accept = ORA_MEM_ACCEPT_ALIGNED_ONLY | ORA_MEM_ACCEPT_NO_EXEC
                | ORA_MEM_ACCEPT_SLOWER,
        .bytes = sizeof(usb_i2c_t),
    };
    uint32_t addr = 0u;
    if (alloc_mem(&req, &addr) != ORA_RESULT_OK) {
        LOG("I2C: off, as %u bytes of memory aren't free", (unsigned)sizeof(usb_i2c_t));
        return;
    }

    usb_i2c_t *i2c = DPRAM_PTR(addr);
    volatile uint32_t *words = (volatile uint32_t *)i2c;
    for (uint32_t i = 0u; i < (sizeof(usb_i2c_t) / 4u); i++) {
        words[i] = 0u;
    }
    i2c->table = &k_i2c_transport;
    i2c->base = I2C0_BASE + ((uint32_t)block * I2C_BLOCK_SPACING);
    i2c->rbcp_hdr[RBCP_HDR_PROGRESS] = RBCP_COMPLETE;
    i2c->rbcp_hdr[RBCP_HDR_RESPONSE] = RBCP_STATUS_OK;

    usb_picoboot_instance_init(i2c_pb(i2c), &i2c->table);
    i2c->status = picoboot_status(i2c_pb(i2c));

    set_plugin_context(ORA_PLUGIN_TYPE_SYSTEM, i2c);
    i2c_hw_init(i2c, (uint32_t)block, sda, scl);

    i2c_service(i2c);
    if (set_irq_enabled((ora_irq_t)irq, 1u, 0u) != ORA_RESULT_OK) {
        ERR("I2C: can't enable interrupt %u", (unsigned)irq);
        return;
    }
    LOG("I2C: address 0x%02x on I2C%d, SDA GPIO %u, SCL GPIO %u, %u bytes",
        USB_I2C_ADDRESS, block, (unsigned)sda, (unsigned)scl,
        (unsigned)sizeof(usb_i2c_t));
}
