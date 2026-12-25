//! Portable architecture port interface.
//!
//! All CPU- and board-specific code lives under `arch/<cpu>/` so another
//! architecture can be added without touching kernel logic.

#[cfg(target_arch = "arm")]
pub mod cortex_m;
#[cfg(target_arch = "xtensa")]
pub mod lx106;

/// CPU and board name printed at boot.
#[cfg(target_arch = "xtensa")]
pub const NAME: &str = "Xtensa LX106 / ESP8266";
#[cfg(not(target_arch = "xtensa"))]
pub const NAME: &str = "Cortex-M3 / lm3s6965evb";

/// Initialize the primary console UART for kernel logging.
pub fn init_uart() {
    #[cfg(target_arch = "xtensa")]
    lx106::uart::init();
    #[cfg(target_arch = "arm")]
    cortex_m::uart::init();
}

/// Write a single byte to the console UART (blocking until TX FIFO has space).
pub fn uart_putc(byte: u8) {
    #[cfg(target_arch = "xtensa")]
    lx106::uart::putc(byte);
    #[cfg(target_arch = "arm")]
    cortex_m::uart::putc(byte);
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    let _ = byte;
}

/// Exit the emulator via semihosting (QEMU) or halt on real hardware.
pub fn exit_qemu(success: bool) -> ! {
    #[cfg(target_arch = "xtensa")]
    {
        lx106::uart::flush();
        #[cfg(feature = "qemu-lx106")]
        // SAFETY: QEMU simcall 1: exit(code).
        unsafe {
            core::arch::asm!(".byte 0x00, 0x51, 0x00", in("a2") 1u32, in("a3") !success as u32);
        }
        let _ = success;
        lx106::context::irq_save_disable();
        loop {}
    }
    #[cfg(target_arch = "arm")]
    cortex_m::semihosting::exit(success);
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        let _ = success;
        loop {}
    }
}

/// Execute a low-power Wait For Interrupt instruction.
#[inline]
pub fn wfi() {
    #[cfg(target_arch = "xtensa")]
    lx106::context::wait_for_interrupt();
    #[cfg(target_arch = "arm")]
    // SAFETY: `wfi` is a hint instruction that halts execution until an
    // interrupt arrives; it has no memory side effects.
    unsafe {
        core::arch::asm!("wfi", options(nomem, nostack));
    }
}

/// Read the current PRIMASK register and disable interrupts (`cpsid i`).
/// Returns the previous PRIMASK value so critical sections can nest safely.
#[inline]
pub fn irq_save_disable() -> u32 {
    #[cfg(target_arch = "xtensa")]
    {
        lx106::context::irq_save_disable()
    }
    #[cfg(target_arch = "arm")]
    {
        let primask: u32;
        // SAFETY: Reading PRIMASK and disabling interrupts via `cpsid i` is
        // always valid in privileged Thread/Handler mode on Cortex-M3.
        // `nomem` is intentionally omitted so the compiler cannot move memory
        // accesses across the critical section entry barrier.
        unsafe {
            core::arch::asm!(
                "mrs {0}, primask",
                "cpsid i",
                out(reg) primask,
                options(nostack),
            );
        }
        primask
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        0
    }
}

/// Whether interrupts were already masked when `prev` was saved.
#[inline]
pub fn was_masked(prev: u32) -> bool {
    #[cfg(target_arch = "xtensa")]
    {
        lx106::context::ps_masked(prev)
    }
    #[cfg(not(target_arch = "xtensa"))]
    {
        prev & 1 != 0
    }
}

