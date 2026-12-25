/* ESP8266 image that runs entirely from RAM. The boot ROM loads .text and .data. */
MEMORY
{
    /* The 16 KiB after this belong to the flash cache, so they are not used.
       Emulator tests may pass -Wl,--defsym=__iram_size=0x10000. */
    IRAM (rx)  : ORIGIN = 0x40100000, LENGTH = DEFINED(__iram_size) ? __iram_size : 32K
    /* 80 KiB of user DRAM. The boot ROM uses the 16 KiB above it. */
    DRAM (rwx) : ORIGIN = 0x3FFE8000, LENGTH = 80K
}
ENTRY(_start)
SECTIONS
{
    .text : ALIGN(16)
    {
        KEEP(*(.vectors))
        *(.literal .literal.* .text._start.literal)
        . = ALIGN(4);
        *(.text .text.*)
        . = ALIGN(4);
    } > IRAM

    /* Constants go in DRAM: IRAM only allows 32-bit loads. */
    .data : ALIGN(16)
    {
        *(.data .data.*)
        *(.rodata .rodata.*)
        . = ALIGN(4);
    } > DRAM

    .bss (NOLOAD) : ALIGN(16)
    {
        _sbss = .;
        *(.bss .bss.* COMMON)
        . = ALIGN(4);
        _ebss = .;
        . = ALIGN(16);
        . += 4K;
        _main_stack_top = .;
        . += 4K;
        _isr_stack_top = .;
    } > DRAM

    /DISCARD/ : { *(.eh_frame .eh_frame_hdr .xtensa.info .xt.prop .xt.prop.* .xt.lit .xt.lit.*) }
}
