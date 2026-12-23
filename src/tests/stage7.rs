use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use ferros::arch;
use ferros::config;
use ferros::kernel::crit;
use ferros::kernel::sched;
use ferros::kernel::task::StaticStack;
use ferros::kernel::timer::{self, TimerHandle, TimerMode};
use ferros::println;

static STACK_T1: StaticStack<2048> = StaticStack::new();
static STACK_T2: StaticStack<512> = StaticStack::new();
static TIMER_FIRED: AtomicU32 = AtomicU32::new(0);
static IDLE_GUARD_CHECKS: AtomicU32 = AtomicU32::new(0);
static PEER_ID: AtomicUsize = AtomicUsize::new(0);

#[inline(never)]
fn recurse_overflow(depth: u32) -> u32 {
    let buf = core::hint::black_box([depth; 8]);
    let next = recurse_overflow(depth + 1);
    buf[0].wrapping_add(next)
}

#[cfg(any(feature = "test-mpu-msp", feature = "test-mpu-msp-isr"))]
#[inline(never)]
fn msp_recurse_overflow(depth: u32) -> u32 {
    let buf = core::hint::black_box([depth; 16]);
    let next = msp_recurse_overflow(depth + 1);
    buf[0].wrapping_add(next)
}

#[cfg(feature = "test-mpu-msp-isr")]
fn isr_msp_overflow_handler() {
    let r = msp_recurse_overflow(1);
    println!("UNEXPECTED ISR return: {}", r);
}

#[cfg(feature = "test-mpu-msp-isr")]
extern "C" fn task_trigger_isr_msp(_arg: usize) -> ! {
    arch::register_irq0(isr_msp_overflow_handler);
    arch::pend_irq0();
    loop {
        sched::yield_now();
    }
}

#[cfg(any(feature = "test-mpu-recursion", feature = "test-mpu-auto"))]
extern "C" fn task_recursion(_arg: usize) -> ! {
    let r = recurse_overflow(1);
    println!("UNEXPECTED return: {}", r);
    arch::exit_qemu(false);
}

#[cfg(feature = "test-mpu-mstkerr")]
fn noop_irq0() {}

#[cfg(feature = "test-mpu-mstkerr")]
extern "C" fn task_mstkerr(_arg: usize) -> ! {
    arch::register_irq0(noop_irq0);
    let id = sched::current_task();
    let guard_end = sched::task_stack_base(id) + config::MPU_GUARD_SIZE;
    let bad_sp = guard_end + 16; // hardware 32-byte frame push lands inside guard
    // SAFETY: Intentional test of hardware MSTKERR on interrupt entry.
    unsafe {
        core::arch::asm!(
            "mov sp, {sp_val}",
            "ldr r0, =0xE000E200", // NVIC_ISPR0
            "movs r1, #1",
            "str r1, [r0]",
            "dsb",
            "isb",
            "b .",
            sp_val = in(reg) bad_sp,
            options(noreturn)
        );
    }
}

#[cfg(feature = "test-mpu-pendsv")]
extern "C" fn task_pendsv_overflow(_arg: usize) -> ! {
    arch::stop_systick();
    let id = sched::current_task();
    let guard_end = sched::task_stack_base(id) + config::MPU_GUARD_SIZE;
    let bad_sp = guard_end + 48; // hw frame uses [guard_end+16..+48]; PendSV r4-r11 hits guard
    // SAFETY: Intentional test of PendSV r4-r11 save hitting the MPU guard.
    unsafe {
        core::arch::asm!(
            "mov sp, {sp_val}",
            "ldr r0, =0xE000ED04", // SCB_ICSR
            "ldr r1, =0x10000000", // PENDSVSET
            "str r1, [r0]",
            "dsb",
            "isb",
            "b .",
            sp_val = in(reg) bad_sp,
            options(noreturn)
        );
    }
}

