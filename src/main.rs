//! `ferros` kernel binary entry point (Stage 2: context switch & round-robin).

#![no_std]
#![no_main]

use core::arch::naked_asm;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU32, Ordering};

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

#[unsafe(no_mangle)]
static ASM_LOOP_COUNTS: [AtomicU32; 3] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];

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
    let l0 = ASM_LOOP_COUNTS[0].load(Ordering::Relaxed);
    let l1 = ASM_LOOP_COUNTS[1].load(Ordering::Relaxed);
    let l2 = ASM_LOOP_COUNTS[2].load(Ordering::Relaxed);
    println!(
        "Preemptive switches: total={}, asm0={}, asm1={}, asm2={}",
        total, s3, s4, s5
    );
    println!("Completed check loops: asm0={}, asm1={}, asm2={}", l0, l1, l2);
    assert!(total >= 10_000);
    assert!(s3 > 0 && s4 > 0 && s5 > 0);
    assert!(l0 > 0 && l1 > 0 && l2 > 0);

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

extern "C" fn reg_corrupt_fail(got: u32, expected: u32, reg_num: u32) -> ! {
    arch::stop_systick();
    let task_idx = expected >> 28;
    println!(
        "FAIL: asm task {} reg r{} corrupted! got={:#010x}, expected={:#010x}",
        task_idx, reg_num, got, expected
    );
    arch::exit_qemu(false);
}

/// Naked asm loop that fills `r0..r12` with `arg + 0 .. arg + 12`,
/// continuously verifies every register, and increments `ASM_LOOP_COUNTS`.
#[unsafe(naked)]
extern "C" fn reg_loop_task(_arg: usize) -> ! {
    naked_asm!(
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
        "bne 11f",
        "adds r0, #1",
        "cmp r0, r2",
        "bne 12f",
        "adds r0, #1",
        "cmp r0, r3",
        "bne 13f",
        "adds r0, #1",
        "cmp r0, r4",
        "bne 14f",
        "adds r0, #1",
        "cmp r0, r5",
        "bne 15f",
        "adds r0, #1",
        "cmp r0, r6",
        "bne 16f",
        "adds r0, #1",
        "cmp r0, r7",
        "bne 17f",
        "adds r0, #1",
        "cmp r0, r8",
        "bne 18f",
        "adds r0, #1",
        "cmp r0, r9",
        "bne 19f",
        "adds r0, #1",
        "cmp r0, r10",
        "bne 20f",
        "adds r0, #1",
        "cmp r0, r11",
        "bne 21f",
        "adds r0, #1",
        "cmp r0, r12",
        "bne 22f",
        "subs r0, #12",
        // Increment ASM_LOOP_COUNTS[(base >> 28) - 1] without clobbering r0..r12
        "push {{r0, r1, r2}}",
        "ldr r1, ={counts}",
        "lsrs r2, r0, #28",
        "subs r2, #1",
        "ldr r0, [r1, r2, lsl #2]",
        "adds r0, #1",
        "str r0, [r1, r2, lsl #2]",
        "pop {{r0, r1, r2}}",
        "b 1b",
        "11: cpsid i; mov r3, r1; mov r1, r0; mov r0, r3; movs r2, #1; b {fail_fn}",
        "12: cpsid i; mov r1, r0; mov r0, r2; movs r2, #2; b {fail_fn}",
        "13: cpsid i; mov r1, r0; mov r0, r3; movs r2, #3; b {fail_fn}",
        "14: cpsid i; mov r1, r0; mov r0, r4; movs r2, #4; b {fail_fn}",
        "15: cpsid i; mov r1, r0; mov r0, r5; movs r2, #5; b {fail_fn}",
        "16: cpsid i; mov r1, r0; mov r0, r6; movs r2, #6; b {fail_fn}",
        "17: cpsid i; mov r1, r0; mov r0, r7; movs r2, #7; b {fail_fn}",
        "18: cpsid i; mov r1, r0; mov r0, r8; movs r2, #8; b {fail_fn}",
        "19: cpsid i; mov r1, r0; mov r0, r9; movs r2, #9; b {fail_fn}",
        "20: cpsid i; mov r1, r0; mov r0, r10; movs r2, #10; b {fail_fn}",
        "21: cpsid i; mov r1, r0; mov r0, r11; movs r2, #11; b {fail_fn}",
        "22: cpsid i; mov r1, r0; mov r0, r12; movs r2, #12; b {fail_fn}",
        counts = sym ASM_LOOP_COUNTS,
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
        println!(
            "CCR.STKALIGN={}, pre-start PRIMASK={}, scheduler_started={}",
            arch::read_ccr_stkalign(),
            arch::is_primask_set() as u8,
            task::is_started()
        );
        assert!(arch::read_ccr_stkalign());
        assert!(arch::is_primask_set());
        assert!(!task::is_started());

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
