// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

#if !defined(USB_CUSTOM_PBX_H)
#define USB_CUSTOM_PBX_H

#include <stdint.h>

// ---------------------------------------------------------------------------
// One ROM picobootx protocol extensions
// ---------------------------------------------------------------------------

#define ONEROM_PICOBOOTX_MAGIC  ('O' | ('N' << 8) | ('E' << 16) | ('R' << 24))

// Version of the One ROM picobootx extension - the wire surface described by
// this header - reported by ONEROM_CMD_GET_CAPS.  It is deliberately separate
// from the USB plugin's own version: the plugin version tracks the plugin, this
// tracks the protocol, and a host cares about the latter.
//
// 1.0 is the first version that can report itself at all.  A device that
// predates ONEROM_CMD_GET_CAPS has no extension version, which is exactly what
// its refusal of the capability probe tells the host.  Bump the minor for an
// additive change (a new command, or a new field within a struct's reserved
// space gated by a ONEROM_FEAT_* bit) and the major only for one that breaks an
// existing host - which should not happen.
#define ONEROM_PBX_EXT_MAJOR  1u
#define ONEROM_PBX_EXT_MINOR  3u

// All One ROM custom commands carry all 16 argument bytes.
#define ONEROM_CMD_ARGS_LEN  16u

// Largest data-IN response this extension will produce, in bytes.
//
// picoboot's own transfer-length convention - the one PB_CMD_GET_INFO enforces
// directly - is at most 256 bytes, and both responses defined here fit inside
// it with room to spare (32 for the capabilities, 192 for a whole RP2350B's
// worth of GPIO entries).  Bounding it here means a host asking for an absurd
// transfer_len is rejected up front rather than being streamed to.
#define ONEROM_MAX_TRANSFER_LEN  256u

// Command IDs.
//
// ONEROM_CMD_GET_CAPS and ONEROM_CMD_GPIO_QUERY return data to the host, so
// they are sent with picobootx's PICOBOOT_DIR_IN (0x80) bit set in cmd_id -
// 0x82 and 0x84 as they appear on the wire.  ONEROM_CMD_SET_LED,
// ONEROM_CMD_GPIO_SET, ONEROM_CMD_SET_STANDBY and ONEROM_CMD_SERVE_SLOT have no
// data phase and travel with the bit clear.
typedef enum {
    ONEROM_CMD_SET_LED     = 0x01,
    ONEROM_CMD_GET_CAPS    = 0x02,
    ONEROM_CMD_GPIO_SET    = 0x03,
    ONEROM_CMD_GPIO_QUERY  = 0x04,
    ONEROM_CMD_LED_QUERY   = 0x05,
    ONEROM_CMD_SET_STANDBY = 0x06,
    ONEROM_CMD_SERVE_SLOT  = 0x07,
} onerom_cmd_id_t;

// Every reserved field below is zero on send and ignored on receive.  That is
// deliberate, and it has a consequence worth stating: because a reserved field
// is ignored rather than rejected, a stale host's garbage is indistinguishable
// from a new host's deliberate value, so neither side can ever infer intent
// from one.  Any future use of reserved space must therefore be gated by a
// ONEROM_FEAT_* capability bit, never by sniffing the field itself.

// ---------------------------------------------------------------------------
// ONEROM_CMD_SET_LED
// ---------------------------------------------------------------------------

// ONEROM_LED_CYCLE and ONEROM_LED_BREATHE are built out of a colour, so a
// device refuses them for the status LED.  The rest apply to either LED.
typedef enum {
    ONEROM_LED_OFF     = 0x00,
    ONEROM_LED_ON      = 0x01,
    ONEROM_LED_BEACON  = 0x02,
    ONEROM_LED_FLAME   = 0x03,
    ONEROM_LED_CYCLE   = 0x04,
    ONEROM_LED_BREATHE = 0x05,
    ONEROM_LED_BLINK   = 0x06,
} onerom_led_subcmd_t;

// Which LED a SET_LED addresses.  A channel number rather than a fixed set, so
// a One ROM that gains further LEDs numbers them from 2 upwards.  A device
// refuses a channel it does not have rather than silently driving another.
typedef enum {
    ONEROM_LED_ID_STATUS = 0x00,
    ONEROM_LED_ID_RGB    = 0x01,
} onerom_led_id_t;

