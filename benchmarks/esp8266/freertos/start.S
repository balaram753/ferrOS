/* Vectors, startup, and register frame. Same code as src/arch/lx106/boot.rs. */
    .section .vectors, "ax"
    .global _vector_base
    .balign 256
_vector_base:
    .org 0x10
    j _unexpected
    .org 0x20
    j _unexpected
    .org 0x30
    wsr a0, excsave1
    j _exception_entry
    .org 0x50
    wsr a0, excsave1
    j _exception_entry
    .org 0x70
    j _unexpected
    .org 0x80
    .section .text._start, "ax"
    .literal_position
    .balign 4
    .global _start
_start:
    movi a2, 0
    wsr a2, intenable
    movi a2, 0x2f
    wsr a2, ps
    rsync
    movi a2, _vector_base
    wsr a2, vecbase
    rsync
    movi a1, _main_stack_top
    movi a2, _sbss
    movi a3, _ebss
    movi a4, 0
1:  bgeu a2, a3, 2f
    s32i a4, a2, 0
    addi a2, a2, 4
    j 1b
2:  movi a0, main
    callx0 a0
    .balign 4
_unexpected:
    movi a1, _isr_stack_top
    movi a2, 0
    movi a3, 99
    movi a0, bench_fault
    callx0 a0
    .balign 4
_exception_entry:
    addi a1, a1, -80
    rsr a0, excsave1
    s32i a0, a1, 0
    s32i a2, a1, 16
    s32i a3, a1, 20
    s32i a4, a1, 24
    s32i a5, a1, 28
    s32i a6, a1, 32
    s32i a7, a1, 36
    s32i a8, a1, 40
    s32i a9, a1, 44
    s32i a10, a1, 48
    s32i a11, a1, 52
    s32i a12, a1, 56
    s32i a13, a1, 60
    s32i a14, a1, 64
    s32i a15, a1, 68
    rsr a4, ps
    s32i a4, a1, 4
    rsr a4, epc1
    s32i a4, a1, 8
    rsr a4, sar
    s32i a4, a1, 12
    mov a2, a1
    rsr a3, exccause
    movi a1, _isr_stack_top
    movi a4, 0x21
    wsr a4, ps
    rsync
    movi a0, port_exception
    callx0 a0
    .global _restore_frame
_restore_frame:
    mov a1, a2
    l32i a4, a1, 4
    wsr a4, ps
    rsync
    l32i a4, a1, 8
    wsr a4, epc1
    l32i a4, a1, 12
    wsr a4, sar
    l32i a0, a1, 0
    l32i a2, a1, 16
    l32i a3, a1, 20
    l32i a4, a1, 24
    l32i a5, a1, 28
    l32i a6, a1, 32
    l32i a7, a1, 36
    l32i a8, a1, 40
    l32i a9, a1, 44
    l32i a10, a1, 48
    l32i a11, a1, 52
    l32i a12, a1, 56
    l32i a13, a1, 60
    l32i a14, a1, 64
    l32i a15, a1, 68
    addi a1, a1, 80
    rsync
    rfe
