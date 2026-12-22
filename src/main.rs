//! `ferros` kernel binary entry point (Stage 2: context switch & round-robin).

#![no_std]
#![no_main]

use core::arch::naked_asm;
use core::panic::PanicInfo;

use ferros::arch;
use ferros::config;
use ferros::kernel::crit::{self, SyncCell};
use ferros::kernel::task::{self, StaticStack};
use ferros::println;

/// Verify `.data` (non-zero initialized) and `.bss` (zero-initialized) were
/// properly set up by `Reset_Handler`.
#[unsafe(no_mangle)]
static INIT_DATA_CHECK: SyncCell<u32> = SyncCell::new(0xCAFE_BABE);
#[unsafe(no_mangle)]
static ZERO_BSS_CHECK: SyncCell<u32> = SyncCell::new(0);

static STACK0: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK1: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK2: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK3: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK4: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK5: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();

struct YieldLog {
    buf: [u8; 8],
    len: usize,
}

static YIELD_LOG: SyncCell<YieldLog> = SyncCell::new(YieldLog {
    buf: [0; 8],
    len: 0,
});

fn record_yield(ch: u8) {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let log = unsafe { YIELD_LOG.get_mut(cs) };
        if log.len < log.buf.len() {
            log.buf[log.len] = ch;
            log.len += 1;
        }
    });
}

extern "C" fn yield_task_a(_arg: usize) -> ! {
    // Print exception priorities read back from hardware registers
    let (svc, systick, pendsv) = arch::read_exception_priorities();
    println!(
        "Exception priorities: SVCall={:#04x}, SysTick={:#04x}, PendSV={:#04x}",
        svc, systick, pendsv
    );
    assert_eq!(svc, 0x40);
    assert_eq!(systick, 0xC0);
    assert_eq!(pendsv, 0xE0);

    // Test 2: Voluntary yield in exact order A, B, A, B, A, B
    for _ in 0..3 {
        record_yield(b'A');
        task::yield_now();
    }

    let (ok, len) = crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let log = unsafe { YIELD_LOG.get_mut(cs) };
        (&log.buf[..6] == b"ABABAB", log.len)
    });
    println!("Voluntary yield order check (len={}): {}", len, if ok { "PASS" } else { "FAIL" });
    assert!(ok, "voluntary yield order mismatch");

    // Test 3: Verify returning task reached task_exit_handler
    let exited = task::exited_count();
    println!("Task-exit handler count = {} (expected 1): {}", exited, if exited == 1 { "PASS" } else { "FAIL" });
    assert_eq!(exited, 1, "returning task did not reach task_exit_handler");

    // Now spawn the 3 naked asm register-integrity tasks and enable SysTick
    // (~10 kHz at 12 MHz) so switches land at arbitrary instructions.
    task::create_task(STACK3.take(), reg_loop_task, 0x1000_0000);
    task::create_task(STACK4.take(), reg_loop_task, 0x2000_0000);
    task::create_task(STACK5.take(), reg_loop_task, 0x3000_0000);
    arch::init_systick(1199);

    while task::total_switches() < 10_000 {
        task::yield_now();
    }

    arch::stop_systick();

    let total = task::total_switches();
    let s3 = task::task_switches(3);
    let s4 = task::task_switches(4);
    let s5 = task::task_switches(5);
    println!(
        "Preemptive switches: total={}, asm0={}, asm1={}, asm2={}",
        total, s3, s4, s5
    );
    assert!(total >= 10_000);
    assert!(s3 > 0 && s4 > 0 && s5 > 0);

    // Test 4: Stack canaries and high-water marks
    println!("Stack canaries & high-water marks:");
    for id in 0..6 {
        let intact = task::canary_intact(id);
        let (used, usable) = task::high_water_mark(id);
        println!(
            "  task {}: canary={}, high-water={}/{} bytes",
            id,
            if intact { "OK" } else { "CORRUPT" },
            used,
            usable
        );
        assert!(intact, "stack canary corrupted");
    }

    println!("Stage 2 (context switch + round-robin): PASS");
    arch::exit_qemu(true);
}

