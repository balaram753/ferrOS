use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use ferros::arch;
use ferros::config;
use ferros::kernel::crit::{self, SyncCell};
use ferros::kernel::sched::{self, TaskState};
use ferros::kernel::task::StaticStack;
use ferros::kernel::time;
use ferros::println;

static STACK_SUP: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_W0: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_W1: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_W2: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_BUSY: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_SUSP: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();

struct Stage4Ids {
    sup: usize,
    w0: usize,
    w1: usize,
    w2: usize,
    busy: usize,
    susp: usize,
}

static IDS: SyncCell<Stage4Ids> = SyncCell::new(Stage4Ids {
    sup: 0,
    w0: 0,
    w1: 0,
    w2: 0,
    busy: 0,
    susp: 0,
});

fn get_ids() -> (usize, usize, usize, usize, usize, usize) {
    crit::with_crit(|cs| {
        // SAFETY: Read-only after init.
        let i = unsafe { IDS.get_mut(cs) };
        (i.sup, i.w0, i.w1, i.w2, i.busy, i.susp)
    })
}

struct OrderLog {
    buf: [u8; 16],
    len: usize,
}

static ORDER: SyncCell<OrderLog> = SyncCell::new(OrderLog {
    buf: [0; 16],
    len: 0,
});

fn order_clear() {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { ORDER.get_mut(cs).len = 0 };
    });
}

fn order_push(v: u8) {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let o = unsafe { ORDER.get_mut(cs) };
        if o.len < o.buf.len() {
            o.buf[o.len] = v;
            o.len += 1;
        }
    });
}

fn order_matches(exp: &[u8]) -> bool {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let o = unsafe { ORDER.get_mut(cs) };
        &o.buf[..o.len] == exp
    })
}

static SHARED_WAKE_TICK: AtomicU32 = AtomicU32::new(0);
static BUSY_COUNT: AtomicU32 = AtomicU32::new(0);
static SUSP_MODE: AtomicU32 = AtomicU32::new(0);
static SUSP_WOKE_TICK: AtomicU32 = AtomicU32::new(0);

extern "C" fn same_tick_worker(arg: usize) -> ! {
    loop {
        let target = SHARED_WAKE_TICK.load(Ordering::Acquire);
        if target != 0 {
            let mut lw = target.wrapping_sub(1);
            let _ = sched::sleep_until(&mut lw, 1);
            order_push(arg as u8);
        }
        let me = sched::current_task();
        sched::suspend(me);
    }
}

