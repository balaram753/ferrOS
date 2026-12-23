/* Linker script for TI LM3S6965EVB (ARM Cortex-M3) */
/* 256 KiB Flash at 0x00000000, 64 KiB SRAM at 0x20000000 */

MEMORY
{
    FLASH (rx)  : ORIGIN = 0x00000000, LENGTH = 256K
    RAM   (rwx) : ORIGIN = 0x20000000, LENGTH = 64K
}

ENTRY(Reset_Handler)

_stack_top = ORIGIN(RAM) + LENGTH(RAM);
_msp_stack_size = 4K;
_msp_stack_bottom = _stack_top - _msp_stack_size;
_msp_guard_start = _msp_stack_bottom - 32;

SECTIONS
{
    .vector_table ORIGIN(FLASH) :
    {
        /* Initial MSP value */
        LONG(_stack_top);
        /* Reset vector */
        KEEP(*(.vector_table.reset));
        /* Core Cortex-M3 exceptions (vectors 2..15) */
        KEEP(*(.vector_table.exceptions));
        /* External device interrupts (vectors 16..) */
        KEEP(*(.vector_table.interrupts));
    } > FLASH

    .text :
    {
        . = ALIGN(4);
        *(.text .text.*)
        . = ALIGN(4);
    } > FLASH

    .rodata :
    {
        . = ALIGN(4);
        *(.rodata .rodata.*)
        . = ALIGN(4);
    } > FLASH

    /* Load address of .data in Flash */
    _sidata = LOADADDR(.data);

    .data :
    {
        . = ALIGN(4);
        _sdata = .;
        *(.data .data.*)
        . = ALIGN(4);
        _edata = .;
    } > RAM AT > FLASH

    .bss (NOLOAD) :
    {
        . = ALIGN(4);
        _sbss = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4);
        _ebss = .;
    } > RAM

    ASSERT(_ebss <= _msp_guard_start, "ERROR: .bss reaches MSP MPU guard region")

    /DISCARD/ :
    {
        *(.ARM.exidx*)
        *(.ARM.extab*)
    }
}