/// Restore interrupt enable state from a previously saved PRIMASK value.
#[inline]
pub fn irq_restore(prev_primask: u32) {
    #[cfg(target_arch = "xtensa")]
    lx106::context::irq_restore(prev_primask);
    #[cfg(target_arch = "arm")]
    if prev_primask & 1 == 0 {
        // SAFETY: Only re-enables interrupts if they were enabled before the
        // matching `irq_save_disable()` call. `nomem` is intentionally omitted
        // so the compiler cannot move memory accesses across the exit barrier.
        unsafe {
            core::arch::asm!("cpsie i", options(nostack));
        }
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    let _ = prev_primask;
}

/// Configure SVCall, SysTick, and PendSV exception priorities.
pub fn set_exception_priorities() {
    #[cfg(target_arch = "arm")]
    cortex_m::context::set_exception_priorities();
}

/// Read back `(svcall, systick, pendsv)` priorities from hardware registers.
pub fn read_exception_priorities() -> (u8, u8, u8) {
    #[cfg(target_arch = "xtensa")]
    {
        (0, 0, 0)
    }
    #[cfg(target_arch = "arm")]
    {
        cortex_m::context::read_exception_priorities()
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        (0, 0, 0)
    }
}

/// Return true if `SCB.CCR.STKALIGN` is set.
pub fn read_ccr_stkalign() -> bool {
    #[cfg(target_arch = "xtensa")]
    {
        false
    }
    #[cfg(target_arch = "arm")]
    {
        cortex_m::context::read_ccr_stkalign()
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        false
    }
}

/// Return true if `PRIMASK` is currently set (interrupts masked).
pub fn is_primask_set() -> bool {
    #[cfg(target_arch = "xtensa")]
    {
        lx106::context::is_masked()
    }
    #[cfg(target_arch = "arm")]
    {
        cortex_m::context::is_primask_set()
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        false
    }
}

/// Return true if currently executing inside an exception/ISR (`IPSR != 0`).
pub fn in_isr() -> bool {
    #[cfg(target_arch = "xtensa")]
    {
        lx106::context::in_isr()
    }
    #[cfg(target_arch = "arm")]
    {
        cortex_m::context::in_isr()
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        false
    }
}

/// Read `(RCC, RCC2)` clock control registers.
pub fn read_rcc() -> (u32, u32) {
    #[cfg(target_arch = "xtensa")]
    {
        (0, 0)
    }
    #[cfg(target_arch = "arm")]
    {
        cortex_m::context::read_rcc()
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        (0, 0)
    }
}

/// Initialize the hardware tick timer with the given reload value.
pub fn init_systick(reload: u32) {
    #[cfg(target_arch = "xtensa")]
    lx106::context::init_systick(reload);
    #[cfg(target_arch = "arm")]
    cortex_m::context::init_systick(reload);
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    let _ = reload;
}

/// Read SysTick Current Value Register (`SYST_CVR`).
#[inline]
pub fn systick_cvr() -> u32 {
    #[cfg(target_arch = "xtensa")]
    {
        lx106::context::systick_cvr()
    }
    #[cfg(target_arch = "arm")]
    {
        cortex_m::context::systick_cvr()
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        0
    }
}

/// Read SysTick Reload Value Register (`SYST_RVR`).
#[inline]
pub fn systick_rvr() -> u32 {
    #[cfg(target_arch = "xtensa")]
    {
        lx106::context::systick_rvr()
    }
    #[cfg(target_arch = "arm")]
    {
        cortex_m::context::systick_rvr()
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        0
    }
}

/// Read `SYST_CSR` once and return `(enabled, countflag)` (clears `COUNTFLAG`).
#[inline]
pub fn systick_status() -> (bool, bool) {
    #[cfg(target_arch = "xtensa")]
    {
        (lx106::context::systick_enabled(), false)
    }
    #[cfg(target_arch = "arm")]
    {
        cortex_m::context::systick_status()
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        (false, false)
    }
}

/// Return true if the SysTick interrupt is pending (`PENDSTSET`).
#[inline]
pub fn systick_pending() -> bool {
    #[cfg(target_arch = "xtensa")]
    {
        lx106::context::systick_pending()
    }
    #[cfg(target_arch = "arm")]
    {
        cortex_m::context::systick_pending()
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        false
    }
}

/// Stop the hardware tick timer.
pub fn stop_systick() {
    #[cfg(target_arch = "xtensa")]
    lx106::context::stop_systick();
    #[cfg(target_arch = "arm")]
    cortex_m::context::stop_systick();
}

/// Request a deferred context switch (`PendSV`).
#[inline]
pub fn pend_context_switch() {
    #[cfg(target_arch = "xtensa")]
    lx106::context::pend_context_switch();
    #[cfg(target_arch = "arm")]
    cortex_m::context::pend_pendsv();
}

/// Initialize a task's stack with an initial exception + callee-saved frame.
pub fn init_task_stack(
    stack_top: usize,
    entry: extern "C" fn(usize) -> !,
    arg: usize,
    exit_handler: extern "C" fn() -> !,
) -> u32 {
    #[cfg(target_arch = "xtensa")]
    {
        lx106::context::init_task_stack(stack_top, entry, arg, exit_handler)
    }
    #[cfg(target_arch = "arm")]
    {
        cortex_m::context::init_task_stack(stack_top, entry, arg, exit_handler)
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        let _ = (stack_top, entry, arg, exit_handler);
        0
    }
}

/// Launch the first task via `SVC`.
pub fn start_first_task() -> ! {
    #[cfg(target_arch = "xtensa")]
    lx106::context::start_first_task();
    #[cfg(target_arch = "arm")]
    cortex_m::context::start_first_task();
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        loop {}
    }
}

