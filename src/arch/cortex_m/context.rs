//! Cortex-M3 context switch, SVC first-task launch, PendSV, and SysTick.

use core::arch::naked_asm;

use crate::config;
use crate::kernel::crit::{self, SyncCell};

/// Interrupt Control and State Register (`SCB.ICSR`).
const SCB_ICSR: *mut u32 = 0xE000_ED04 as *mut u32;
/// `PENDSVSET` bit in `SCB.ICSR`.
const ICSR_PENDSVSET: u32 = 1 << 28;

/// System Handler Priority Register 2 (`SCB.SHPR2`: SVCall at bits [31:24]).
const SCB_SHPR2: *mut u32 = 0xE000_ED1C as *mut u32;
/// System Handler Priority Register 3 (`SCB.SHPR3`: PendSV [23:16], SysTick [31:24]).
const SCB_SHPR3: *mut u32 = 0xE000_ED20 as *mut u32;

/// SysTick Control and Status Register.
const SYST_CSR: *mut u32 = 0xE000_E010 as *mut u32;
/// SysTick Reload Value Register.
const SYST_RVR: *mut u32 = 0xE000_E014 as *mut u32;
/// SysTick Current Value Register.
const SYST_CVR: *mut u32 = 0xE000_E018 as *mut u32;

/// Exception priority for SVCall (0x40).
pub const PRIO_SVCALL: u8 = 0x40;
/// Exception priority for SysTick (0xC0).
pub const PRIO_SYSTICK: u8 = 0xC0;
/// Exception priority for PendSV (0xE0, lowest).
pub const PRIO_PENDSV: u8 = 0xE0;

/// Configure SVCall (`0x40`), SysTick (`0xC0`), and PendSV (`0xE0`) priorities.
pub fn set_exception_priorities() {
    // SAFETY: `SCB_SHPR2` and `SCB_SHPR3` are standard Cortex-M3 system handler
    // priority registers, configured once before starting the scheduler.
    unsafe {
        let shpr2 = SCB_SHPR2.read_volatile() & !(0xFF << 24);
        SCB_SHPR2.write_volatile(shpr2 | ((PRIO_SVCALL as u32) << 24));

        let shpr3 = SCB_SHPR3.read_volatile() & !(0xFFFF << 16);
        SCB_SHPR3.write_volatile(
            shpr3 | ((PRIO_PENDSV as u32) << 16) | ((PRIO_SYSTICK as u32) << 24),
        );
    }
}

/// Read back `(svcall_prio, systick_prio, pendsv_prio)` from `SCB.SHPR2/3`.
pub fn read_exception_priorities() -> (u8, u8, u8) {
    // SAFETY: Reading `SCB_SHPR2` and `SCB_SHPR3` has no side effects.
    unsafe {
        let shpr2 = SCB_SHPR2.read_volatile();
        let shpr3 = SCB_SHPR3.read_volatile();
        let svcall = ((shpr2 >> 24) & 0xFF) as u8;
        let pendsv = ((shpr3 >> 16) & 0xFF) as u8;
        let systick = ((shpr3 >> 24) & 0xFF) as u8;
        (svcall, systick, pendsv)
    }
}

/// Read `CCR.STKALIGN` (bit 9) and `PRIMASK`.
pub fn read_ccr_stkalign() -> bool {
    const SCB_CCR: *const u32 = 0xE000_ED14 as *const u32;
    // SAFETY: Reading `SCB_CCR` has no side effects.
    unsafe { (SCB_CCR.read_volatile() & (1 << 9)) != 0 }
}

/// Read current `PRIMASK` bit 0 (true = interrupts masked).
pub fn is_primask_set() -> bool {
    let pm: u32;
    // SAFETY: Reading `PRIMASK` has no side effects.
    unsafe {
        core::arch::asm!("mrs {0}, primask", out(reg) pm, options(nomem, nostack));
    }
    (pm & 1) != 0
}

