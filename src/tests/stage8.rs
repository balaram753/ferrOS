use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use ferros::arch;
use ferros::config;
use ferros::kernel::crit;
use ferros::kernel::sched::{self, TaskStat, WaitObject};
use ferros::kernel::sync::{Mutex, Semaphore};
use ferros::kernel::task::StaticStack;
use ferros::kernel::timer::{self, TimerHandle, TimerMode};
use ferros::println;

static STACK_SUP: StaticStack<3072> = StaticStack::new();
static STACK_W1: StaticStack<768> = StaticStack::new();
static STACK_W2: StaticStack<768> = StaticStack::new();
static STACK_W3: StaticStack<768> = StaticStack::new();
static STACK_D1: StaticStack<768> = StaticStack::new();
static STACK_D2: StaticStack<768> = StaticStack::new();
static STACK_M1: StaticStack<768> = StaticStack::new();
static STACK_M2: StaticStack<768> = StaticStack::new();
static STACK_TMR_DEAD: StaticStack<768> = StaticStack::new();
static STACK_IRQW: StaticStack<768> = StaticStack::new();
static STACK_RB: StaticStack<768> = StaticStack::new();

static SUP_SEM: Semaphore = Semaphore::new(0, 1);
static DEAD_SEM1: Semaphore = Semaphore::new(0, 1);
static DEAD_SEM2: Semaphore = Semaphore::new(0, 1);
static CHAIN_SEM: Semaphore = Semaphore::new(0, 1);
static IRQ_SEM: Semaphore = Semaphore::new(0, 1);
static REBLOCK_SEM: Semaphore = Semaphore::new(0, 1);
static DEAD_MTX: Mutex<()> = Mutex::new(());

static LOAD_DONE: AtomicU32 = AtomicU32::new(0);
static REBLOCK_WAKES: AtomicU32 = AtomicU32::new(0);
static TIMER0_MODE: AtomicU32 = AtomicU32::new(0);
static SUP_ID: AtomicUsize = AtomicUsize::new(0);
static IRQ_SAMPLE_LO: AtomicU32 = AtomicU32::new(0);
static IRQ_SAMPLE_HI: AtomicU32 = AtomicU32::new(0);
static IRQ_SAMPLE_DONE: AtomicU32 = AtomicU32::new(0);
static IRQ_TARGET_TICK: AtomicU32 = AtomicU32::new(0);
static IRQ_IN_WINDOW: AtomicU32 = AtomicU32::new(0);
static IRQ_WAS_IN_WINDOW: AtomicU32 = AtomicU32::new(0);

fn burn_cycles(cycles: u64) {
    let start = sched::now_cycles();
    while sched::now_cycles().saturating_sub(start) < cycles {
        core::hint::spin_loop();
    }
}

extern "C" fn load_worker(arg: usize) -> ! {
    let cycles_per_10ms = arg as u64;
    let mut wake = sched::tick_count();
    while LOAD_DONE.load(Ordering::Acquire) == 0 {
        burn_cycles(cycles_per_10ms);
        let _ = sched::sleep_until(&mut wake, 20);
    }
    sched::exit();
}

fn timer0_stage8_isr() {
    match TIMER0_MODE.load(Ordering::Acquire) {
        1 => {
            let _ = SUP_SEM.give_from_isr();
        }
        2 => {
            let _ = IRQ_SEM.give_from_isr();
        }
        3 => {
            let _ = REBLOCK_SEM.give_from_isr();
            // Re-arm Timer0A in mode 1 to wake supervisor after 2nd deadlock report.
            TIMER0_MODE.store(1, Ordering::Release);
            arch::arm_timer0_oneshot(10 * (config::CPU_CLOCK_HZ / config::TICK_RATE_HZ));
        }
        4 => {
            let cvr_before = arch::systick_cvr();
            let t = sched::now_cycles();
            let target = IRQ_TARGET_TICK.load(Ordering::Acquire);
            if sched::tick_count() == target && cvr_before > 10_000 {
                IRQ_WAS_IN_WINDOW.store(1, Ordering::Release);
                IRQ_IN_WINDOW.fetch_add(1, Ordering::AcqRel);
            } else {
                IRQ_WAS_IN_WINDOW.store(0, Ordering::Release);
            }
            IRQ_SAMPLE_LO.store(t as u32, Ordering::Release);
            IRQ_SAMPLE_HI.store((t >> 32) as u32, Ordering::Release);
            IRQ_SAMPLE_DONE.store(1, Ordering::Release);
        }
        _ => {}
    }
}

