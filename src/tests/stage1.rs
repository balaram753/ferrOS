//! Stage 1 tests: boot, `.data`/`.bss` initialization, HardFault dump, panic.

use ferros::arch;
use ferros::config;
use ferros::kernel::crit::{self, SyncCell};
use ferros::println;

#[unsafe(no_mangle)]
static INIT_DATA_CHECK: SyncCell<u32> = SyncCell::new(0xCAFE_BABE);
#[unsafe(no_mangle)]
static ZERO_BSS_CHECK: SyncCell<u32> = SyncCell::new(0);

pub fn check_data_bss() {
    let (data_val, bss_val) = crit::with_crit(|cs| {
        // SAFETY: Single-threaded boot inside a critical section.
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
}

pub fn run() -> ! {
    #[cfg(feature = "test-hardfault")]
    {
        println!("Triggering deliberate undefined instruction fault...");
        // SAFETY: Intentional `udf #0` to verify HardFault dump.
        unsafe {
            core::arch::asm!("udf #0", options(noreturn));
        }
    }

    #[cfg(feature = "test-panic")]
    {
        panic!("deliberate test-panic");
    }

    #[cfg(feature = "test-stage1")]
    {
        println!(
            "config: {} priorities, {} max tasks, {} Hz tick",
            config::MAX_PRIORITIES,
            config::MAX_TASKS,
            config::TICK_RATE_HZ
        );
        println!("Stage 1 (boot + UART + print + panic + fault dump): PASS");
        arch::exit_qemu(true);
    }

    #[allow(unreachable_code)]
    arch::exit_qemu(true);
}