// Every field after sub_cmd reads as "the device chooses" when zero, which is
// what lets a host that predates them send zeros and get the behaviour it
// always got.
typedef struct __attribute__((packed)) {
    uint8_t  led_id;     // onerom_led_id_t
    uint8_t  sub_cmd;    // onerom_led_subcmd_t
    uint8_t  reserved[2];

    // The colour, for the LEDs and modes that take one.  All three zero means
    // the host named no colour, which the device reads as red.
    uint8_t  red;
    uint8_t  green;
    uint8_t  blue;

    // Brightness as a percentage, 1 to 100.  Zero is the device's default.
    uint8_t  brightness;

    // How long one repetition of the mode takes.  Zero is the mode's default.
    uint16_t period_ms;

    // How long to stay in this mode before returning to the one before it.
    // Zero holds it until something changes it.
    uint32_t hold_ms;

    uint8_t  reserved1[2];
} onerom_set_led_args_t;
_Static_assert(sizeof(onerom_set_led_args_t) == 16, "onerom_set_led_args_t size mismatch");

// ---------------------------------------------------------------------------
// ONEROM_CMD_LED_QUERY - what one LED is doing now
//
// IN, transfer_len up to ONEROM_LED_STATE_LEN.  struct_len says how many bytes
// are meaningful, on the same terms as ONEROM_CMD_GET_CAPS: a host must accept
// any struct_len and must never require it to equal ONEROM_LED_STATE_LEN.
//
// No capability bit gates this.  A plugin that predates the command refuses it
// outright with PB_STATUS_UNKNOWN_CMD, which a host can act on - unlike
// SET_LED's extended arguments, which an older plugin accepts and ignores.
// ---------------------------------------------------------------------------

typedef struct __attribute__((packed)) {
    uint8_t led_id;         // onerom_led_id_t
    uint8_t reserved[15];
} onerom_led_query_args_t;
_Static_assert(sizeof(onerom_led_query_args_t) == 16, "onerom_led_query_args_t size mismatch");

#define ONEROM_LED_STATE_LEN  16u

// Mirrors the firmware's ora_led_state_t, which is where every field but
// struct_len comes from.
typedef struct __attribute__((packed)) {
    // Bytes of this response that are meaningful.  Never assume this equals
    // ONEROM_LED_STATE_LEN.
    uint16_t struct_len;

    uint8_t  led_id;        // onerom_led_id_t, echoing what was asked for

    // Whether this board has this LED.  A board without one still answers,
    // which is what tells a host "this board has no RGB LED" rather than "this
    // device cannot be asked".
    uint8_t  present;

    uint8_t  mode;          // onerom_led_subcmd_t
    uint8_t  brightness;    // percentage, 0 on an LED that has no brightness
    uint8_t  red;
    uint8_t  green;
    uint8_t  blue;

    // The GPIO this LED is on, or GPIO_NONE where the board has none.
    uint8_t  gpio;

    uint8_t  reserved0;

    uint16_t period_ms;

    uint8_t  reserved1[3];
} onerom_led_state_t;
_Static_assert(sizeof(onerom_led_state_t) == ONEROM_LED_STATE_LEN, "onerom_led_state_t size mismatch");

// ---------------------------------------------------------------------------
// ONEROM_CMD_GET_CAPS - what this device's picobootx extension supports
//
// IN, transfer_len ONEROM_CAPS_LEN.  The host always asks for exactly
// ONEROM_CAPS_LEN bytes and the device zero-fills all of them.  struct_len says
// how many of those bytes are meaningful, which is what lets this structure
// grow without a protocol change: a host must accept any struct_len and ignore
// everything beyond it, and must never require it to equal ONEROM_CAPS_LEN.
// ---------------------------------------------------------------------------

#define ONEROM_CAPS_LEN  32u

typedef struct __attribute__((packed)) {
    // Bytes of this response that are meaningful.  Never assume this equals
    // ONEROM_CAPS_LEN.
    uint16_t struct_len;

    // One ROM picobootx extension version, independent of the plugin's own.
    uint8_t  ext_major;
    uint8_t  ext_minor;

    // ONEROM_FEAT_* bitmap.  Computed at plugin init from which ORA lookups
    // succeeded, so a new plugin on older firmware reports the GPIO bits clear
    // and the host never sends the commands.
    uint32_t features;

    // GPIOs this device has: the running variant's MAX_GPIOS, 30 on an RP2350A
    // and 48 on an RP2350B.  It is not a constant and neither side may assume
    // one; the host sizes its ONEROM_CMD_GPIO_QUERY request from it.
    uint8_t  num_gpios;

    uint8_t  reserved0[3];

    // Longest bounded hold ONEROM_CMD_GPIO_SET will accept, in milliseconds.
    uint32_t max_hold_ms;

    uint8_t  reserved1[16];
} onerom_caps_t;
_Static_assert(sizeof(onerom_caps_t) == ONEROM_CAPS_LEN, "onerom_caps_t size mismatch");

