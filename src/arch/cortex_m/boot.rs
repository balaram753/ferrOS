//! Cortex-M3 vector table, Reset_Handler, and fault handlers.

use core::arch::naked_asm;

use crate::arch::exit_qemu;
use crate::println;

/// Vector entry for Reset (vector 1).
#[unsafe(link_section = ".vector_table.reset")]
#[unsafe(no_mangle)]
pub static RESET_VECTOR: unsafe extern "C" fn() -> ! = Reset_Handler;

unsafe extern "C" {
    fn SVCall_Handler();
    fn PendSV_Handler();
    fn SysTick_Handler();
}

/// Core Cortex-M3 exception vectors (vectors 2..=15).
#[unsafe(link_section = ".vector_table.exceptions")]
#[unsafe(no_mangle)]
pub static EXCEPTIONS: [Option<unsafe extern "C" fn()>; 14] = [
    Some(NMI_Handler),        // 2: NMI
    Some(HardFault_Handler),  // 3: HardFault
    Some(MemManage_Handler),  // 4: MemManage
    Some(BusFault_Handler),   // 5: BusFault
    Some(UsageFault_Handler), // 6: UsageFault
    None,                     // 7: Reserved
    None,                     // 8: Reserved
    None,                     // 9: Reserved
    None,                     // 10: Reserved
    Some(SVCall_Handler),     // 11: SVCall
    Some(DebugMon_Handler),   // 12: DebugMon
    None,                     // 13: Reserved
    Some(PendSV_Handler),     // 14: PendSV
    Some(SysTick_Handler),    // 15: SysTick
];

/// External device interrupts (vectors 16..63).
#[unsafe(link_section = ".vector_table.interrupts")]
#[unsafe(no_mangle)]
pub static INTERRUPTS: [unsafe extern "C" fn(); 48] = {
    let mut table: [unsafe extern "C" fn(); 48] = [Default_Handler; 48];
    table[0] = IRQ0_Handler;
    table[19] = TIMER0A_Handler;
    table
};

static IRQ0_CALLBACK: crate::kernel::crit::SyncCell<Option<fn()>> =
    crate::kernel::crit::SyncCell::new(None);
static TIMER0_CALLBACK: crate::kernel::crit::SyncCell<Option<fn()>> =
    crate::kernel::crit::SyncCell::new(None);

/// Register a callback for NVIC IRQ 0, set its priority to `0x80`, and enable it.
pub fn register_irq0(cb: fn()) {
    const NVIC_ISER0: *mut u32 = 0xE000_E100 as *mut u32;
    const NVIC_IPR0: *mut u32 = 0xE000_E400 as *mut u32;
    crate::kernel::crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe {
            *IRQ0_CALLBACK.get_mut(cs) = Some(cb);
        }
    });
    // SAFETY: `NVIC_IPR0` and `NVIC_ISER0` are standard Cortex-M3 NVIC registers.
    unsafe {
        let ipr0 = NVIC_IPR0.read_volatile() & !0xFF;
        NVIC_IPR0.write_volatile(ipr0 | 0x80);
        NVIC_ISER0.write_volatile(1 << 0);
    }
}

/// Software-pend NVIC IRQ 0 via `NVIC_ISPR0`.
pub fn pend_irq0() {
    const NVIC_ISPR0: *mut u32 = 0xE000_E200 as *mut u32;
    // SAFETY: Writing bit 0 of `NVIC_ISPR0` pends IRQ 0. `nomem` is omitted
    // so prior memory writes are visible before the ISR runs.
    unsafe {
        NVIC_ISPR0.write_volatile(1 << 0);
        core::arch::asm!("dsb", "isb", options(nostack));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn IRQ0_Handler() {
    let cb = crate::kernel::crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { *IRQ0_CALLBACK.get_mut(cs) }
    });
    if let Some(f) = cb {
        f();
    }
}