/// Register a handler for NVIC IRQ 0 and enable it.
pub fn register_irq0(cb: fn()) {
    #[cfg(target_arch = "xtensa")]
    lx106::context::register_irq0(cb);
    #[cfg(target_arch = "arm")]
    cortex_m::boot::register_irq0(cb);
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    let _ = cb;
}

/// Trigger NVIC IRQ 0 via software pending (`NVIC_ISPR0`).
pub fn pend_irq0() {
    #[cfg(target_arch = "xtensa")]
    lx106::context::pend_irq0();
    #[cfg(target_arch = "arm")]
    cortex_m::boot::pend_irq0();
}

/// Initialize hardware Timer0A (IRQ 19) with a callback.
pub fn init_timer0(cb: fn()) {
    #[cfg(target_arch = "xtensa")]
    lx106::context::init_timer0(cb);
    #[cfg(target_arch = "arm")]
    cortex_m::boot::init_timer0(cb);
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    let _ = cb;
}

/// Arm hardware Timer0A one-shot interrupt after `cycles`.
pub fn arm_timer0_oneshot(cycles: u32) {
    #[cfg(target_arch = "xtensa")]
    lx106::context::arm_timer0_oneshot(cycles);
    #[cfg(target_arch = "arm")]
    cortex_m::boot::arm_timer0_oneshot(cycles);
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    let _ = cycles;
}

/// Register an optional SysTick hook.
pub fn set_systick_hook(hook: Option<fn()>) {
    #[cfg(target_arch = "xtensa")]
    lx106::context::set_systick_hook(hook);
    #[cfg(target_arch = "arm")]
    cortex_m::context::set_systick_hook(hook);
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    let _ = hook;
}

/// Initialize the hardware MPU stack guard and enable MemManage faults.
pub fn init_mpu() {
    #[cfg(target_arch = "arm")]
    cortex_m::mpu::init();
}

/// Set the running task's 32-byte MPU stack guard address.
#[inline]
pub fn set_task_stack_guard(guard_addr: usize) {
    #[cfg(target_arch = "xtensa")]
    let _ = guard_addr; // no MPU on the LX106
    #[cfg(target_arch = "arm")]
    cortex_m::mpu::set_task_guard(guard_addr);
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    let _ = guard_addr;
}

/// Disable the MPU.
#[inline]
pub fn disable_mpu() {
    #[cfg(target_arch = "arm")]
    cortex_m::mpu::disable();
}

/// Read back the active task stack guard address from the MPU.
pub fn read_task_stack_guard() -> u32 {
    #[cfg(target_arch = "xtensa")]
    {
        0
    }
    #[cfg(target_arch = "arm")]
    {
        cortex_m::mpu::read_task_guard_addr()
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        0
    }
}

/// Return `(msp_guard_start, msp_stack_bottom, msp_stack_top)`.
pub fn msp_bounds() -> (usize, usize, usize) {
    #[cfg(target_arch = "xtensa")]
    {
        (0, 0, 0)
    }
    #[cfg(target_arch = "arm")]
    {
        cortex_m::mpu::msp_bounds()
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "xtensa")))]
    {
        (0, 0, 0)
    }
}

/// Make sure a requested context switch has taken effect before returning
/// (when interrupts are enabled).
#[inline]
pub fn sync_barrier() {
    #[cfg(target_arch = "arm")]
    // SAFETY: Memory/instruction barriers ensure a pended PendSV executes
    // before returning when interrupts are enabled. `nomem` is omitted so the
    // compiler cannot reorder memory accesses across the context-switch point.
    unsafe {
        core::arch::asm!("dsb", "isb", options(nostack));
    }
    #[cfg(target_arch = "xtensa")]
    lx106::context::sync_barrier();
}