#[cfg(feature = "test-mpu-crit")]
extern "C" fn task_crit_overflow(_arg: usize) -> ! {
    crit::with_crit(|_cs| {
        let r = recurse_overflow(1);
        println!("UNEXPECTED return: {}", r);
    });
    arch::exit_qemu(false);
}

#[cfg(feature = "test-mpu-jump")]
#[repr(C, align(32))]
struct JumpBuffer {
    below: [u8; 128],
    stack: StaticStack<512>,
}

#[cfg(feature = "test-mpu-jump")]
static JUMP_BUF: JumpBuffer = JumpBuffer {
    below: [0; 128],
    stack: StaticStack::new(),
};

#[cfg(feature = "test-mpu-jump")]
extern "C" fn task_jump_guard(_arg: usize) -> ! {
    let id = sched::current_task();
    let guard_start = sched::task_stack_base(id);
    let jumped_sp = guard_start - 16; // lands in JUMP_BUF.below, skipping the 32B guard
    // SAFETY: Intentional simulation of a large stack frame jumping over the guard.
    unsafe {
        core::arch::asm!(
            "mov sp, {sp_val}",
            "ldr r0, =0xE000ED04", // SCB_ICSR
            "ldr r1, =0x10000000", // PENDSVSET
            "str r1, [r0]",
            "dsb",
            "isb",
            "b .",
            sp_val = in(reg) jumped_sp,
            options(noreturn)
        );
    }
}

fn stage7_timer_cb(_h: TimerHandle, _arg: usize) {
    let id = sched::current_task();
    let expected = sched::task_stack_base(id) as u32;
    let actual = arch::read_task_stack_guard();
    assert_eq!(actual, expected, "timer task MPU guard mismatch");
    TIMER_FIRED.fetch_add(1, Ordering::AcqRel);
}

fn idle_guard_systick_hook() {
    let cur = sched::current_task();
    if cur == sched::idle_task_id() {
        let expected = sched::task_stack_base(cur) as u32;
        let actual = arch::read_task_stack_guard();
        assert_eq!(actual, expected, "idle task MPU guard mismatch");
        IDLE_GUARD_CHECKS.fetch_add(1, Ordering::Relaxed);
    }
}

#[inline(never)]
fn use_near_full_stack(seed: u32) -> u32 {
    // 1840 bytes on a 2048B stack (2012B usable above 32B guard) -> >91% in both dev & release.
    let mut buf = [0u32; 460];
    let mut i = 0;
    while i < buf.len() {
        buf[i] = seed.wrapping_add(i as u32);
        i += 1;
    }
    core::hint::black_box(&buf);
    buf[0].wrapping_add(buf[459])
}

extern "C" fn peer_task(_arg: usize) -> ! {
    let my_id = sched::current_task();
    let my_guard = sched::task_stack_base(my_id) as u32;
    for _ in 0..600 {
        assert_eq!(
            arch::read_task_stack_guard(),
            my_guard,
            "peer_task MPU guard mismatch"
        );
        sched::yield_now();
    }
    loop {
        sched::yield_now();
    }
}