extern "C" fn yield_task_b(_arg: usize) -> ! {
    for _ in 0..3 {
        record_yield(b'B');
        task::yield_now();
    }
    // Wait quietly until supervisor finishes
    loop {
        task::yield_now();
    }
}

extern "C" fn returning_task(_arg: usize) {
    // Simply returns -> LR must point to `task::task_exit_handler`
}

extern "C" fn reg_corrupt_fail(got: u32, expected: u32) -> ! {
    arch::stop_systick();
    println!(
        "FAIL: register corruption detected! got={:#010x}, expected={:#010x}",
        got, expected
    );
    arch::exit_qemu(false);
}

/// Naked asm loop that fills `r0..r12` with `arg + 0 .. arg + 12` and
/// continuously verifies every register. Preempted at arbitrary instructions.
#[unsafe(naked)]
extern "C" fn reg_loop_task(_arg: usize) -> ! {
    naked_asm!(
        // r0 already holds `arg`
        "adds r1, r0, #1",
        "adds r2, r0, #2",
        "adds r3, r0, #3",
        "adds r4, r0, #4",
        "adds r5, r0, #5",
        "adds r6, r0, #6",
        "adds r7, r0, #7",
        "adds r8, r0, #8",
        "adds r9, r0, #9",
        "adds r10, r0, #10",
        "adds r11, r0, #11",
        "adds r12, r0, #12",
        "1:",
        "adds r0, #1",
        "cmp r0, r1",
        "bne 2f",
        "adds r0, #1",
        "cmp r0, r2",
        "bne 2f",
        "adds r0, #1",
        "cmp r0, r3",
        "bne 2f",
        "adds r0, #1",
        "cmp r0, r4",
        "bne 2f",
        "adds r0, #1",
        "cmp r0, r5",
        "bne 2f",
        "adds r0, #1",
        "cmp r0, r6",
        "bne 2f",
        "adds r0, #1",
        "cmp r0, r7",
        "bne 2f",
        "adds r0, #1",
        "cmp r0, r8",
        "bne 2f",
        "adds r0, #1",
        "cmp r0, r9",
        "bne 2f",
        "adds r0, #1",
        "cmp r0, r10",
        "bne 2f",
        "adds r0, #1",
        "cmp r0, r11",
        "bne 2f",
        "adds r0, #1",
        "cmp r0, r12",
        "bne 2f",
        "subs r0, #12",
        "b 1b",
        "2:",
        // r1 = expected value (in r0), r0 = actual corrupted value?
        // Pass r0 (expected) in r1 and fail immediately.
        "mov r1, r0",
        "b {fail_fn}",
        fail_fn = sym reg_corrupt_fail,
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn ferros_main() -> ! {
    arch::init_uart();

    println!("========================================");
    println!("ferros v0.1.0 (Cortex-M3 / lm3s6965evb)");

    let (data_val, bss_val) = crit::with_crit(|cs| {
        // SAFETY: Single-threaded boot inside a critical section.
        unsafe {
            let d = (INIT_DATA_CHECK.get_mut(cs) as *const u32).read_volatile();
            let b = (ZERO_BSS_CHECK.get_mut(cs) as *const u32).read_volatile();
            (d, b)
        }
    });
    if data_val != 0xCAFE_BABE || bss_val != 0 {
        println!("FAIL: .data/.bss initialization failed!");
        arch::exit_qemu(false);
    }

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

    #[cfg(not(any(feature = "test-hardfault", feature = "test-panic")))]
    {
        task::create_task(STACK0.take(), yield_task_a, 0);
        task::create_task(STACK1.take(), yield_task_b, 0);
        task::create_returning_task(STACK2.take(), returning_task, 0);

        task::start();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n[KERNEL PANIC] {}", info);
    arch::exit_qemu(false);
}
