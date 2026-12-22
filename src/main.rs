//! `ferros` kernel binary entry point (Stage 1: boot + UART + fault dump).

#![no_std]
#![no_main]

use core::panic::PanicInfo;

use ferros::arch;
use ferros::config;
use ferros::kernel::crit::{self, SyncCell};
use ferros::println;

/// Verify `.data` (non-zero initialized) and `.bss` (zero-initialized) were
/// properly set up by `Reset_Handler`.
#[unsafe(no_mangle)]
static INIT_DATA_CHECK: SyncCell<u32> = SyncCell::new(0xCAFE_BABE);
#[unsafe(no_mangle)]
static ZERO_BSS_CHECK: SyncCell<u32> = SyncCell::new(0);

#[unsafe(no_mangle)]
pub extern "C" fn ferros_main() -> ! {
    arch::init_uart();

    println!("========================================");
    println!("ferros v0.1.0 (Cortex-M3 / lm3s6965evb)");
    println!(
        "config: {} priorities, {} max tasks, {} Hz tick",
        config::MAX_PRIORITIES,
        config::MAX_TASKS,
        config::TICK_RATE_HZ
    );

    let (data_val, bss_val) = crit::with_crit(|cs| {
        // SAFETY: Single-threaded Stage 1 boot inside a critical section.
        // Volatile reads ensure the compiler does not fold away the check.
        unsafe {
            let d = (INIT_DATA_CHECK.get_mut(cs) as *const u32).read_volatile();
            let b = (ZERO_BSS_CHECK.get_mut(cs) as *const u32).read_volatile();
            (d, b)
        }
    });
    println!(".data check = {:#010x} (expected 0xcafebabe)", data_val);
    println!(".bss  check = {:#010x} (expected 0x00000000)", bss_val);

    if data_val != 0xCAFE_BABE || bss_val != 0 {
        println!("FAIL: .data/.bss initialization failed!");
        arch::exit_qemu(false);
    }

    #[cfg(feature = "test-hardfault")]
    {
        println!("Triggering deliberate undefined instruction fault...");
        // SAFETY: Intentional `udf #0` to verify UsageFault/HardFault dump.
        unsafe {
            core::arch::asm!("udf #0", options(noreturn));
        }
    }

    #[cfg(feature = "test-panic")]
    {
        panic!("deliberate test-panic");
    }

    #[cfg(not(any(feature = "test-hardfault", feature = "test-panic")))]
    {
        println!("Stage 1 (boot + UART + print + panic + fault dump): PASS");
        arch::exit_qemu(true);
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n[KERNEL PANIC] {}", info);
    arch::exit_qemu(false);
}
