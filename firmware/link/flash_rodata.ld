/* General read-only data */
.rodata :
{
    . = ALIGN(4);
    _rodata_start = .;
    *(.rodata);

        . = ALIGN(4);
    __yield_wait_for_resume_start = .;
    /* plugin.c copies this section from __yield_wait_for_resume_start to */
    /* __yield_wait_for_resume_end. Nothing else references it, so without */
    /* KEEP --gc-sections removes it. */
    KEEP(*(.yield_wait_for_resume));
    . = ALIGN(4);
    __yield_wait_for_resume_end = .;

    /* rp235x.c copies this section to the stack */
    __set_qmi_timing_start = .;
    KEEP(*(.set_qmi_timing));
    . = ALIGN(4);
    __set_qmi_timing_end = .;

    *(.rodata*);
    . = ALIGN(4);
    _rodata_end = .;
} >FLASH

/* 64 matches #define in plugin.c */
ASSERT((__yield_wait_for_resume_end - __yield_wait_for_resume_start) <= 64,
    "Error: yield_wait_for_resume exceeds YIELD_BUF_SIZE")

/* 96 matches #define in rp235x.c */
ASSERT((__set_qmi_timing_end - __set_qmi_timing_start) <= 96,
    "Error: set_qmi_timing exceeds SET_QMI_TIMING_BUF_SIZE")