/// Initialize LM3S6965 `TIMER0A` (IRQ 19) for one-shot interrupts.
pub fn init_timer0(cb: fn()) {
    const SYSCTL_RCGC1: *mut u32 = 0x400F_E104 as *mut u32;
    const NVIC_ISER0: *mut u32 = 0xE000_E100 as *mut u32;
    const NVIC_IPR4: *mut u32 = 0xE000_E410 as *mut u32; // IRQs 16..19
    crate::kernel::crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe {
            *TIMER0_CALLBACK.get_mut(cs) = Some(cb);
        }
    });
    // SAFETY: Standard LM3S6965 SYSCTL_RCGC1 and NVIC registers.
    unsafe {
        let rcgc1 = SYSCTL_RCGC1.read_volatile();
        SYSCTL_RCGC1.write_volatile(rcgc1 | (1 << 16));
        let ipr4 = NVIC_IPR4.read_volatile() & !(0xFF << 24);
        NVIC_IPR4.write_volatile(ipr4 | (0x80 << 24)); // IRQ 19 prio 0x80
        NVIC_ISER0.write_volatile(1 << 19);
    }
}

/// Arm `TIMER0A` one-shot countdown for `cycles` ticks.
pub fn arm_timer0_oneshot(cycles: u32) {
    const TIMER0_BASE: usize = 0x4003_0000;
    const GPTMCFG: *mut u32 = TIMER0_BASE as *mut u32;
    const GPTMTAMR: *mut u32 = (TIMER0_BASE + 0x04) as *mut u32;
    const GPTMCTL: *mut u32 = (TIMER0_BASE + 0x0C) as *mut u32;
    const GPTMIMR: *mut u32 = (TIMER0_BASE + 0x18) as *mut u32;
    const GPTMICR: *mut u32 = (TIMER0_BASE + 0x24) as *mut u32;
    const GPTMTAILR: *mut u32 = (TIMER0_BASE + 0x28) as *mut u32;
    // SAFETY: Standard LM3S6965 Timer0 MMIO registers.
    unsafe {
        GPTMCTL.write_volatile(0);
        GPTMCFG.write_volatile(0x00); // 32-bit timer
        GPTMTAMR.write_volatile(0x01); // One-shot mode
        GPTMICR.write_volatile(0x01); // Clear timeout flag
        GPTMTAILR.write_volatile(cycles.max(1));
        GPTMIMR.write_volatile(0x01); // Enable timeout interrupt
        GPTMCTL.write_volatile(0x01); // Enable Timer0A
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn TIMER0A_Handler() {
    const GPTMICR: *mut u32 = (0x4003_0000 + 0x24) as *mut u32;
    // SAFETY: Clear Timer0A timeout interrupt flag.
    unsafe {
        GPTMICR.write_volatile(0x01);
    }
    let cb = crate::kernel::crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { *TIMER0_CALLBACK.get_mut(cs) }
    });
    if let Some(f) = cb {
        f();
    }
}

unsafe extern "C" {
    static mut _sdata: u32;
    static mut _edata: u32;
    static _sidata: u32;
    static mut _sbss: u32;
    static mut _ebss: u32;
}

/// System Handler Control and State Register (`SCB.SHCSR`).
#[allow(dead_code)]
const SCB_SHCSR: *mut u32 = 0xE000_ED24 as *mut u32;
/// Configuration and Control Register (`SCB.CCR`).
const SCB_CCR: *mut u32 = 0xE000_ED14 as *mut u32;
/// `STKALIGN` bit in `SCB.CCR` (8-byte stack alignment on exception entry).
const CCR_STKALIGN: u32 = 1 << 9;
/// Configurable Fault Status Register (`SCB.CFSR`).
const SCB_CFSR: *const u32 = 0xE000_ED28 as *const u32;
/// HardFault Status Register (`SCB.HFSR`).
const SCB_HFSR: *const u32 = 0xE000_ED2C as *const u32;
/// MemManage Fault Address Register (`SCB.MMFAR`).
const SCB_MMFAR: *const u32 = 0xE000_ED34 as *const u32;
/// BusFault Address Register (`SCB.BFAR`).
const SCB_BFAR: *const u32 = 0xE000_ED38 as *const u32;