extern "C" fn main_task(_arg: usize) -> ! {
    let my_id = sched::current_task();
    let my_guard = sched::task_stack_base(my_id) as u32;

    // Test 7: near-full stack (>= 90% via high_water_mark) + MPU guard readback
    // across main, peer, timer, and idle tasks
    let sum = use_near_full_stack(42);
    assert_eq!(sum, 42 + 42 + 459);
    assert_eq!(arch::read_task_stack_guard(), my_guard);
    let (used, usable) = sched::high_water_mark(my_id);
    let pct = (used * 100) / usable;
    assert!(
        pct >= 90,
        "near-full stack used only {}/{} bytes ({}% < 90%)",
        used,
        usable,
        pct
    );

    timer::init();
    let h = timer::create(2, TimerMode::OneShot, stage7_timer_cb, 0).unwrap();
    timer::start(h).unwrap();
    let peer = PEER_ID.load(Ordering::Acquire);
    sched::suspend(peer);
    arch::set_systick_hook(Some(idle_guard_systick_hook));
    arch::init_systick((config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1);
    sched::sleep(10);
    arch::set_systick_hook(None);
    sched::resume(peer);
    assert_eq!(TIMER_FIRED.load(Ordering::Acquire), 1);
    assert!(
        IDLE_GUARD_CHECKS.load(Ordering::Acquire) > 0,
        "idle task MPU guard was never checked while idle ran"
    );
    assert_eq!(arch::read_task_stack_guard(), my_guard);
    timer::delete(h).unwrap();

    for i in 0..100 {
        assert_eq!(
            arch::read_task_stack_guard(),
            my_guard,
            "main_task MPU guard mismatch at iter {}",
            i
        );
        sched::yield_now();
    }
    for id in 0..=3 {
        assert!(sched::canary_intact(id), "canary corrupted for task {}", id);
    }
    println!(
        "Test 7 (no false alarms, stack {}/{}B={}%, idle_guard_checks={}, MPU readback OK): PASS",
        used,
        usable,
        pct,
        IDLE_GUARD_CHECKS.load(Ordering::Acquire)
    );

    // Test 8: measure context switch cost in QEMU instructions (timer cycles * 2.5)
    arch::init_systick(0x00FF_FFFF);
    let c0 = arch::systick_cvr();
    for _ in 0..500 {
        sched::yield_now();
    }
    let c1 = arch::systick_cvr();
    arch::stop_systick();
    let elapsed = c0.wrapping_sub(c1) & 0x00FF_FFFF;
    let total_instr = (elapsed * 5) / 2;
    println!(
        "Test 8 (switch cost, QEMU -icount shift=5, not real hardware cycles): 1000 switches = {} cycles (~{} instructions, {} instr/switch)",
        elapsed,
        total_instr,
        total_instr / 1000
    );
    println!("Stage 7 (MPU stack protection): PASS");
    arch::exit_qemu(true);
}

pub fn run() -> ! {
    #[cfg(feature = "test-mpu-msp")]
    {
        let r = msp_recurse_overflow(1);
        println!("UNEXPECTED return: {}", r);
        arch::exit_qemu(false);
    }

    #[cfg(any(feature = "test-mpu-recursion", feature = "test-mpu-auto"))]
    {
        let _t = sched::create_task(STACK_T1.take(), task_recursion, 0, 5);
        sched::start();
    }

    #[cfg(feature = "test-mpu-msp-isr")]
    {
        let _t = sched::create_task(STACK_T1.take(), task_trigger_isr_msp, 0, 5);
        sched::start();
    }

    #[cfg(feature = "test-mpu-mstkerr")]
    {
        let _t = sched::create_task(STACK_T1.take(), task_mstkerr, 0, 5);
        sched::start();
    }

    #[cfg(feature = "test-mpu-pendsv")]
    {
        let _t = sched::create_task(STACK_T1.take(), task_pendsv_overflow, 0, 5);
        sched::start();
    }

    #[cfg(feature = "test-mpu-crit")]
    {
        let _t = sched::create_task(STACK_T1.take(), task_crit_overflow, 0, 5);
        sched::start();
    }

    #[cfg(feature = "test-mpu-jump")]
    {
        let _ = core::hint::black_box(&JUMP_BUF.below);
        let _t = sched::create_task(JUMP_BUF.stack.take(), task_jump_guard, 0, 5);
        sched::start();
    }

    #[cfg(not(any(
        feature = "test-mpu-msp",
        feature = "test-mpu-msp-isr",
        feature = "test-mpu-recursion",
        feature = "test-mpu-auto",
        feature = "test-mpu-mstkerr",
        feature = "test-mpu-pendsv",
        feature = "test-mpu-crit",
        feature = "test-mpu-jump"
    )))]
    {
        let _t1 = sched::create_task(STACK_T1.take(), main_task, 0, 5);
        let t2 = sched::create_task(STACK_T2.take(), peer_task, 0, 5);
        PEER_ID.store(t2, Ordering::Release);
        sched::start();
    }
}