// Feature bits in onerom_caps_t.features.
#define ONEROM_FEAT_GPIO_SET    (1u << 0)   // ONEROM_CMD_GPIO_SET is available
#define ONEROM_FEAT_GPIO_QUERY  (1u << 1)   // ONEROM_CMD_GPIO_QUERY is available
#define ONEROM_FEAT_GPIO_HOLD   (1u << 2)   // duration_ms/after_state are honoured
#define ONEROM_FEAT_LED_ARGS    (1u << 3)   // SET_LED's colour/brightness/
                                            // period/hold are honoured
#define ONEROM_FEAT_STANDBY     (1u << 4)   // ONEROM_CMD_SET_STANDBY is available
#define ONEROM_FEAT_GPIO_USES   (1u << 5)   // onerom_gpio_entry_t's uses is filled in
#define ONEROM_FEAT_SERVE_SLOT  (1u << 6)   // ONEROM_CMD_SERVE_SLOT is available
// Bits 7 upwards are reserved.

// The longest hold SET_LED accepts is ORA_LED_MAX_HOLD_MS, from the ORA API.
// A longer request is refused rather than clamped.

// ---------------------------------------------------------------------------
// ONEROM_CMD_GPIO_SET - drive a GPIO, optionally for a bounded period
//
// No data phase; everything travels in the 16 argument bytes.
// ---------------------------------------------------------------------------

// State to place a GPIO in.  Mirrors ora_gpio_state_t value for value.
typedef enum {
    ONEROM_GPIO_STATE_LOW   = 0,   // Drive low
    ONEROM_GPIO_STATE_HIGH  = 1,   // Drive high
    ONEROM_GPIO_STATE_INPUT = 2,   // Release - output driver off, high impedance
} onerom_gpio_state_t;

// Drive the GPIO even though One ROM is using it.  Mirrors ORA_GPIO_FLAG_FORCE.
#define ONEROM_GPIO_FLAG_FORCE  (1u << 0)

typedef struct __attribute__((packed)) {
    uint8_t  gpio;
    uint8_t  state;        // onerom_gpio_state_t
    uint8_t  after_state;  // onerom_gpio_state_t to revert to when duration_ms expires
    uint8_t  flags;        // ONEROM_GPIO_FLAG_*
    uint32_t duration_ms;  // 0 = latch indefinitely, after_state unused
    uint32_t reserved0;
    uint32_t reserved1;
} onerom_gpio_set_args_t;
_Static_assert(sizeof(onerom_gpio_set_args_t) == 16, "onerom_gpio_set_args_t size mismatch");

// ---------------------------------------------------------------------------
// ONEROM_CMD_SET_STANDBY - turn standby on or off
//
// No data phase.  A standby value other than 0 or 1 fails with
// PB_STATUS_INVALID_ARG.  The command fails with PB_STATUS_NOT_PERMITTED where
// ONEROM_FEAT_STANDBY is clear.
// ---------------------------------------------------------------------------

typedef struct __attribute__((packed)) {
    uint8_t  standby;      // 1 = standby, 0 = serving
    uint8_t  reserved0[3];
    uint32_t reserved1;
    uint32_t reserved2;
    uint32_t reserved3;
} onerom_set_standby_args_t;
_Static_assert(sizeof(onerom_set_standby_args_t) == 16, "onerom_set_standby_args_t size mismatch");

// ---------------------------------------------------------------------------
// ONEROM_CMD_SERVE_SLOT - serve a flash slot while One ROM runs
//
// No data phase.  The slot is copied into whichever of RAM slots 0 and 1 isn't
// being served, then served.  With one RAM slot it is copied over the image
// being served, and the machine may read a mix of old and new bytes during the
// copy.  After a reset One ROM serves the slot it boots with.
//
// | Outcome                                           | Status               |
// | ------------------------------------------------- | -------------------- |
// | Served                                            | OK                   |
// | Not a ROM slot, or unknown flags                  | INVALID_ARG          |
// | Served differently from the booted slot           | PRECONDITION_NOT_MET |
// | Size differs from the booted slot's               | INVALID_DATA         |
// | One RAM slot without ONEROM_SERVE_ALLOW_OVERWRITE | BUFFER_TOO_SMALL     |
// | ONEROM_FEAT_SERVE_SLOT is clear                   | NOT_PERMITTED        |
// | Any other failure                                 | UNKNOWN_ERROR        |
// ---------------------------------------------------------------------------