/// Initialize SysTick with the given reload value (`reload = cycles - 1`).
pub fn init_systick(reload: u32) {
    // SAFETY: Standard Cortex-M3 SysTick registers (`0xE000_E010..0xE000_E01C`).
    unsafe {
        SYST_CSR.write_volatile(0);
        SYST_RVR.write_volatile(reload & 0x00FF_FFFF);
        SYST_CVR.write_volatile(0);
        // Enable SysTick (bit 0), SysTick interrupt (bit 1), core clock (bit 2)
        SYST_CSR.write_volatile((1 << 0) | (1 << 1) | (1 << 2));
    }
}

/// Read SysTick Current Value Register (`SYST_CVR`, 24-bit downcounter).
#[inline]
pub fn systick_cvr() -> u32 {
    // SAFETY: Reading `SYST_CVR` has no side effects.
    unsafe { SYST_CVR.read_volatile() & 0x00FF_FFFF }
}

/// Read SysTick Reload Value Register (`SYST_RVR`, 24-bit).
#[inline]
pub fn systick_rvr() -> u32 {
    // SAFETY: Reading `SYST_RVR` has no side effects.
    unsafe { SYST_RVR.read_volatile() & 0x00FF_FFFF }
}

/// Return true if SysTick is currently enabled (`SYST_CSR.ENABLE == 1`).
#[inline]
pub fn systick_enabled() -> bool {
    // SAFETY: Reading `SYST_CSR` has no side effects.
    unsafe { (SYST_CSR.read_volatile() & 1) != 0 }
}

/// Return true if the SysTick interrupt is pending in `SCB.ICSR.PENDSTSET` (bit 26).
#[inline]
pub fn systick_pending() -> bool {
    // SAFETY: Reading `SCB_ICSR` has no side effects and does not clear flags.
    unsafe { (SCB_ICSR.read_volatile() & (1 << 26)) != 0 }
}

/// Read and clear `SYST_CSR.COUNTFLAG` (bit 16: true if SysTick wrapped to 0
/// since the last `SYST_CSR` read).
#[inline]
pub fn systick_countflag() -> bool {
    // SAFETY: Reading `SYST_CSR` atomically returns and clears `COUNTFLAG`.
    unsafe { (SYST_CSR.read_volatile() & (1 << 16)) != 0 }
}

/// Stop SysTick (useful once a test finishes).
pub fn stop_systick() {
    // SAFETY: Disabling SysTick via `SYST_CSR` is always valid in privileged mode.
    unsafe {
        SYST_CSR.write_volatile(0);
    }
}

/// Request a deferred context switch by pending `PendSV` in `SCB.ICSR`.
#[inline]
pub fn pend_pendsv() {
    // SAFETY: Writing `ICSR_PENDSVSET` atomically sets the PendSV pending bit.
    unsafe {
        SCB_ICSR.write_volatile(ICSR_PENDSVSET);
    }
}

/// Build the initial 16-word (64-byte) exception + callee-saved frame at the
/// top of a task's 8-byte aligned stack.
///
/// Layout from low address (`sp`) to high address (`stack_top`):
/// - `sp[0..8]`:  software-saved `r4..r11`
/// - `sp[8..16]`: hardware-saved `r0, r1, r2, r3, r12, lr, pc, xpsr`
pub fn init_task_stack(
    stack_top: usize,
    entry: extern "C" fn(usize) -> !,
    arg: usize,
    exit_handler: extern "C" fn() -> !,
) -> u32 {
    let aligned_top = stack_top & !7;
    let sp = aligned_top - 16 * 4;
    let frame = sp as *mut u32;

    // SAFETY: `sp..aligned_top` lies inside the caller-supplied static stack
    // and is 8-byte aligned.
    unsafe {
        // Software frame: r4..r11
        for i in 0..8 {
            frame.add(i).write_volatile(0);
        }
        // Hardware frame: r0, r1, r2, r3, r12, lr, pc, xpsr
        frame.add(8).write_volatile(arg as u32); // r0
        frame.add(9).write_volatile(0); // r1
        frame.add(10).write_volatile(0); // r2
        frame.add(11).write_volatile(0); // r3
        frame.add(12).write_volatile(0); // r12
        frame.add(13).write_volatile(exit_handler as usize as u32); // lr
        // Clear bit 0 on PC as required for initial Cortex-M exception frame
        frame.add(14).write_volatile((entry as usize as u32) & !1); // pc
        frame.add(15).write_volatile(0x0100_0000); // xPSR (Thumb bit set)
    }

    sp as u32
}

