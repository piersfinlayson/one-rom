// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

// One ROM user plugin to find shorted and badly soldered pins

#include "plugin.h"

#define VERSION_MAJOR  0
#define VERSION_MINOR  1
#define VERSION_PATCH  0

#define STR(x)       #x
#define XSTR(x)      STR(x)
#define VERSION_STR  XSTR(VERSION_MAJOR) "." XSTR(VERSION_MINOR) "." XSTR(VERSION_PATCH)

ORA_USER_PLUGIN(
    pin_diagnostics_setup,
    pin_diagnostics_loop,
    VERSION_MAJOR, VERSION_MINOR, VERSION_PATCH, 0,
    0, 8, 0     // Minimum One ROM firmware version required
);

#define NO_GPIO     0xFFu
#define HEADER_PIN  0u

typedef struct {
    char    name[8];
    uint8_t pin;        // Socket pin number or HEADER_PIN
    uint8_t gpios[2];   // Second is NO_GPIO unless the pin has two GPIOs
} board_pin_t;

typedef struct {
    const char        *name;
    const board_pin_t *pins;
    uint8_t            num_pins;
    uint8_t            swd_shared;  // SEL_C and SEL_D are also SWCLK and SWDIO
} board_t;

#include "pin_map.h"

// RP2350 pad control register for a GPIO
#if !defined(ORA_HOST_TEST)
#define PAD(gpio)  (*(volatile uint32_t *)(0x40038004u + (4u * (gpio))))

// The word whose top byte is the RP2350's stepping, for example 3 for A3
#define BOOTROM_VERSION_WORD  (*(volatile const uint32_t *)0x00000010u)

#define SYSCFG_DBGFORCE  (*(volatile uint32_t *)0x4000800Cu)
#endif
#define PAD_PULL_DOWN  (1u << 2)
#define PAD_PULL_UP    (1u << 3)
#define PAD_ISOLATE    (1u << 8)
#define SWCLK_PAD      48u
#define SWDIO_PAD      49u

#define DBGFORCE_ATTACH  (1u << 3)

// ora_delay_ms() can return up to 1ms early
#define SETTLE_MS    2u
#define DEBOUNCE_MS  50u

static ora_log_write_fn_t  log_write;
static ora_gpio_set_fn_t   gpio_set;
static ora_gpio_query_fn_t gpio_query;

static const board_t *board;
static uint8_t is_down[MAX_PINS];
static uint8_t change_ms[MAX_PINS];

// A log line, written whole because a log write that doesn't fit is dropped
typedef struct {
    char     text[96];
    uint32_t len;
} line_t;

static void add_text(line_t *line, const char *text) {
    while ((*text != '\0') && (line->len < sizeof(line->text))) {
        line->text[line->len++] = *text++;
    }
}

static void add_num(line_t *line, uint8_t num) {
    char digits[3] = { (char)('0' + (num / 10)), (char)('0' + (num % 10)), '\0' };
    add_text(line, (num >= 10) ? digits : &digits[1]);
}

static void add_pin(line_t *line, const board_pin_t *pin) {
    add_text(line, pin->name);
    add_text(line, " (");
    if (pin->pin != HEADER_PIN) {
        add_text(line, "pin ");
        add_num(line, pin->pin);
        add_text(line, "/");
    }
    add_text(line, "GPIO ");
    add_num(line, pin->gpios[0]);
    if (pin->gpios[1] != NO_GPIO) {
        add_text(line, "+");
        add_num(line, pin->gpios[1]);
    }
    add_text(line, ")");
}

static void log_line(line_t *line) {
    add_text(line, "\r\n");
    log_write(ORA_LOG_CHANNEL_0, line->text, line->len);
}

static void log_text(const char *text) {
    line_t line;
    line.len = 0;
    add_text(&line, text);
    log_line(&line);
}

static void log_pin(const board_pin_t *pin, const char *text) {
    line_t line;
    line.len = 0;
    add_pin(&line, pin);
    add_text(&line, text);
    log_line(&line);
}

static void log_short(const board_pin_t *a, const board_pin_t *b) {
    line_t line;
    line.len = 0;
    add_pin(&line, a);
    add_text(&line, " and ");
    add_pin(&line, b);
    add_text(&line, " are shorted together");
    log_line(&line);
}

static uint8_t pin_is(const board_pin_t *pin, uint8_t level) {
    for (uint32_t i = 0; (i < 2) && (pin->gpios[i] != NO_GPIO); i++) {
        ora_gpio_info_t info = { .size = sizeof(info) };
        gpio_query(pin->gpios[i], &info);
        if (info.level != level) {
            return 0;
        }
    }
    return 1;
}

static void pin_set(const board_pin_t *pin, ora_gpio_state_t state) {
    for (uint32_t i = 0; (i < 2) && (pin->gpios[i] != NO_GPIO); i++) {
        gpio_set(pin->gpios[i], (uint8_t)state, ORA_GPIO_FLAG_FORCE);
    }
}

static void pull_pins(uint32_t pull) {
    for (uint32_t i = 0; i < board->num_pins; i++) {
        const uint8_t *gpios = board->pins[i].gpios;
        for (uint32_t j = 0; (j < 2) && (gpios[j] != NO_GPIO); j++) {
            PAD(gpios[j]) = (PAD(gpios[j]) & ~(PAD_PULL_DOWN | PAD_PULL_UP)) | pull;
        }
    }
    ora_delay_ms(SETTLE_MS);
}

