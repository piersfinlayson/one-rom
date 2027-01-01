/* 
 * Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
 *
 * MIT License
 */

/*
 * One ROM plugin linker script
 *
 * Links a plugin binary as a flat, position-dependent image at the start of
 * its plugin region.  The build system selects the region via
 * --defsym PLUGIN_TYPE=<type>.
 *
 * The plugin source code must define the plugin header in one of these ways:
 * - with ORA_SYSTEM_PLUGIN() or ORA_USER_PLUGIN() from ora/plugin.h
 * - as an ora_plugin_header_t in the .plugin_header section
 */

INCLUDE onerom_linker_constants_generated.ld

SYSTEM_PLUGIN_TYPE = 0;
USER_PLUGIN_TYPE = 1;

SYSTEM_PLUGIN_BASE = ORA_FLASH_CS0_BASE_ADDR + ORA_SYSTEM_PLUGIN_OFFSET;
USER_PLUGIN_BASE = ORA_FLASH_CS0_BASE_ADDR + ORA_USER_PLUGIN_OFFSET;

TOP_OF_SRAM = 0x20082000;

/* Stack is at the top of the plugin's RAM */
SYSTEM_PLUGIN_DATA_BASE = ORA_SYSTEM_PLUGIN_RAM_BASE_ADDR;
SYSTEM_PLUGIN_STACK_TOP = SYSTEM_PLUGIN_DATA_BASE + ORA_SYSTEM_PLUGIN_RAM_SIZE;
SYSTEM_PLUGIN_DATA_LIMIT = SYSTEM_PLUGIN_STACK_TOP - ORA_SYSTEM_PLUGIN_STACK_SIZE;
USER_PLUGIN_DATA_BASE = ORA_USER_PLUGIN_RAM_BASE_ADDR;
USER_PLUGIN_STACK_TOP = USER_PLUGIN_DATA_BASE + ORA_USER_PLUGIN_RAM_SIZE;
USER_PLUGIN_DATA_LIMIT = USER_PLUGIN_STACK_TOP - ORA_USER_PLUGIN_STACK_SIZE;

ASSERT(DEFINED(PLUGIN_TYPE) && (PLUGIN_TYPE == SYSTEM_PLUGIN_TYPE || PLUGIN_TYPE == USER_PLUGIN_TYPE),
    "ERROR: PLUGIN_TYPE must be defined as 0 (system) or 1 (user)")

PLUGIN_BASE = (PLUGIN_TYPE == SYSTEM_PLUGIN_TYPE) ? SYSTEM_PLUGIN_BASE : USER_PLUGIN_BASE;
DATA_BASE = (PLUGIN_TYPE == SYSTEM_PLUGIN_TYPE) ? SYSTEM_PLUGIN_DATA_BASE : USER_PLUGIN_DATA_BASE;
DATA_LIMIT = (PLUGIN_TYPE == SYSTEM_PLUGIN_TYPE) ? SYSTEM_PLUGIN_DATA_LIMIT : USER_PLUGIN_DATA_LIMIT;
STACK_TOP = (PLUGIN_TYPE == SYSTEM_PLUGIN_TYPE) ? SYSTEM_PLUGIN_STACK_TOP : USER_PLUGIN_STACK_TOP;

SECTIONS
{
    . = PLUGIN_BASE;

    .plugin_header : {
        KEEP(*(.plugin_header))
        . = ALIGN(4);
    }

    ASSERT(SIZEOF(.plugin_header) > 0, "ERROR: .plugin_header section is empty")

    .text : {
        *(.text*)
        *(.rodata*)
        . = ALIGN(4);
        __text_end = .;
    }

    .ramfunc DATA_BASE : AT(__text_end) {
        __ramfunc_start = .;
        *(.ramfunc*)
        . = ALIGN(4);
        __ramfunc_end = .;
    }
    __ramfunc_load = LOADADDR(.ramfunc);

    .data (__ramfunc_start + SIZEOF(.ramfunc)) : AT(__text_end + SIZEOF(.ramfunc)) {
        __data_start = .;
        *(.data*)
        . = ALIGN(4);
        __data_end = .;
    }
    __data_load = LOADADDR(.data);

    .bss (NOLOAD) : {
        __bss_start = .;
        /* Sorted by alignment, largest first, so padding isn't inserted    */
        /* before a buffer aligned to its own size, for example a ring      */
        /* buffer.                                                          */
        *(SORT_BY_ALIGNMENT(.bss*))
        . = ALIGN(4);
        __bss_end = .;
    }
    ASSERT(. <= DATA_LIMIT, "ERROR: .ramfunc + .data + .bss exceed DATA_LIMIT")

    /DISCARD/ : {
        *(.ARM.exidx*)
        *(.ARM.extab*)
    }
}