/// Reset entry point: initializes `.data` and `.bss` and jumps to `ferros_main`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Reset_Handler() -> ! {
    // SAFETY: Linker symbols `_sidata`, `_sdata`, `_edata`, `_sbss`, `_ebss`
    // are 4-byte aligned and define non-overlapping Flash/RAM regions.
    // Single-core boot before any other Rust code runs.
    unsafe {
        let mut src = &raw const _sidata;
        let mut dst = &raw mut _sdata;
        let edata = &raw mut _edata;
        while dst < edata {
            dst.write_volatile(src.read_volatile());
            src = src.add(1);
            dst = dst.add(1);
        }

        let mut bss = &raw mut _sbss;
        let ebss = &raw mut _ebss;

        #[cfg(feature = "test-bss-poison")]
        {
            let mut poison = bss;
            while poison < ebss {
                poison.write_volatile(0xA5A5_A5A5);
                poison = poison.add(1);
            }
        }

        while bss < ebss {
            bss.write_volatile(0);
            bss = bss.add(1);
        }

        // Mask interrupts until `start_first_task()` clears PRIMASK right before SVC,
        // guaranteeing PendSV cannot run before PSP is valid.
        // `nomem` is omitted so `.data`/`.bss` init cannot be reordered past it.
        core::arch::asm!("cpsid i", options(nostack));

        // Explicitly set CCR.STKALIGN (bit 9) for 8-byte exception stack alignment.
        let ccr = SCB_CCR.read_volatile();
        SCB_CCR.write_volatile(ccr | CCR_STKALIGN);
    }

    unsafe extern "C" {
        fn ferros_main() -> !;
    }
    // SAFETY: `.data` and `.bss` are initialized; `ferros_main` is defined in
    // the binary crate.
    unsafe { ferros_main() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn NMI_Handler() {
    println!("\n[NMI] Non-Maskable Interrupt");
    exit_qemu(false);
}

/// HardFault trampoline: saves faulting SP and EXC_RETURN, resets MSP to
/// `_stack_top` and disables MPU before calling `hardfault_dump` so reporting
/// works even after an MSP stack overflow.
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HardFault_Handler() {
    naked_asm!(
        "tst lr, #4",
        "ite eq",
        "mrseq r0, msp",
        "mrsne r0, psp",
        "mov r1, lr",
        "ldr r2, =_stack_top",
        "msr msp, r2",
        "ldr r2, =0xE000ED94",
        "movs r3, #0",
        "str r3, [r2]",
        "dsb",
        "isb",
        "b {dump}",
        dump = sym hardfault_dump,
    );
}

/// MemManage trampoline: uses the same safe MSP-reset + MPU-disable path.
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MemManage_Handler() {
    naked_asm!(
        "tst lr, #4",
        "ite eq",
        "mrseq r0, msp",
        "mrsne r0, psp",
        "mov r1, lr",
        "ldr r2, =_stack_top",
        "msr msp, r2",
        "ldr r2, =0xE000ED94",
        "movs r3, #0",
        "str r3, [r2]",
        "dsb",
        "isb",
        "b {dump}",
        dump = sym hardfault_dump,
    );
}

#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BusFault_Handler() {
    naked_asm!(
        "tst lr, #4",
        "ite eq",
        "mrseq r0, msp",
        "mrsne r0, psp",
        "mov r1, lr",
        "ldr r2, =_stack_top",
        "msr msp, r2",
        "ldr r2, =0xE000ED94",
        "movs r3, #0",
        "str r3, [r2]",
        "dsb",
        "isb",
        "b {dump}",
        dump = sym hardfault_dump,
    );
}

