// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

// One ROM user plugin to find shorted and badly soldered pins

#include "plugin.h"

#define VERSION_MAJOR  0
#define VERSION_MINOR  2
#define VERSION_PATCH  1

#define STR(x)       #x
#define XSTR(x)      STR(x)
#define VERSION_STR  XSTR(VERSION_MAJOR) "." XSTR(VERSION_MINOR) "." XSTR(VERSION_PATCH)

ORA_USER_PLUGIN(
    pin_diagnostics_setup,
    pin_diagnostics_loop,
    VERSION_MAJOR, VERSION_MINOR, VERSION_PATCH, 0,
    0, 9, 0     // Minimum One ROM firmware version required
);

#define NO_GPIO     0xFFu
#define NO_INDEX    0xFFu
#define HEADER_PIN  0u

typedef struct {
    char    name[8];
    uint8_t pin;        // Socket pin number or HEADER_PIN
    uint8_t gpios[2];   // NO_GPIO where the pin has fewer than two GPIOs
} board_pin_t;

// One header pin, drawn as a box
typedef struct {
    char    label[8];
    uint8_t row;        // 1 is the top row
    uint8_t col;        // 1 is the left-most column
    uint8_t pin;        // Index into the board's pins, or NO_INDEX
} header_cell_t;

typedef struct {
    const char          *name;
    const board_pin_t   *pins;          // Socket pins in order, then header pins
    uint8_t              num_pins;
    uint8_t              chip_pins;
    uint8_t              name_width;    // Longest name on the socket's left side
    const header_cell_t *header;        // NULL where the header layout is unknown
    uint8_t              num_cells;
    uint8_t              header_cols;
    uint8_t              swd_shared;    // SEL_C and SEL_D are also SWCLK and SWDIO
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

// A pin's state, as a combination of these
#define PIN_DOWN    (1u << 0)
#define PIN_TESTED  (1u << 1)
#define PIN_FAULT   (1u << 2)   // Shorted, or pulled up or down, at boot

#define INDENT       2u
#define LABEL_WIDTH  7u         // Longest header label, BOOTSEL

static ora_log_write_fn_t  log_write;
static ora_gpio_set_fn_t   gpio_set;
static ora_gpio_query_fn_t gpio_query;

static const board_t *board;
static uint8_t state[MAX_PINS];
static uint8_t change_ms[MAX_PINS];
static uint8_t recent = NO_INDEX;   // The pin that changed most recently
static uint8_t redraw;              // A pin has changed since drawing started
static uint8_t drawing;             // A picture is partly written
static uint8_t lines_written;       // Lines written of that picture
static uint8_t picture_lines;       // Lines in the last picture

// A log line, written whole because a log write that doesn't fit is dropped
typedef struct {
    char     text[200];
    uint32_t len;
} line_t;

// volatile stops the compiler turning this into a call to strlen, which plugins
// don't have
static uint32_t text_len(const char *text) {
    const volatile char *chars = text;
    uint32_t len = 0;
    while (chars[len] != '\0') {
        len++;
    }
    return len;
}

static void add_text(line_t *line, const char *text) {
    while ((*text != '\0') && (line->len < sizeof(line->text))) {
        line->text[line->len++] = *text++;
    }
}

static void add_spaces(line_t *line, uint32_t count) {
    while (count-- > 0) {
        add_text(line, " ");
    }
}

static void num_text(char *text, uint8_t num) {
    if (num >= 10) {
        *text++ = (char)('0' + (num / 10));
    }
    *text++ = (char)('0' + (num % 10));
    *text = '\0';
}

static void add_num(line_t *line, uint8_t num) {
    char text[3];
    num_text(text, num);
    add_text(line, text);
}

// Inverted while pulled low, red for a problem found at boot, green once tested
static void add_styled(line_t *line, const char *text, uint8_t flags) {
    if (flags != 0) {
        add_text(line, "\033[");
        if (flags & PIN_DOWN) {
            add_text(line, "7;");
        }
        if (flags & PIN_FAULT) {
            add_text(line, "31m");
        } else if (flags & PIN_TESTED) {
            add_text(line, "32m");
        } else {
            add_text(line, "39m");
        }
    }
    add_text(line, text);
    if (flags != 0) {
        add_text(line, "\033[m");
    }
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

// Returns 0 if the log buffer is full
static uint8_t write_line(const line_t *line) {
    return log_write(ORA_LOG_CHANNEL_0, line->text, line->len) != ORA_RESULT_LOG_FULL;
}

// Waits while the log buffer is full
static void log_line(line_t *line) {
    add_text(line, "\r\n");
    while (!write_line(line)) {
        ora_delay_ms(1);
    }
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

typedef struct {
    line_t   line;
    uint32_t lines;
} picture_t;

// Writes the line if all lines before it have been written
static void end_line(picture_t *pic) {
    // Clears whatever a longer line left behind
    add_text(&pic->line, "\033[K\r\n");
    if ((pic->lines == lines_written) && write_line(&pic->line)) {
        lines_written++;
    }
    pic->lines++;
    pic->line.len = 0;
}

static void draw_socket(picture_t *pic) {
    line_t *line = &pic->line;
    const uint32_t edge = INDENT + board->name_width + 3u;

    add_spaces(line, edge);
    add_text(line, "┌──────────┐");
    end_line(pic);

    for (uint32_t i = 0; i < (board->chip_pins / 2u); i++) {
        const uint32_t r = board->chip_pins - 1u - i;
        const board_pin_t *left = &board->pins[i];
        const board_pin_t *right = &board->pins[r];
        char left_num[3];
        char right_num[3];
        num_text(left_num, left->pin);
        num_text(right_num, right->pin);

        add_spaces(line, INDENT + board->name_width - text_len(left->name));
        add_styled(line, left->name, state[i]);
        add_text(line, " ──┤ ");
        add_styled(line, left_num, state[i]);
        add_spaces(line, 8u - text_len(left_num) - text_len(right_num));
        add_styled(line, right_num, state[r]);
        add_text(line, " ├── ");
        add_styled(line, right->name, state[r]);
        end_line(pic);
    }

    add_spaces(line, edge);
    add_text(line, "└──────────┘");
    end_line(pic);
}

static const header_cell_t *cell_at(uint32_t row, uint32_t col) {
    for (uint32_t i = 0; i < board->num_cells; i++) {
        if ((board->header[i].row == row) && (board->header[i].col == col)) {
            return &board->header[i];
        }
    }
    return NULL;
}

// The border between two header rows, where 0 is no row
static void draw_border(picture_t *pic, uint32_t above, uint32_t below) {
    line_t *line = &pic->line;
    add_spaces(line, INDENT);
    for (uint32_t col = 1; col <= board->header_cols; col++) {
        const uint32_t a = (cell_at(above, col) != NULL);
        const uint32_t b = (cell_at(below, col) != NULL);
        if (col > 1) {
            add_text(line, " ");
        }
        if (a && b) {
            add_text(line, "├─────────┤");
        } else if (a) {
            add_text(line, "└─────────┘");
        } else if (b) {
            add_text(line, "┌─────────┐");
        } else {
            add_spaces(line, LABEL_WIDTH + 4u);
        }
    }
    end_line(pic);
}

static void draw_cells(picture_t *pic, uint32_t row) {
    line_t *line = &pic->line;
    add_spaces(line, INDENT);
    for (uint32_t col = 1; col <= board->header_cols; col++) {
        const header_cell_t *cell = cell_at(row, col);
        if (col > 1) {
            add_text(line, " ");
        }
        if (cell == NULL) {
            add_spaces(line, LABEL_WIDTH + 4u);
            continue;
        }
        add_text(line, "│ ");
        add_styled(line, cell->label, (cell->pin != NO_INDEX) ? state[cell->pin] : 0u);
        add_spaces(line, LABEL_WIDTH - text_len(cell->label));
        add_text(line, " │");
    }
    end_line(pic);
}

static void draw_header(picture_t *pic) {
    draw_border(pic, 0, 1);
    draw_cells(pic, 1);
    draw_border(pic, 1, 2);
    draw_cells(pic, 2);
    draw_border(pic, 2, 0);

    // The third row, of X or address pins, sits apart from the other two
    for (uint32_t col = 1; col <= board->header_cols; col++) {
        if (cell_at(3, col) != NULL) {
            draw_border(pic, 0, 3);
            draw_cells(pic, 3);
            draw_border(pic, 3, 0);
            break;
        }
    }
}

// Draws the picture over the last one.  If the log buffer fills the next call
// continues from where this one stopped.
static void draw_picture(void) {
    picture_t pic;
    pic.line.len = 0;
    pic.lines = 0;

    if (picture_lines != 0) {
        // Moves the cursor to the top of the last picture
        add_text(&pic.line, "\033[");
        add_num(&pic.line, picture_lines);
        add_text(&pic.line, "A");
    }
    end_line(&pic);
    draw_socket(&pic);
    if (board->header != NULL) {
        end_line(&pic);
        draw_header(&pic);
    }
    end_line(&pic);

    add_spaces(&pic.line, INDENT);
    add_styled(&pic.line, "Green", PIN_TESTED);
    add_text(&pic.line, " - tested   ");
    add_styled(&pic.line, "Inverted", PIN_DOWN);
    add_text(&pic.line, " - low   ");
    add_styled(&pic.line, "Red", PIN_FAULT);
    add_text(&pic.line, " - fault at boot");
    end_line(&pic);

    add_spaces(&pic.line, INDENT);
    add_text(&pic.line, "Most recent: ");
    if (recent == NO_INDEX) {
        add_text(&pic.line, "none");
    } else {
        add_pin(&pic.line, &board->pins[recent]);
        add_text(&pic.line, (state[recent] & PIN_DOWN) ? " pulled down" : " released");
    }
    end_line(&pic);

    if (lines_written == pic.lines) {
        picture_lines = lines_written;
        lines_written = 0;
        drawing = 0;
    }
}

static uint8_t has_gpio(const board_pin_t *pin) {
    return pin->gpios[0] != NO_GPIO;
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

// Leaves the pull-ups on, and each pin externally pulled down marked PIN_DOWN
static void check_pins(void) {
    const board_pin_t *pins = board->pins;
    uint8_t is_up[MAX_PINS];
    uint8_t is_shorted[MAX_PINS];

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
        is_up[i] = has_gpio(&pins[i]) && pin_is(&pins[i], 1);
        if (is_up[i]) {
            state[i] |= PIN_FAULT;
            log_pin(&pins[i], " - pulled up");
        }
    }

    pull_pins(PAD_PULL_UP);
    for (uint32_t i = 0; i < board->num_pins; i++) {
        if (has_gpio(&pins[i]) && pin_is(&pins[i], 0)) {
            state[i] |= PIN_DOWN | PIN_FAULT;
            log_pin(&pins[i], " - pulled down");
        }
    }

    // An externally pulled pin isn't driven, as it may be shorted to a supply.
    for (uint32_t i = 0; i < board->num_pins; i++) {
        if (!has_gpio(&pins[i]) || is_up[i] || (state[i] & PIN_DOWN)) {
            continue;
        }
        pin_set(&pins[i], ORA_GPIO_STATE_LOW);
        ora_delay_ms(SETTLE_MS);
        for (uint32_t j = i + 1; j < board->num_pins; j++) {
            is_shorted[j] = has_gpio(&pins[j]) && !is_up[j]
                && !(state[j] & PIN_DOWN) && pin_is(&pins[j], 0);
        }
        pin_set(&pins[i], ORA_GPIO_STATE_INPUT);
        ora_delay_ms(SETTLE_MS);

        // log_short() can wait, so the pin isn't driven here
        for (uint32_t j = i + 1; j < board->num_pins; j++) {
            if (is_shorted[j]) {
                state[i] |= PIN_FAULT;
                state[j] |= PIN_FAULT;
                log_short(&pins[i], &pins[j]);
            }
        }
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
    log_text("Connect each pin to GND in turn");
    redraw = 1;
}

void pin_diagnostics_loop(void) {
    if (board == NULL) {
        return;
    }

    ora_delay_ms(1);
    for (uint32_t i = 0; i < board->num_pins; i++) {
        const board_pin_t *pin = &board->pins[i];
        if (!has_gpio(pin)) {
            continue;
        }
        const uint8_t down = pin_is(pin, 0);
        if (down == ((state[i] & PIN_DOWN) != 0)) {
            change_ms[i] = 0;
        } else if (++change_ms[i] >= DEBOUNCE_MS) {
            change_ms[i] = 0;
            state[i] ^= PIN_DOWN;
            if (down) {
                state[i] |= PIN_TESTED;
            }
            recent = (uint8_t)i;
            redraw = 1;
        }
    }

    if (redraw && !drawing) {
        redraw = 0;
        drawing = 1;
    }
    if (drawing) {
        draw_picture();
    }
}