fn wait_via_timer0(ms: u32, mode: u32) {
    TIMER0_MODE.store(mode, Ordering::Release);
    arch::arm_timer0_oneshot(ms * (config::CPU_CLOCK_HZ / config::TICK_RATE_HZ));
    SUP_SEM.take().unwrap();
}

extern "C" fn dead_sem1_task(_arg: usize) -> ! {
    DEAD_SEM1.take().unwrap();
    sched::exit();
}

extern "C" fn dead_sem2_task(_arg: usize) -> ! {
    DEAD_SEM2.take().unwrap();
    sched::exit();
}

extern "C" fn mutex_owner_task(_arg: usize) -> ! {
    {
        let _g = DEAD_MTX.lock();
        CHAIN_SEM.take().unwrap();
    }
    sched::exit();
}

extern "C" fn mutex_waiter_task(_arg: usize) -> ! {
    {
        let _g = DEAD_MTX.lock();
    }
    sched::exit();
}

extern "C" fn irq_waiter_task(_arg: usize) -> ! {
    IRQ_SEM.take().unwrap();
    SUP_SEM.give().unwrap();
    sched::exit();
}

extern "C" fn reblock_task(_arg: usize) -> ! {
    REBLOCK_SEM.take().unwrap();
    REBLOCK_WAKES.fetch_add(1, Ordering::AcqRel);
    REBLOCK_SEM.take().unwrap();
    sched::exit();
}

fn active_timer_cb(_h: TimerHandle, _arg: usize) {
    let _ = DEAD_SEM1.give();
}

/// Worker loads were tuned in cycles at 12.5 MHz; scale them to this clock.
const LOAD_SCALE: usize = (config::CPU_CLOCK_HZ / 100_000) as usize;