// Leaves the pull-ups on, and is_down set for each pin externally pulled down.
static void check_pins(void) {
    const board_pin_t *pins = board->pins;
    uint8_t is_up[MAX_PINS];

    // The SWD pads have their own pull-ups. This disconnects SWD until One ROM
    // reboots.
    if (board->swd_shared) {
        SYSCFG_DBGFORCE |= DBGFORCE_ATTACH;
        PAD(SWCLK_PAD) = PAD_ISOLATE;
        PAD(SWDIO_PAD) = PAD_ISOLATE;
    }

    for (uint32_t i = 0; i < board->num_pins; i++) {
        pin_set(&pins[i], ORA_GPIO_STATE_INPUT);
    }

    pull_pins(PAD_PULL_DOWN);
    for (uint32_t i = 0; i < board->num_pins; i++) {
        is_up[i] = pin_is(&pins[i], 1);
        if (is_up[i]) {
            log_pin(&pins[i], " - pulled up");
        }
    }

    pull_pins(PAD_PULL_UP);
    for (uint32_t i = 0; i < board->num_pins; i++) {
        is_down[i] = pin_is(&pins[i], 0);
        if (is_down[i]) {
            log_pin(&pins[i], " - pulled down");
        }
    }

    // An externally pulled pin isn't driven, as it may be shorted to a supply.
    for (uint32_t i = 0; i < board->num_pins; i++) {
        if (is_up[i] || is_down[i]) {
            continue;
        }
        pin_set(&pins[i], ORA_GPIO_STATE_LOW);
        ora_delay_ms(SETTLE_MS);
        for (uint32_t j = i + 1; j < board->num_pins; j++) {
            if (!is_up[j] && !is_down[j] && pin_is(&pins[j], 0)) {
                log_short(&pins[i], &pins[j]);
            }
        }
        pin_set(&pins[i], ORA_GPIO_STATE_INPUT);
        ora_delay_ms(SETTLE_MS);
    }

    log_text("Pin check complete");
    log_text("---");
}

static const board_t *find_board(const char *name) {
    for (uint32_t i = 0; i < sizeof(BOARDS) / sizeof(BOARDS[0]); i++) {
        const char *a = BOARDS[i].name;
        const char *b = name;
        while ((*a != '\0') && (*a == *b)) {
            a++;
            b++;
        }
        if (*a == *b) {
            return &BOARDS[i];
        }
    }
    return NULL;
}

void pin_diagnostics_setup(
    ora_lookup_fn_t ora_lookup_fn,
    ora_plugin_type_t plugin_type,
    const ora_entry_args_t *entry_args
) {
    (void)plugin_type;
    (void)entry_args;

    ora_log_open_write_fn_t log_open_write = ora_lookup_fn(ORA_ID_LOG_OPEN_WRITE);
    ora_get_metadata_str_fn_t get_metadata_str = ora_lookup_fn(ORA_ID_GET_METADATA_STR);
    ora_set_standby_fn_t set_standby = ora_lookup_fn(ORA_ID_SET_STANDBY);
    log_write = ora_lookup_fn(ORA_ID_LOG_WRITE);
    gpio_set = ora_lookup_fn(ORA_ID_GPIO_SET);
    gpio_query = ora_lookup_fn(ORA_ID_GPIO_QUERY);

    if (log_open_write(ORA_LOG_CHANNEL_0, "pin-diagnostics") != ORA_RESULT_OK) {
        return;
    }
    log_text("One ROM Pin Diagnostics v" VERSION_STR);
    log_text("---");

    // Earlier steppings' pull-downs don't work reliably.
    uint8_t stepping = (uint8_t)(BOOTROM_VERSION_WORD >> 24);
    if ((stepping != 3) && (stepping != 4)) {
        log_text("WARNING: Unsupported RP2350 stepping - A3 or A4 required");
        log_text("---");
    }

    const char *hw_rev = NULL;
    get_metadata_str(ORA_METADATA_KEY_HW_REV, &hw_rev);
    const board_t *this_board = (hw_rev != NULL) ? find_board(hw_rev) : NULL;
    if (this_board == NULL) {
        line_t line;
        line.len = 0;
        add_text(&line, "Unsupported One ROM variant: ");
        add_text(&line, (hw_rev != NULL) ? hw_rev : "unknown");
        log_line(&line);
        return;
    }

    if (set_standby(1, 0) != ORA_RESULT_OK) {
        log_text("Failed to enter standby mode");
        return;
    }
    log_text("One ROM in standby mode");
    log_text("---");

    board = this_board;
    check_pins();

    log_text("User diagnostics mode");
    log_text("WARNING: DO NOT ground pins while One ROM is installed in a host.");
    log_text("WARNING: Doing so can damage the host and One ROM.");
    log_text("WARNING: Remove One ROM from the host before proceeding.");
    log_text("Connect each pin to GND - a log for that pin should appear");
}

void pin_diagnostics_loop(void) {
    if (board == NULL) {
        return;
    }

    ora_delay_ms(1);
    for (uint32_t i = 0; i < board->num_pins; i++) {
        uint8_t down = pin_is(&board->pins[i], 0);
        if (down == is_down[i]) {
            change_ms[i] = 0;
        } else if (++change_ms[i] >= DEBOUNCE_MS) {
            change_ms[i] = 0;
            is_down[i] = down;
            log_pin(&board->pins[i], down ? " pulled down" : " released");
        }
    }
}
