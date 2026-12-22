//! Portable architecture port interface.
//!
//! All CPU- and board-specific code lives under `arch/<cpu>/` so another
//! architecture can be added without touching kernel logic.

#[cfg(target_arch = "arm")]
pub mod cortex_m;

/// Initialize the primary console UART for kernel logging.
pub fn init_uart() {
    #[cfg(target_arch = "arm")]
    cortex_m::uart::init();
}

/// Write a single byte to the console UART (blocking until TX FIFO has space).
pub fn uart_putc(byte: u8) {
    #[cfg(target_arch = "arm")]
    cortex_m::uart::putc(byte);
    #[cfg(not(target_arch = "arm"))]
    let _ = byte;
}

/// Exit the emulator via semihosting (QEMU) or halt on real hardware.
pub fn exit_qemu(success: bool) -> ! {
    #[cfg(target_arch = "arm")]
    cortex_m::semihosting::exit(success);
    #[cfg(not(target_arch = "arm"))]
    {
        let _ = success;
        loop {}
    }
}

/// Execute a low-power Wait For Interrupt instruction.
#[inline]
pub fn wfi() {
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
    #[cfg(target_arch = "arm")]
    {
        let primask: u32;
        // SAFETY: Reading PRIMASK and disabling interrupts via `cpsid i` is
        // always valid in privileged Thread/Handler mode on Cortex-M3.
        unsafe {
            core::arch::asm!(
                "mrs {0}, primask",
                "cpsid i",
                out(reg) primask,
                options(nomem, nostack),
            );
        }
        primask
    }
    #[cfg(not(target_arch = "arm"))]
    {
        0
    }
}

/// Restore interrupt enable state from a previously saved PRIMASK value.
#[inline]
pub fn irq_restore(prev_primask: u32) {
    #[cfg(target_arch = "arm")]
    if prev_primask & 1 == 0 {
        // SAFETY: Only re-enables interrupts if they were enabled before the
        // matching `irq_save_disable()` call.
        unsafe {
            core::arch::asm!("cpsie i", options(nomem, nostack));
        }
    }
    #[cfg(not(target_arch = "arm"))]
    let _ = prev_primask;
}