// Serve the slot even when its chip selects, serving setup or firmware
// overrides differ from the booted slot's.  One ROM serves it as the booted
// slot.
#define ONEROM_SERVE_ALLOW_MISMATCH   (1u << 0)

// With one RAM slot, copy the slot over the image being served.
#define ONEROM_SERVE_ALLOW_OVERWRITE  (1u << 1)

typedef struct __attribute__((packed)) {
    uint8_t  flash_slot;   // As 'onerom inspect slots' numbers it, excluding plugins
    uint8_t  flags;        // ONEROM_SERVE_*
    uint8_t  reserved[14];
} onerom_serve_slot_args_t;
_Static_assert(sizeof(onerom_serve_slot_args_t) == 16, "onerom_serve_slot_args_t size mismatch");

// ---------------------------------------------------------------------------
// ONEROM_CMD_GPIO_QUERY - what One ROM is using a run of GPIOs for
//
// IN, transfer_len = count * sizeof(onerom_gpio_entry_t).  The host sizes the
// run from the caps num_gpios, never from a constant.
//
// picoboot's transfer-length convention - the one PB_CMD_GET_INFO enforces
// directly - is a multiple of 4, at most 256 bytes.  An entry is 4 bytes, so
// the whole device fits in one command on either variant: 48 * 4 = 192 on an
// RP2350B, 30 * 4 = 120 on an RP2350A.  That headroom is the budget for any
// future growth of onerom_gpio_entry_t: at 5 bytes per entry the multiple-of-4
// rule breaks, and at 6 the RP2350B no longer fits.  Grow the entry and a host
// must start splitting the sweep.
//
// Where ONEROM_FEAT_GPIO_USES is set, uses holds bits 0 to 7 of
// ora_gpio_info_t::uses, so it covers ora_gpio_use_t values up to 7.  A use
// above 7 requires a longer entry, which an older host can't decode, so it also
// requires a new ONEROM_FEAT_* caps bit.  The plugin API tester fails on an
// ora_gpio_use_t value above 7.
// ---------------------------------------------------------------------------

typedef struct __attribute__((packed)) {
    uint8_t  first_gpio;
    uint8_t  count;        // 1..num_gpios; first_gpio + count must be <= num_gpios
    uint8_t  reserved[14];
} onerom_gpio_query_args_t;
_Static_assert(sizeof(onerom_gpio_query_args_t) == 16, "onerom_gpio_query_args_t size mismatch");

typedef struct __attribute__((packed)) {
    uint8_t use;        // ora_gpio_use_t
    uint8_t level;      // Level currently on the pad, 0 or 1
    uint8_t is_output;  // 1 if the output driver is enabled, 0 if not
    uint8_t uses;       // ora_gpio_info_t::uses bits 0 to 7
} onerom_gpio_entry_t;
_Static_assert(sizeof(onerom_gpio_entry_t) == 4, "onerom_gpio_entry_t size mismatch");

// ---------------------------------------------------------------------------
// Internal types to handle One ROM picoboot protocol extensions
// ---------------------------------------------------------------------------
// State of an in-flight device -> host data phase for a custom command.
//
// picobootx keeps no cursor on our behalf: it calls the fill callback
// repeatedly until the callback says it is done, and the callback is
// responsible for remembering where it got to.  This is that memory.  Only one
// custom transfer can be in flight at a time - picoboot is a strictly
// sequential protocol, one command in flight per connection - so a single
// instance in the plugin context suffices.  dispatch sets it up; fill consumes
// it.
typedef struct {
    // Bytes already handed to picobootx for this transfer.
    uint32_t offset;

    // Bytes this transfer will produce in total, which is the command's
    // transfer_len: the host reads exactly that many, so the fill callback must
    // produce exactly that many, padding with zeros if the response is shorter.
    uint32_t total;

    // ONEROM_CMD_GPIO_QUERY only: the first GPIO of the run being reported.
    uint8_t first_gpio;

    // ONEROM_CMD_LED_QUERY only: the LED being reported.
    uint8_t led_id;
} onerom_in_xfer_t;

#endif // USB_CUSTOM_PBX_H