#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UsageFault_Handler() {
    naked_asm!(
        "tst lr, #4",
        "ite eq",
        "mrseq r0, msp",
        "mrsne r0, psp",
        "mov r1, lr",
        "ldr r2, =_stack_top",
        "msr msp, r2",
        "ldr r2, =0xE000ED94",
        "movs r3, #0",
        "str r3, [r2]",
        "dsb",
        "isb",
        "b {dump}",
        dump = sym hardfault_dump,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DebugMon_Handler() {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Default_Handler() {
    println!("\n[IRQ] Unhandled interrupt");
    exit_qemu(false);
}

/// Decode SCB fault status registers and dump the hardware-stacked frame.
///
/// Checks `CFSR.MMFSR.MSTKERR` before dereferencing `frame`, because a stack
/// overflow into the MPU guard prevents hardware from pushing a valid frame.
extern "C" fn hardfault_dump(frame: *const u32, exc_return: u32) -> ! {
    // Mask interrupts so SysTick/PendSV cannot preempt while dumping fault state.
    let _ = crate::arch::irq_save_disable();

    // SAFETY: `SCB_CFSR`, `SCB_HFSR`, `SCB_MMFAR`, `SCB_BFAR` are standard
    // Cortex-M3 System Control Block registers.
    let (cfsr, hfsr, mmfar, bfar) = unsafe {
        (
            SCB_CFSR.read_volatile(),
            SCB_HFSR.read_volatile(),
            SCB_MMFAR.read_volatile(),
            SCB_BFAR.read_volatile(),
        )
    };

    let mmfsr = (cfsr & 0xFF) as u8;
    let bfsr = ((cfsr >> 8) & 0xFF) as u8;
    let ufsr = ((cfsr >> 16) & 0xFFFF) as u16;
    let mmfar_valid = (mmfsr & (1 << 7)) != 0;
    let mstkerr = (mmfsr & (1 << 4)) != 0;
    let stacking_failed = mstkerr || ((bfsr & (1 << 4)) != 0);
    let sp_addr = frame as usize;
    let sp_in_ram = sp_addr >= 0x2000_0000 && sp_addr + 32 <= 0x2001_0000;
    let from_psp = (exc_return & 4) != 0;

    // Detect task or MSP stack overflow before printing the full fault dump.
    if let Some((task_id, g_start, g_end, s_top)) = crate::kernel::sched::current_task_stack_info() {
        let hit_task_guard = mmfar_valid && (mmfar as usize) >= g_start && (mmfar as usize) < g_end;
        let psp_overflow = from_psp && (mstkerr || sp_addr < g_end);
        if hit_task_guard || psp_overflow {
            println!("\nSTACK OVERFLOW: task {}", task_id);
            println!(
                "  stack range: [{:#010x}..{:#010x}] (guard [{:#010x}..{:#010x}])",
                g_end, s_top, g_start, g_end
            );
            if mmfar_valid {
                println!("  SP: {:#010x}  MMFAR: {:#010x}", sp_addr, mmfar);
            } else {
                println!("  SP: {:#010x}  MMFAR: N/A", sp_addr);
            }
            if !stacking_failed && sp_in_ram && sp_addr >= g_end {
                // SAFETY: `MSTKERR` is clear and `frame` is inside valid SRAM.
                let pc = unsafe { frame.add(6).read_volatile() };
                println!("  PC: {:#010x}", pc);
            } else {
                println!("  PC: unavailable (MSTKERR)");
            }
        }
    } else {
        let (msp_guard, msp_bottom, msp_top) = crate::arch::msp_bounds();
        let hit_msp_guard = mmfar_valid && (mmfar as usize) >= msp_guard && (mmfar as usize) < msp_bottom;
        let msp_overflow = !from_psp && ((mstkerr && sp_addr <= msp_bottom + 32) || sp_addr < msp_bottom);
        if hit_msp_guard || msp_overflow {
            println!("\nSTACK OVERFLOW: MSP");
            println!(
                "  stack range: [{:#010x}..{:#010x}] (guard [{:#010x}..{:#010x}])",
                msp_bottom, msp_top, msp_guard, msp_bottom
            );
            if mmfar_valid {
                println!("  SP: {:#010x}  MMFAR: {:#010x}", sp_addr, mmfar);
            } else {
                println!("  SP: {:#010x}  MMFAR: N/A", sp_addr);
            }
        }
    }
    if crate::kernel::sched::is_started() && !from_psp {
        let (msp_guard, msp_bottom, msp_top) = crate::arch::msp_bounds();
        let hit_msp_guard = mmfar_valid && (mmfar as usize) >= msp_guard && (mmfar as usize) < msp_bottom;
        let msp_overflow = (mstkerr && sp_addr <= msp_bottom + 32) || sp_addr < msp_bottom;
        if hit_msp_guard || msp_overflow {
            println!("\nSTACK OVERFLOW: MSP");
            println!(
                "  stack range: [{:#010x}..{:#010x}] (guard [{:#010x}..{:#010x}])",
                msp_bottom, msp_top, msp_guard, msp_bottom
            );
        }
    }

    println!("\n================ FAULT DUMP ================");
    println!("EXC_RETURN: {:#010x}  SP: {:#010x}", exc_return, frame as u32);
    println!(
        "CFSR: {:#010x} (MMFSR={:#04x} BFSR={:#04x} UFSR={:#06x})",
        cfsr, mmfsr, bfsr, ufsr
    );
    println!("HFSR: {:#010x}", hfsr);

    if (hfsr & (1 << 30)) != 0 {
        println!("  -> FORCED: configurable fault escalated to HardFault");
    }
    if (mmfsr & (1 << 0)) != 0 {
        println!("  -> IACCVIOL: instruction access violation");
    }
    if (mmfsr & (1 << 1)) != 0 {
        println!("  -> DACCVIOL: data access violation (MPU guard / invalid addr)");
    }
    if (mmfsr & (1 << 3)) != 0 {
        println!("  -> MUNSTKERR: MemManage fault on unstacking");
    }
    if (mmfsr & (1 << 4)) != 0 {
        println!("  -> MSTKERR: MemManage fault on stacking (likely stack overflow)");
    }
    if (mmfsr & (1 << 7)) != 0 {
        println!("  -> MMFAR (valid): {:#010x}", mmfar);
    }
    if (bfsr & (1 << 7)) != 0 {
        println!("  -> BFAR  (valid): {:#010x}", bfar);
    }
    if (ufsr & (1 << 0)) != 0 {
        println!("  -> UNDEFINSTR: undefined instruction");
    }
    if (ufsr & (1 << 8)) != 0 {
        println!("  -> UNALIGNED: unaligned memory access");
    }
    if (ufsr & (1 << 9)) != 0 {
        println!("  -> DIVBYZERO: divide by zero");
    }

    // Only read the stacked frame if hardware stacking succeeded (MSTKERR == 0
    // and STKERR == 0) and SP is within LM3S6965 SRAM.

    if stacking_failed || !sp_in_ram {
        println!("Stacked frame unavailable (stacking failed or SP outside RAM).");
    } else {
        // SAFETY: `MSTKERR` and `STKERR` are clear and `frame..frame+8` lies
        // inside valid SRAM, so the Cortex-M3 exception frame is intact.
        let (r0, r1, r2, r3, r12, lr, pc, xpsr) = unsafe {
            (
                frame.add(0).read_volatile(),
                frame.add(1).read_volatile(),
                frame.add(2).read_volatile(),
                frame.add(3).read_volatile(),
                frame.add(4).read_volatile(),
                frame.add(5).read_volatile(),
                frame.add(6).read_volatile(),
                frame.add(7).read_volatile(),
            )
        };
        println!("Stacked registers:");
        println!("  r0  = {:#010x}   r1  = {:#010x}", r0, r1);
        println!("  r2  = {:#010x}   r3  = {:#010x}", r2, r3);
        println!("  r12 = {:#010x}   lr  = {:#010x}", r12, lr);
        println!("  pc  = {:#010x}   xpsr= {:#010x}", pc, xpsr);
    }
    println!("============================================");

    exit_qemu(false);
}