extern "C" fn supervisor_task(_arg: usize) -> ! {
    let reload = (config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1;
    arch::init_systick(reload);
    arch::init_timer0(timer0_stage8_isr);
    let sup = sched::current_task();
    SUP_ID.store(sup, Ordering::Release);

    #[cfg(feature = "deadlock-panic")]
    {
        let _d = sched::create_task(STACK_D1.take(), dead_sem1_task, 0, 5);
        sched::set_waiting_for_irq(sup, true);
        SUP_SEM.take().unwrap();
    }

    // Test 1: 50/30/20 CPU load across 3 tasks, shares within 2 points, sum == 100%
    LOAD_DONE.store(0, Ordering::Release);
    let w50 = sched::create_task(STACK_W1.take(), load_worker, LOAD_SCALE * 124_000 / 125, 4);
    let w30 = sched::create_task(STACK_W2.take(), load_worker, LOAD_SCALE * 74_000 / 125, 5);
    let w20 = sched::create_task(STACK_W3.take(), load_worker, LOAD_SCALE * 49_000 / 125, 6);
    sched::sleep(2);
    sched::reset_cpu_stats();
    sched::sleep(400);

    let mut stats = [TaskStat::empty(); config::MAX_TASKS];
    let n = sched::stats_snapshot(&mut stats);
    let mut sum_pct = 0u32;
    for s in &stats[..n] {
        sum_pct += s.cpu_pct;
    }
    assert_eq!(sum_pct, 100, "CPU% did not sum to 100%");
    let p50 = stats[w50].cpu_pct;
    let p30 = stats[w30].cpu_pct;
    let p20 = stats[w20].cpu_pct;
    assert!(p50 >= 48 && p50 <= 52, "50% task measured {}%", p50);
    assert!(p30 >= 28 && p30 <= 32, "30% task measured {}%", p30);
    assert!(p20 >= 18 && p20 <= 22, "20% task measured {}%", p20);
    sched::print_cpu_stats();
    println!(
        "Test 1 (50/30/20 load: {}%/{}%/{}%, sum={}%): PASS",
        p50, p30, p20, sum_pct
    );

    LOAD_DONE.store(1, Ordering::Release);
    sched::sleep(20);

    // Test 2: Monotonicity across SysTick wrap with interrupts masked
    let mut wrap_seen = false;
    let mut samples = 0u32;
    crit::with_crit(|_cs| {
        while arch::systick_cvr() > 200 {
            core::hint::spin_loop();
        }
        let mut prev = sched::now_cycles();
        loop {
            let cur = sched::now_cycles();
            assert!(
                cur >= prev,
                "Test 2 failed: time went backwards! prev={}, cur={}",
                prev,
                cur
            );
            prev = cur;
            samples += 1;
            if arch::systick_pending() {
                wrap_seen = true;
                if arch::systick_cvr() < reload - 200 {
                    break;
                }
            }
        }
    });
    assert!(wrap_seen, "Test 2 did not observe SysTick wrap");
    println!("Test 2 (monotonic across SysTick wrap, {} samples): PASS", samples);

    // Test 2a: now_cycles across u32::MAX tick wrap
    let saved_tick = sched::tick_count();
    sched::set_tick_count(u32::MAX - 2);
    let c_before_u32 = sched::now_cycles();
    sched::sleep(5);
    let c_after_u32 = sched::now_cycles();
    sched::set_tick_count(saved_tick.wrapping_add(5));
    assert!(
        c_after_u32 > c_before_u32,
        "Test 2a failed: now_cycles wrapped backwards at u32::MAX! before={}, after={}",
        c_before_u32,
        c_after_u32
    );
    println!("Test 2a (now_cycles across u32::MAX wrap): PASS");

    // Test 2b needs an interrupt that can preempt SysTick. The LX106 has a single
    // interrupt level, so that case cannot happen there.
    #[cfg(target_arch = "arm")]
    {
    // Test 2b: 1-cycle sweep with higher-priority IRQ (Timer0A prio 0x80 > SysTick 0xC0)
    // across the SysTick wrap window (after wrap, before on_systick counts the tick).
    IRQ_IN_WINDOW.store(0, Ordering::Release);
    TIMER0_MODE.store(4, Ordering::Release);
    for d in 150..=350u32 {
        let t0 = sched::tick_count();
        while sched::tick_count() == t0 {
            core::hint::spin_loop();
        }
        let t1 = sched::tick_count();
        IRQ_TARGET_TICK.store(t1, Ordering::Release);
        while arch::systick_cvr() > 250 {
            core::hint::spin_loop();
        }
        let prev = sched::now_cycles();
        IRQ_SAMPLE_DONE.store(0, Ordering::Release);
        arch::arm_timer0_oneshot(d);
        while IRQ_SAMPLE_DONE.load(Ordering::Acquire) == 0 {
            core::hint::spin_loop();
        }
        let irq_t = ((IRQ_SAMPLE_HI.load(Ordering::Acquire) as u64) << 32)
            | (IRQ_SAMPLE_LO.load(Ordering::Acquire) as u64);
        assert!(
            irq_t >= prev,
            "Test 2b failed at d={}: higher-prio IRQ saw time go backwards! prev={}, irq={}",
            d,
            prev,
            irq_t
        );
        while sched::tick_count() == t1 {
            core::hint::spin_loop();
        }
        let after = sched::now_cycles();
        assert!(
            after >= irq_t,
            "Test 2b failed at d={}: after-tick time < irq time! irq={}, after={}",
            d,
            irq_t,
            after
        );
    }
    let in_win = IRQ_IN_WINDOW.load(Ordering::Acquire);
    assert!(in_win > 0, "Test 2b sweep never landed inside the wrap window");

    // Early-in-tick sweep: call now_cycles() at the start of the tick so
    // `last_cycles` fallback cannot hide a missed COUNTFLAG, and verify the
    // returned timestamp is in the NEW tick (`base_tick + 1`).
    let mut early_in_win = 0u32;
    let period = (config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) as u64;
    for d in 12380..=12560u32 {
        let t0 = sched::tick_count();
        while sched::tick_count() == t0 {
            core::hint::spin_loop();
        }
        let t1 = sched::tick_count();
        IRQ_TARGET_TICK.store(t1, Ordering::Release);
        let prev = sched::now_cycles();
        let base_tick = prev / period;
        IRQ_SAMPLE_DONE.store(0, Ordering::Release);
        arch::arm_timer0_oneshot(d);
        while IRQ_SAMPLE_DONE.load(Ordering::Acquire) == 0 {
            core::hint::spin_loop();
        }
        let irq_t = ((IRQ_SAMPLE_HI.load(Ordering::Acquire) as u64) << 32)
            | (IRQ_SAMPLE_LO.load(Ordering::Acquire) as u64);
        assert!(
            irq_t >= prev,
            "Test 2b (early) failed at d={}: went backwards! prev={}, irq={}",
            d,
            prev,
            irq_t
        );
        if IRQ_WAS_IN_WINDOW.load(Ordering::Acquire) != 0 {
            early_in_win += 1;
            assert_eq!(
                irq_t / period,
                base_tick + 1,
                "Test 2b (early) failed at d={}: wrong tick! got={}, expected={}",
                d,
                irq_t / period,
                base_tick + 1
            );
        }
    }
    assert!(early_in_win > 0, "Test 2b (early) never landed inside the wrap window");
    println!(
        "Test 2b (higher-prio IRQ 1-cycle sweep, in_window={}, early_in_window={}): PASS",
        in_win,
        early_in_win
    );
    }

    // Test 3: Mostly sleeping system shows idle near 100%
    sched::reset_cpu_stats();
    sched::sleep(200);
    let n3 = sched::stats_snapshot(&mut stats);
    let idle_id = sched::idle_task_id();
    let idle_pct = stats[idle_id].cpu_pct;
    let sum3: u32 = stats[..n3].iter().map(|s| s.cpu_pct).sum();
    assert_eq!(sum3, 100);
    assert!(idle_pct >= 98, "idle CPU% too low: {}%", idle_pct);
    println!("Test 3 (mostly sleeping idle={}%): PASS", idle_pct);

    // Supervisor marks itself waiting_for_irq so Timer0A can wake it while
    // `s.delay` stays empty for deadlock tests 4-7.
    sched::set_waiting_for_irq(sup, true);

    // Test 4: Two tasks waiting on semaphores nobody gives
    let d1 = sched::create_task(STACK_D1.take(), dead_sem1_task, 0, 5);
    let d2 = sched::create_task(STACK_D2.take(), dead_sem2_task, 0, 6);
    wait_via_timer0(15, 1);
    let r4 = sched::last_deadlock_report();
    assert_eq!(r4.count, 1);
    assert_eq!(r4.len, 2);
    assert_eq!(r4.entries[0].id, d1);
    assert_eq!(r4.entries[0].wait_obj, WaitObject::Semaphore);
    assert_eq!(r4.entries[0].mutex_owner, None);
    assert_eq!(r4.entries[1].id, d2);
    assert_eq!(r4.entries[1].wait_obj, WaitObject::Semaphore);
    assert_eq!(r4.entries[1].mutex_owner, None);
    DEAD_SEM1.give().unwrap();
    DEAD_SEM2.give().unwrap();
    sched::sleep(5);
    println!("Test 4 (two tasks on semaphores reported): PASS");

    // Test 5: Chain through mutex shows the right owner
    let owner_id = sched::create_task(STACK_M1.take(), mutex_owner_task, 0, 5);
    let waiter_id = sched::create_task(STACK_M2.take(), mutex_waiter_task, 0, 6);
    wait_via_timer0(15, 1);
    let r5 = sched::last_deadlock_report();
    assert_eq!(r5.count, 2);
    assert_eq!(r5.len, 2);
    assert_eq!(r5.entries[0].id, owner_id);
    assert_eq!(r5.entries[0].wait_obj, WaitObject::Semaphore);
    assert_eq!(r5.entries[0].mutex_owner, None);
    assert_eq!(r5.entries[1].id, waiter_id);
    assert_eq!(r5.entries[1].wait_obj, WaitObject::Mutex);
    assert_eq!(r5.entries[1].mutex_owner, Some(owner_id));
    CHAIN_SEM.give().unwrap();
    sched::sleep(5);
    println!("Test 5 (mutex chain owner=task {} reported): PASS", owner_id);

    // Test 6: No false report for sleeping tasks, active timers, or waiting_for_irq
    let count_before_6 = sched::deadlock_report_count();
    // 6a: sleeping
    sched::sleep(10);
    assert_eq!(sched::deadlock_report_count(), count_before_6);
    // 6b: active timer
    timer::init();
    let _d_tmr = sched::create_task(STACK_TMR_DEAD.take(), dead_sem1_task, 0, 5);
    let th = timer::create(10, TimerMode::OneShot, active_timer_cb, 0).unwrap();
    timer::start(th).unwrap();
    wait_via_timer0(20, 1);
    timer::delete(th).unwrap();
    assert_eq!(sched::deadlock_report_count(), count_before_6);
    // 6c: waiting_for_irq (s.delay is empty while both tasks block)
    let irqw = sched::create_task(STACK_IRQW.take(), irq_waiter_task, 0, 5);
    sched::set_waiting_for_irq(irqw, true);
    wait_via_timer0(10, 2);
    assert_eq!(
        sched::deadlock_report_count(),
        count_before_6,
        "Test 6 failed: false deadlock report on waiting_for_irq!"
    );
    sched::sleep(5);
    println!("Test 6 (no false deadlock on sleep/timer/irq_waiter): PASS");

    // Test 7: After IRQ wakes a task and it blocks again, a second report appears
    let rb_id = sched::create_task(STACK_RB.take(), reblock_task, 0, 5);
    wait_via_timer0(10, 3);
    assert_eq!(REBLOCK_WAKES.load(Ordering::Acquire), 1);
    let r7 = sched::last_deadlock_report();
    assert_eq!(r7.count, count_before_6 + 2);
    assert_eq!(r7.len, 1);
    assert_eq!(r7.entries[0].id, rb_id);
    assert_eq!(r7.entries[0].wait_obj, WaitObject::Semaphore);
    assert_eq!(r7.entries[0].mutex_owner, None);
    REBLOCK_SEM.give().unwrap();
    sched::sleep(5);
    println!("Test 7 (second deadlock report after IRQ wake + reblock of task {}): PASS", rb_id);
    println!("Stage 8 (CPU stats & deadlock report): PASS");
    arch::exit_qemu(true);
}

pub fn run() -> ! {
    let mut pre = [TaskStat::empty(); config::MAX_TASKS];
    let n_pre = sched::stats_snapshot(&mut pre);
    assert_eq!(n_pre, 0);
    sched::print_cpu_stats();
    let _sup = sched::create_task(STACK_SUP.take(), supervisor_task, 0, 2);
    sched::start();
}