extern "C" fn busy_low_task(_arg: usize) -> ! {
    loop {
        BUSY_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

extern "C" fn susp_sleeper_task(_arg: usize) -> ! {
    loop {
        let mode = SUSP_MODE.load(Ordering::Acquire);
        if mode == 1 {
            sched::sleep(30);
            SUSP_WOKE_TICK.store(sched::tick_count(), Ordering::Release);
        } else if mode == 2 {
            sched::sleep(10);
            SUSP_WOKE_TICK.store(sched::tick_count(), Ordering::Release);
        }
        let me = sched::current_task();
        sched::suspend(me);
    }
}

#[cfg(feature = "test-sleep-isr")]
fn isr_sleep_hook() {
    sched::sleep(1);
}

extern "C" fn supervisor_task(_arg: usize) -> ! {
    let (_sup, w0, w1, w2, busy, susp) = get_ids();
    let (rcc, rcc2) = arch::read_rcc();
    let reload = (config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1;
    println!(
        "RCC={:#010x}, RCC2={:#010x}; SysTick: cpu_clock={} Hz, tick_rate={} Hz, reload={} (cpu_clock / tick_rate - 1)",
        rcc,
        rcc2,
        config::CPU_CLOCK_HZ,
        config::TICK_RATE_HZ,
        reload
    );
    arch::init_systick(reload);

    #[cfg(feature = "test-sleep-isr")]
    {
        arch::register_irq0(isr_sleep_hook);
        arch::pend_irq0();
        loop {
            arch::wfi();
        }
    }

    #[cfg(feature = "test-sleep-crit")]
    {
        crit::with_crit(|_| {
            sched::sleep(1);
        });
        loop {
            arch::wfi();
        }
    }

    #[cfg(feature = "test-sleep-idle")]
    {
        // Self-suspend so the idle task runs and hits `sleep(1)`.
        let me = sched::current_task();
        sched::suspend(me);
        loop {
            arch::wfi();
        }
    }

    // Test 2: sleep(n) is never short
    for n in [1u32, 5, 17, 30] {
        let t0 = sched::tick_count();
        sched::sleep(n);
        let t1 = sched::tick_count();
        let elapsed = t1.wrapping_sub(t0);
        assert!(elapsed >= n, "sleep({}) was short: {}", n, elapsed);
    }
    println!("Test 2 (sleep(n) never short): PASS");

    // Test 3: sleep_until over 1000 periods with varying work (exact), vs plain sleep drift
    let mut last_wake = sched::tick_count();
    let start = last_wake;
    let period = 2u32;
    for i in 0..1000u32 {
        for _ in 0..((i % 5) * 40) {
            core::hint::spin_loop();
        }
        let on_time = sched::sleep_until(&mut last_wake, period);
        assert!(on_time, "missed deadline at period {}", i);
    }
    let expected_end = start.wrapping_add(1000 * period);
    assert_eq!(last_wake, expected_end, "sleep_until drifted");
    println!(
        "Test 3a (sleep_until 1000 periods exact: start={}, end={}): PASS",
        start, last_wake
    );

    // Test 3b: Give the task ~3 ticks of work per cycle, and report drift
    // from work separately from the +1 tick rounding of sleep(period).
    let mut work_ticks = 0u32;
    let drift_start = sched::tick_count();
    for _ in 0..20u32 {
        let wt0 = sched::tick_count();
        while sched::tick_count().wrapping_sub(wt0) < 3 {
            core::hint::spin_loop();
        }
        let wt1 = sched::tick_count();
        work_ticks += wt1.wrapping_sub(wt0);
        sched::sleep(period);
    }
    let drift_elapsed = sched::tick_count().wrapping_sub(drift_start);
    let ideal = 20 * period;
    let rounding_drift = drift_elapsed.saturating_sub(ideal + work_ticks);
    assert!(
        drift_elapsed >= ideal + work_ticks,
        "plain sleep did not drift as expected: {}",
        drift_elapsed
    );
    println!(
        "Test 3b (plain sleep drifts: ideal={}, work_ticks={}, +1_rounding={}, total={}): PASS",
        ideal, work_ticks, rounding_drift, drift_elapsed
    );

    // Test 4: Tick counter wraparound across u32::MAX
    sched::set_tick_count(u32::MAX - 10);
    let w_start = sched::tick_count();
    sched::sleep(20);
    let w_after_sleep = sched::tick_count();
    assert!(time::tick_le(w_start.wrapping_add(20), w_after_sleep));
    assert!(
        w_after_sleep < 1000,
        "did not wrap past u32::MAX: {}",
        w_after_sleep
    );

    sched::set_tick_count(u32::MAX - 5);
    let mut wrap_lw = sched::tick_count();
    for _ in 0..5 {
        assert!(sched::sleep_until(&mut wrap_lw, 4));
    }
    assert_eq!(wrap_lw, (u32::MAX - 5u32).wrapping_add(20));
    println!("Test 4 (sleep & sleep_until across u32::MAX wrap): PASS");

    // Test 5: Several tasks due on the same tick run in priority order
    order_clear();
    let target = sched::tick_count().wrapping_add(15);
    SHARED_WAKE_TICK.store(target, Ordering::Release);
    sched::resume(w2); // prio 12
    sched::resume(w0); // prio 3
    sched::resume(w1); // prio 7
    sched::sleep(20);
    assert!(order_matches(&[3, 7, 12]), "Test 5 failed: wrong wake order");
    println!("Test 5 (same-tick wake in priority order [3, 7, 12]): PASS");

    // Test 6: Sleeping high-priority task preempts busy low-priority one when it wakes
    sched::resume(busy);
    let b0 = BUSY_COUNT.load(Ordering::Relaxed);
    sched::sleep(10);
    let b1 = BUSY_COUNT.load(Ordering::Relaxed);
    sched::suspend(busy);
    assert!(b1 > b0, "Test 6 failed: busy task did not run while high slept");
    println!(
        "Test 6 (high slept -> low ran {} -> {} -> high preempted): PASS",
        b0, b1
    );

    // Test 7: Missed deadline is reported without blocking
    let mut missed_lw = sched::tick_count().wrapping_sub(5);
    let t_before = sched::tick_count();
    let ok = sched::sleep_until(&mut missed_lw, 2);
    let t_after = sched::tick_count();
    assert!(!ok, "Test 7 failed: missed deadline not reported");
    assert!(t_after.wrapping_sub(t_before) <= 1, "Test 7 blocked on missed deadline");
    println!("Test 7 (missed deadline reported without blocking): PASS");

    // Test 8: Suspend & resume during sleep (before and after deadline)
    SUSP_MODE.store(1, Ordering::Release);
    SUSP_WOKE_TICK.store(0, Ordering::Release);
    let t_base = sched::tick_count();
    sched::resume(susp);
    sched::sleep(2);
    sched::suspend(susp);
    sched::sleep(5);
    sched::resume(susp);
    assert_eq!(sched::task_state(susp), TaskState::Blocked);
    assert_eq!(SUSP_WOKE_TICK.load(Ordering::Acquire), 0);
    sched::sleep(35);
    let woke1 = SUSP_WOKE_TICK.load(Ordering::Acquire);
    assert!(
        woke1.wrapping_sub(t_base) >= 30,
        "woke early: {}",
        woke1.wrapping_sub(t_base)
    );

    SUSP_MODE.store(2, Ordering::Release);
    SUSP_WOKE_TICK.store(0, Ordering::Release);
    sched::resume(susp);
    sched::sleep(2);
    sched::suspend(susp);
    sched::sleep(20);
    sched::resume(susp);
    assert_ne!(SUSP_WOKE_TICK.load(Ordering::Acquire), 0);
    println!("Test 8 (suspend/resume before & after sleep deadline): PASS");

    arch::stop_systick();
    println!("Stage 4 (time, delay list, sleep/sleep_until): PASS");
    arch::exit_qemu(true);
}

pub fn run() -> ! {
    let sup = sched::create_task(STACK_SUP.take(), supervisor_task, 0, 2);
    let w0 = sched::create_suspended(STACK_W0.take(), same_tick_worker, 3, 3);
    let w1 = sched::create_suspended(STACK_W1.take(), same_tick_worker, 7, 7);
    let w2 = sched::create_suspended(STACK_W2.take(), same_tick_worker, 12, 12);
    let busy = sched::create_suspended(STACK_BUSY.take(), busy_low_task, 0, 20);
    let susp = sched::create_suspended(STACK_SUSP.take(), susp_sleeper_task, 0, 1);

    crit::with_crit(|cs| {
        // SAFETY: Single-threaded init before `sched::start()`.
        *unsafe { IDS.get_mut(cs) } = Stage4Ids {
            sup,
            w0,
            w1,
            w2,
            busy,
            susp,
        };
    });

    sched::start();
}
