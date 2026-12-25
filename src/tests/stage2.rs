#[cfg(target_arch = "arm")]
use core::arch::naked_asm;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use ferros::arch;
use ferros::config;
use ferros::kernel::crit::{self, SyncCell};
use ferros::kernel::sched;
use ferros::kernel::task::StaticStack;
use ferros::println;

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

#[unsafe(no_mangle)]
static ASM_LOOP_COUNTS: [AtomicU32; 3] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];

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
    let (svc, systick, pendsv) = arch::read_exception_priorities();
    println!(
        "Exception priorities: SVCall={:#04x}, SysTick={:#04x}, PendSV={:#04x}",
        svc, systick, pendsv
    );
    #[cfg(target_arch = "arm")]
    assert_eq!(svc, 0x40);
    #[cfg(target_arch = "arm")]
    assert_eq!(systick, 0xC0);
    #[cfg(target_arch = "arm")]
    assert_eq!(pendsv, 0xE0);

    for _ in 0..3 {
        record_yield(b'A');
        sched::yield_now();
    }

    let (ok, len) = crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let log = unsafe { YIELD_LOG.get_mut(cs) };
        (&log.buf[..6] == b"ABABAB", log.len)
    });
    println!(
        "Voluntary yield order check (len={}): {}",
        len,
        if ok { "PASS" } else { "FAIL" }
    );
    assert!(ok, "voluntary yield order mismatch");

    let exited = sched::exited_count();
    println!(
        "Task-exit handler count = {} (expected 1): {}",
        exited,
        if exited == 1 { "PASS" } else { "FAIL" }
    );
    assert_eq!(exited, 1, "returning task did not reach task_exit_handler");

    let t_asm0 = sched::create_task(STACK3.take(), reg_loop_entry, 0x1000_0000, 10);
    let t_asm1 = sched::create_task(STACK4.take(), reg_loop_entry, 0x2000_0000, 10);
    let t_asm2 = sched::create_task(STACK5.take(), reg_loop_entry, 0x3000_0000, 10);
    arch::init_systick(super::FAST_TICK);

    while sched::total_switches() < 10_000 {
        sched::yield_now();
    }
    arch::stop_systick();

    let total = sched::total_switches();
    let s3 = sched::task_switches(t_asm0);
    let s4 = sched::task_switches(t_asm1);
    let s5 = sched::task_switches(t_asm2);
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

    println!("Stack canaries & high-water marks:");
    for id in [0, 1, 2, t_asm0, t_asm1, t_asm2] {
        let intact = sched::canary_intact(id);
        let (used, usable) = sched::high_water_mark(id);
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
        sched::yield_now();
    }
    loop {
        sched::yield_now();
    }
}

extern "C" fn returning_task(_arg: usize) {}

#[cfg(target_arch = "arm")]
extern "C" fn reg_corrupt_fail(got: u32, expected: u32, reg_num: u32) -> ! {
    arch::stop_systick();
    let task_idx = expected >> 28;
    println!(
        "FAIL: asm task {} reg r{} corrupted! got={:#010x}, expected={:#010x}",
        task_idx, reg_num, got, expected
    );
    arch::exit_qemu(false);
}

#[cfg(target_arch = "xtensa")]
unsafe extern "C" {
    fn reg_loop_task(arg: usize) -> !;
}

#[cfg(target_arch = "xtensa")]
extern "C" fn reg_loop_fail(expected: u32, sum: u32) -> ! {
    arch::stop_systick();
    println!("FAIL: asm task {:#010x}: registers or SAR changed, xor={:#010x}", expected, sum);
    arch::exit_qemu(false);
}

// Fill every register that is not the stack pointer with a value derived from
// the task argument, then check them forever while other tasks preempt us.
#[cfg(target_arch = "xtensa")]
core::arch::global_asm!(
    ".section .text.reg_loop_task, \"ax\"",
    ".literal_position",
    ".balign 4",
    ".global reg_loop_task",
    "reg_loop_task:",
    "extui a3, a2, 28, 4",
    "ssr a3",
    "addi a3, a2, 3", "addi a4, a2, 4", "addi a5, a2, 5", "addi a6, a2, 6",
    "addi a7, a2, 7", "addi a8, a2, 8", "addi a9, a2, 9", "addi a10, a2, 10",
    "addi a11, a2, 11", "addi a12, a2, 12", "addi a13, a2, 13",
    "addi a14, a2, 14", "addi a15, a2, 15", "addi a0, a2, 1",
    "1:",
    "addi a0, a0, 2",  "bne a0, a3, 9f",
    "addi a0, a0, 1",  "bne a0, a4, 9f",
    "addi a0, a0, 1",  "bne a0, a5, 9f",
    "addi a0, a0, 1",  "bne a0, a6, 9f",
    "addi a0, a0, 1",  "bne a0, a7, 9f",
    "addi a0, a0, 1",  "bne a0, a8, 9f",
    "addi a0, a0, 1",  "bne a0, a9, 9f",
    "addi a0, a0, 1",  "bne a0, a10, 9f",
    "addi a0, a0, 1",  "bne a0, a11, 9f",
    "addi a0, a0, 1",  "bne a0, a12, 9f",
    "addi a0, a0, 1",  "bne a0, a13, 9f",
    "addi a0, a0, 1",  "bne a0, a14, 9f",
    "addi a0, a0, 1",  "bne a0, a15, 9f",
    "addi a0, a0, -15", "bne a0, a2, 9f",
    // SAR must still hold the task number (top 4 bits of the argument).
    "rsr a0, sar", "extui a3, a2, 28, 4", "bne a0, a3, 9f",
    // ASM_LOOP_COUNTS[task - 1] += 1
    "movi a4, {counts}", "addx4 a4, a3, a4", "addi a4, a4, -4",
    "l32i a0, a4, 0", "addi a0, a0, 1", "s32i a0, a4, 0",
    "addi a3, a2, 3", "addi a4, a2, 4", "addi a0, a2, 1",
    "j 1b",
    "9:",
    "xor a3, a0, a2",
    "rsil a4, 15",
    "movi a0, {fail}",
    "callx0 a0",
    counts = sym ASM_LOOP_COUNTS,
    fail = sym reg_loop_fail,
);

#[cfg(target_arch = "xtensa")]
extern "C" fn reg_loop_entry(arg: usize) -> ! {
    // SAFETY: `reg_loop_task` never returns and only uses its own registers.
    unsafe { reg_loop_task(arg) }
}
#[cfg(target_arch = "arm")]
use reg_loop_task as reg_loop_entry;

#[cfg(target_arch = "arm")]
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

pub fn run() -> ! {
    println!(
        "CCR.STKALIGN={}, pre-start PRIMASK={}, scheduler_started={}",
        arch::read_ccr_stkalign(),
        arch::is_primask_set() as u8,
        sched::is_started()
    );
    #[cfg(target_arch = "arm")]
    assert!(arch::read_ccr_stkalign());
    #[cfg(target_arch = "arm")]
    assert!(arch::is_primask_set());
    assert!(!sched::is_started());

    sched::create_task(STACK0.take(), yield_task_a, 0, 10);
    sched::create_task(STACK1.take(), yield_task_b, 0, 10);
    sched::create_returning_task(STACK2.take(), returning_task, 0, 10);
    sched::start();
}