/// Start the first task by clearing PRIMASK and issuing `svc #0`.
/// `SVCall_Handler` selects the highest-priority ready task after any pending
/// interrupts fire on `cpsie i`.
pub fn start_first_task() -> ! {
    // SAFETY: `PRIMASK` must be clear before `svc #0` so SVCall does not
    // escalate to HardFault. `SVC_Handler` never returns here.
    unsafe {
        core::arch::asm!(
            "cpsie i",
            "svc #0",
            options(noreturn)
        );
    }
}

extern "C" fn get_first_task_psp() -> u32 {
    crate::kernel::sched::pick_first_task_from_svc()
}

/// `SVCall` handler: resets `MSP` to `_stack_top`, loads the first task's
/// `r4-r11` and `PSP`, and returns to Thread mode with `EXC_RETURN = 0xFFFFFFFD`.
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SVCall_Handler() {
    naked_asm!(
        "bl {get_psp}",
        "ldr r1, =_stack_top",
        "msr msp, r1",
        "ldmia r0!, {{r4-r11}}",
        "msr psp, r0",
        "ldr lr, =0xFFFFFFFD",
        "bx lr",
        get_psp = sym get_first_task_psp,
    );
}

/// `PendSV` handler: saves `r4-r11` onto outgoing `PSP`, preserves `EXC_RETURN`
/// across the Rust scheduler call, and restores `r4-r11` from incoming `PSP`.
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PendSV_Handler() {
    naked_asm!(
        "mrs r0, psp",
        "stmdb r0!, {{r4-r11}}",
        "push {{r1, lr}}",
        "bl {switch_fn}",
        "pop {{r1, lr}}",
        "ldmia r0!, {{r4-r11}}",
        "msr psp, r0",
        "bx lr",
        switch_fn = sym crate::kernel::sched::context_switch,
    );
}

static SYSTICK_HOOK: SyncCell<Option<fn()>> = SyncCell::new(None);

/// Register an optional hook called on each SysTick (used by Stage 3 idle-wake test).
pub fn set_systick_hook(hook: Option<fn()>) {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe {
            *SYSTICK_HOOK.get_mut(cs) = hook;
        }
    });
}

/// `SysTick` handler: invokes the kernel tick hook.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SysTick_Handler() {
    let hook = crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { *SYSTICK_HOOK.get_mut(cs) }
    });
    if let Some(f) = hook {
        f();
    }
    crate::kernel::sched::on_systick();
}

/// Return true if currently executing inside an exception/ISR (`IPSR != 0`).
pub fn in_isr() -> bool {
    let ipsr: u32;
    // SAFETY: Reading `IPSR` has no side effects.
    unsafe {
        core::arch::asm!("mrs {0}, ipsr", out(reg) ipsr, options(nomem, nostack));
    }
    ipsr != 0
}

/// Read LM3S6965 `SYSCTL_RCC` (`0x400F_E060`) and `SYSCTL_RCC2` (`0x400F_E070`).
pub fn read_rcc() -> (u32, u32) {
    const SYSCTL_RCC: *const u32 = 0x400F_E060 as *const u32;
    const SYSCTL_RCC2: *const u32 = 0x400F_E070 as *const u32;
    // SAFETY: Reading Stellaris SYSCTL RCC/RCC2 registers has no side effects.
    unsafe { (SYSCTL_RCC.read_volatile(), SYSCTL_RCC2.read_volatile()) }
}

/// Default `ticks` reload for `config::TICK_RATE_HZ` assuming `config::CPU_CLOCK_HZ`.
pub const fn default_systick_reload() -> u32 {
    (config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1
}
