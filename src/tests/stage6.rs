use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use ferros::arch;
use ferros::config;
use ferros::kernel::crit::{self, SyncCell};
use ferros::kernel::sched;
use ferros::kernel::task::StaticStack;
use ferros::kernel::time;
use ferros::kernel::timer::{self, TimerError, TimerHandle, TimerMode};
use ferros::println;

static STACK_SUP: StaticStack<3072> = StaticStack::new();

static CB_COUNT: AtomicU32 = AtomicU32::new(0);
static CB_TICK: AtomicU32 = AtomicU32::new(0);
static FIRST_TICK: AtomicU32 = AtomicU32::new(0);
static LAST_TICK: AtomicU32 = AtomicU32::new(0);
static SELF_STAGE: AtomicU32 = AtomicU32::new(0);
static SLOW_DONE: AtomicU32 = AtomicU32::new(0);
static ISR_HANDLE_SLOT: SyncCell<Option<TimerHandle>> = SyncCell::new(None);
static ISR_OP: AtomicU32 = AtomicU32::new(0);
static CANCEL_HANDLE: SyncCell<Option<TimerHandle>> = SyncCell::new(None);
static CANCEL_RAN: AtomicU32 = AtomicU32::new(0);
static SWEEP_FIRED: AtomicU32 = AtomicU32::new(0);
static SWEEP_HANDLE: SyncCell<Option<TimerHandle>> = SyncCell::new(None);

struct OrderLog {
    buf: [u8; 8],
    len: usize,
}
static ORDER: SyncCell<OrderLog> = SyncCell::new(OrderLog { buf: [0; 8], len: 0 });
fn order_clear() {
    crit::with_crit(|cs| unsafe { ORDER.get_mut(cs).len = 0 });
}
fn order_push(v: u8) {
    crit::with_crit(|cs| {
        let o = unsafe { ORDER.get_mut(cs) };
        if o.len < o.buf.len() {
            o.buf[o.len] = v;
            o.len += 1;
        }
    });
}
fn order_eq(exp: &[u8]) -> bool {
    crit::with_crit(|cs| {
        let o = unsafe { ORDER.get_mut(cs) };
        &o.buf[..o.len] == exp
    })
}

fn oneshot_cb(_h: TimerHandle, _arg: usize) {
    CB_COUNT.fetch_add(1, Ordering::AcqRel);
    CB_TICK.store(sched::tick_count(), Ordering::Release);
}

fn periodic_1000_cb(_h: TimerHandle, _arg: usize) {
    let c = CB_COUNT.fetch_add(1, Ordering::AcqRel) + 1;
    let now = sched::tick_count();
    if c == 1 {
        FIRST_TICK.store(now, Ordering::Release);
    }
    if c == 1000 {
        LAST_TICK.store(now, Ordering::Release);
    }
}

fn order_cb(_h: TimerHandle, arg: usize) {
    order_push(arg as u8);
}

fn cancel_cb(_h: TimerHandle, _arg: usize) {
    CANCEL_RAN.fetch_add(1, Ordering::AcqRel);
}

fn self_ops_cb(h: TimerHandle, _arg: usize) {
    let st = SELF_STAGE.fetch_add(1, Ordering::AcqRel) + 1;
    match st {
        1 => {
            // Restart own one-shot timer
            timer::start(h).unwrap();
        }
        2 => {
            // Stop own timer
            timer::stop(h).unwrap();
        }
        3 => {
            // Delete own timer
            timer::delete(h).unwrap();
        }
        _ => {}
    }
}

fn slow_periodic_cb(h: TimerHandle, _arg: usize) {
    let c = CB_COUNT.fetch_add(1, Ordering::AcqRel) + 1;
    let now = sched::tick_count();
    if c == 1 {
        FIRST_TICK.store(now, Ordering::Release);
        // Busy-spin 7 ticks so a 2-tick periodic timer misses ~3 expiries!
        let t0 = now;
        while sched::tick_count().wrapping_sub(t0) < 7 {
            core::hint::spin_loop();
        }
    } else if c == 3 {
        LAST_TICK.store(now, Ordering::Release);
        timer::stop(h).unwrap();
        SLOW_DONE.store(1, Ordering::Release);
    }
}

#[cfg(feature = "test-timer-block-cb")]
fn blocking_cb(_h: TimerHandle, _arg: usize) {
    sched::sleep(1);
}

fn sweep_cb(_h: TimerHandle, _arg: usize) {
    SWEEP_FIRED.fetch_add(1, Ordering::AcqRel);
}

fn irq0_timer_handler() {
    let h = crit::with_crit(|cs| unsafe { *ISR_HANDLE_SLOT.get_mut(cs) }).unwrap();
    match ISR_OP.load(Ordering::Acquire) {
        1 => timer::start_from_isr(h).unwrap(),
        2 => timer::reset_from_isr(h).unwrap(),
        3 => timer::stop_from_isr(h).unwrap(),
        _ => {}
    }
}

/// Longest delay tried by the cancel sweeps. They stop by themselves once the
/// callback has started; the LX106 needs more cycles to get there.
const SWEEP_MAX: u32 = if cfg!(target_arch = "arm") { 200 } else { 6000 };

static BETWEEN_HITS: AtomicU32 = AtomicU32::new(0);
static WAS_BETWEEN: AtomicU32 = AtomicU32::new(0);
static SWEEP_DELAY: AtomicU32 = AtomicU32::new(0);
static SWEEP_BEFORE_SLEEP: AtomicU32 = AtomicU32::new(0);
static SWEEP_AFTER_SLEEP: AtomicU32 = AtomicU32::new(0);

fn timer0_cancel_isr() {
    let h = crit::with_crit(|cs| unsafe { *CANCEL_HANDLE.get_mut(cs) });
    if let Some(handle) = h {
        if timer::is_pending_run(handle) {
            WAS_BETWEEN.store(1, Ordering::Release);
            BETWEEN_HITS.fetch_add(1, Ordering::AcqRel);
        }
        let _ = timer::stop_from_isr(handle);
    }
}

fn timer0_reset_cancel_isr() {
    let h = crit::with_crit(|cs| unsafe { *CANCEL_HANDLE.get_mut(cs) });
    if let Some(handle) = h {
        if timer::is_pending_run(handle) {
            WAS_BETWEEN.store(1, Ordering::Release);
            BETWEEN_HITS.fetch_add(1, Ordering::AcqRel);
        }
        let _ = timer::reset_from_isr(handle);
    }
}

fn arm_sweep_cb(_h: TimerHandle, _arg: usize) {
    let d = SWEEP_DELAY.load(Ordering::Acquire);
    arch::arm_timer0_oneshot(d);
}

fn timer0_sweep_start_isr() {
    if timer::is_task_sleeping() {
        SWEEP_AFTER_SLEEP.fetch_add(1, Ordering::AcqRel);
    } else {
        SWEEP_BEFORE_SLEEP.fetch_add(1, Ordering::AcqRel);
    }
    let h = crit::with_crit(|cs| unsafe { *SWEEP_HANDLE.get_mut(cs) });
    if let Some(handle) = h {
        let _ = timer::start_from_isr(handle);
    }
}

extern "C" fn supervisor_task(_arg: usize) -> ! {
    let reload = (config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1;
    arch::init_systick(reload);

    // Initialize timers AFTER scheduler has started (must be safe!)
    timer::init();
    timer::init(); // idempotent

    #[cfg(feature = "test-timer-block-cb")]
    {
        let h = timer::create(2, TimerMode::OneShot, blocking_cb, 0).unwrap();
        timer::start(h).unwrap();
        sched::sleep(10);
    }

    // One-shot fires exactly once and is never early
    CB_COUNT.store(0, Ordering::Release);
    let h1 = timer::create(10, TimerMode::OneShot, oneshot_cb, 0).unwrap();
    let t0 = sched::tick_count();
    timer::start(h1).unwrap();
    sched::sleep(20);
    assert_eq!(CB_COUNT.load(Ordering::Acquire), 1);
    assert!(CB_TICK.load(Ordering::Acquire).wrapping_sub(t0) >= 10);
    timer::delete(h1).unwrap();
    println!("Test 2 (one-shot fires once, never early): PASS");

    // Test 3: Periodic 1,000 expiries with no drift
    CB_COUNT.store(0, Ordering::Release);
    let hp = timer::create(2, TimerMode::Periodic, periodic_1000_cb, 0).unwrap();
    timer::start(hp).unwrap();
    while CB_COUNT.load(Ordering::Acquire) < 1000 {
        sched::sleep(5);
    }
    timer::stop(hp).unwrap();
    timer::delete(hp).unwrap();
    let span = LAST_TICK
        .load(Ordering::Acquire)
        .wrapping_sub(FIRST_TICK.load(Ordering::Acquire));
    assert_eq!(span, 999 * 2, "periodic timer drifted: {}", span);
    println!("Test 3 (periodic 1000 expiries, span={} ticks, 0 drift): PASS", span);

    // Test 4: Same-tick timers run in FIFO insertion order
    order_clear();
    let (ta, tb, tc) = crit::with_crit(|_| {
        let a = timer::create(10, TimerMode::OneShot, order_cb, b'A' as usize).unwrap();
        let b = timer::create(10, TimerMode::OneShot, order_cb, b'B' as usize).unwrap();
        let c = timer::create(10, TimerMode::OneShot, order_cb, b'C' as usize).unwrap();
        timer::start(a).unwrap();
        timer::start(b).unwrap();
        timer::start(c).unwrap();
        (a, b, c)
    });
    sched::sleep(15);
    assert!(order_eq(b"ABC"), "same-tick timer order mismatch");
    timer::delete(ta).unwrap();
    timer::delete(tb).unwrap();
    timer::delete(tc).unwrap();
    println!("Test 4 (same-tick timers run in FIFO order [A,B,C]): PASS");

    // Test 5: Starting a sooner timer wakes timer task early
    CB_COUNT.store(0, Ordering::Release);
    let h_long = timer::create(1000, TimerMode::OneShot, oneshot_cb, 0).unwrap();
    let h_short = timer::create(5, TimerMode::OneShot, oneshot_cb, 0).unwrap();
    timer::start(h_long).unwrap();
    sched::sleep(2); // timer_task is now sleeping until t + 1001
    let ts0 = sched::tick_count();
    timer::start(h_short).unwrap();
    sched::sleep(10);
    assert_eq!(CB_COUNT.load(Ordering::Acquire), 1);
    assert!(CB_TICK.load(Ordering::Acquire).wrapping_sub(ts0) < 20);
    timer::delete(h_long).unwrap();
    timer::delete(h_short).unwrap();
    println!("Test 5 (starting sooner timer wakes timer task early): PASS");

    // Test 6: stop, reset, change_period before expiry, and stop after expiry before cb
    CB_COUNT.store(0, Ordering::Release);
    let h6 = timer::create(10, TimerMode::OneShot, oneshot_cb, 0).unwrap();
    timer::start(h6).unwrap();
    sched::sleep(3);
    timer::stop(h6).unwrap();
    sched::sleep(15);
    assert_eq!(CB_COUNT.load(Ordering::Acquire), 0);

    timer::start(h6).unwrap();
    sched::sleep(5);
    timer::reset(h6).unwrap();
    sched::sleep(7);
    assert_eq!(CB_COUNT.load(Ordering::Acquire), 0, "reset did not extend deadline");
    sched::sleep(6);
    assert_eq!(CB_COUNT.load(Ordering::Acquire), 1);

    CB_COUNT.store(0, Ordering::Release);
    timer::change_period(h6, 5).unwrap();
    timer::start(h6).unwrap();
    sched::sleep(8);
    assert_eq!(CB_COUNT.load(Ordering::Acquire), 1);
    timer::delete(h6).unwrap();

    // Stop after expiry (1-cycle sweep between pop_due and cb!)
    let hc = timer::create(3, TimerMode::OneShot, cancel_cb, 0).unwrap();
    crit::with_crit(|cs| unsafe { *CANCEL_HANDLE.get_mut(cs) = Some(hc) });
    arch::init_timer0(timer0_cancel_isr);
    let me = sched::current_task();
    sched::set_priority(me, 1); // higher than timer_task (prio 2)
    BETWEEN_HITS.store(0, Ordering::Release);
    for d in 1..=SWEEP_MAX {
        let _ = timer::stop(hc);
        CANCEL_RAN.store(0, Ordering::Release);
        WAS_BETWEEN.store(0, Ordering::Release);
        let exp = sched::tick_count().wrapping_add(4);
        timer::start(hc).unwrap();
        while time::tick_lt(sched::tick_count(), exp) {
            core::hint::spin_loop();
        }
        arch::arm_timer0_oneshot(d);
        sched::set_priority(me, 10);
        sched::sleep(2);
        sched::set_priority(me, 1);
        if WAS_BETWEEN.load(Ordering::Acquire) != 0 {
            assert_eq!(
                CANCEL_RAN.load(Ordering::Acquire),
                0,
                "Test 6 failed at d={}: cancelled expired timer callback ran!",
                d
            );
        } else if CANCEL_RAN.load(Ordering::Acquire) != 0 {
            // Sweep has reached past `should_run` (callback already started).
            break;
        }
    }
    let stop_between = BETWEEN_HITS.load(Ordering::Acquire);
    assert!(stop_between > 0, "stop sweep never hit between pop_due and cb");

    // Reset after expiry (1-cycle sweep): must cancel old run and never fire early
    arch::init_timer0(timer0_reset_cancel_isr);
    BETWEEN_HITS.store(0, Ordering::Release);
    for d in 1..=SWEEP_MAX {
        let _ = timer::stop(hc);
        CANCEL_RAN.store(0, Ordering::Release);
        WAS_BETWEEN.store(0, Ordering::Release);
        let exp2 = sched::tick_count().wrapping_add(4);
        timer::start(hc).unwrap();
        while time::tick_lt(sched::tick_count(), exp2) {
            core::hint::spin_loop();
        }
        arch::arm_timer0_oneshot(d);
        sched::set_priority(me, 10);
        sched::sleep(1); // new deadline is 3+1=4 ticks away; old run must NOT fire!
        sched::set_priority(me, 1);
        if WAS_BETWEEN.load(Ordering::Acquire) != 0 {
            assert_eq!(
                CANCEL_RAN.load(Ordering::Acquire),
                0,
                "Test 6 failed at d={}: reset expired timer ran old callback!",
                d
            );
        } else if CANCEL_RAN.load(Ordering::Acquire) != 0 {
            // Sweep has reached past `should_run` (callback already started).
            break;
        }
    }
    let reset_between = BETWEEN_HITS.load(Ordering::Acquire);
    assert!(reset_between > 0, "reset sweep never hit between pop_due and cb");
    timer::delete(hc).unwrap();
    println!(
        "Test 6 (stop/reset/change_period, stop_between={}, reset_between={}): PASS",
        stop_between, reset_between
    );

    // Test 7: Callback restarts, stops, and deletes its own timer
    SELF_STAGE.store(0, Ordering::Release);
    let hs = timer::create(3, TimerMode::OneShot, self_ops_cb, 0).unwrap();
    timer::start(hs).unwrap();
    sched::sleep(12); // fires once (restarts), fires twice (stops)
    assert_eq!(SELF_STAGE.load(Ordering::Acquire), 2);
    timer::start(hs).unwrap(); // fires third time -> deletes itself
    sched::sleep(8);
    assert_eq!(SELF_STAGE.load(Ordering::Acquire), 3);
    assert_eq!(timer::start(hs), Err(TimerError::InvalidHandle));
    println!("Test 7 (callback restarts/stops/deletes own timer): PASS");

    // Test 8: Slow callback causes missed expiries; count & schedule preserved
    CB_COUNT.store(0, Ordering::Release);
    SLOW_DONE.store(0, Ordering::Release);
    timer::reset_missed_expiries();
    let h_slow = timer::create(2, TimerMode::Periodic, slow_periodic_cb, 0).unwrap();
    timer::start(h_slow).unwrap();
    while SLOW_DONE.load(Ordering::Acquire) == 0 {
        sched::sleep(2);
    }
    let missed = timer::missed_expiries();
    assert_eq!(missed, 2, "expected 2 missed expiries, got {}", missed);
    let f = FIRST_TICK.load(Ordering::Acquire);
    let l = LAST_TICK.load(Ordering::Acquire);
    assert_eq!((l.wrapping_sub(f)) % 2, 0, "schedule phase drifted");
    timer::delete(h_slow).unwrap();

    // Also test 10,000 missed expiries (O(1) division catch-up)
    timer::reset_missed_expiries();
    CB_COUNT.store(0, Ordering::Release);
    let h_10k = timer::create(1, TimerMode::Periodic, oneshot_cb, 0).unwrap();
    let t_now = sched::tick_count();
    timer::start(h_10k).unwrap();
    sched::sleep(2); // fires once
    crit::with_crit(|_| {
        // Jump tick counter ahead by 10,000 ticks
        sched::set_tick_count(sched::tick_count().wrapping_add(10_000));
    });
    sched::sleep(2);
    timer::stop(h_10k).unwrap();
    timer::delete(h_10k).unwrap();
    let missed_10k = timer::missed_expiries();
    let _ = t_now;
    assert!(missed_10k >= 9_999, "10k catch-up failed: {}", missed_10k);
    println!(
        "Test 8 (slow callback missed={}, 10k catch-up missed={}): PASS",
        missed, missed_10k
    );

    // Test 9: Start, stop, reset from ISR + 1-cycle sweep against timer task sleep
    CB_COUNT.store(0, Ordering::Release);
    let hi = timer::create(6, TimerMode::OneShot, oneshot_cb, 0).unwrap();
    crit::with_crit(|cs| unsafe { *ISR_HANDLE_SLOT.get_mut(cs) = Some(hi) });
    arch::register_irq0(irq0_timer_handler);
    ISR_OP.store(1, Ordering::Release);
    arch::pend_irq0();
    sched::sleep(3);
    ISR_OP.store(2, Ordering::Release);
    arch::pend_irq0();
    sched::sleep(4);
    assert_eq!(CB_COUNT.load(Ordering::Acquire), 0);
    sched::sleep(5);
    assert_eq!(CB_COUNT.load(Ordering::Acquire), 1);

    CB_COUNT.store(0, Ordering::Release);
    ISR_OP.store(1, Ordering::Release);
    arch::pend_irq0();
    sched::sleep(2);
    ISR_OP.store(3, Ordering::Release);
    arch::pend_irq0();
    sched::sleep(10);
    assert_eq!(CB_COUNT.load(Ordering::Acquire), 0);
    timer::delete(hi).unwrap();

    // 1-cycle sweep: arm Timer0A from INSIDE a timer callback (`arm_sweep_cb`),
    // so the interrupt lands while timer_task is on its way to sleep!
    let h_arm = timer::create(1, TimerMode::OneShot, arm_sweep_cb, 0).unwrap();
    let h_sw = timer::create(1, TimerMode::OneShot, sweep_cb, 0).unwrap();
    crit::with_crit(|cs| unsafe { *SWEEP_HANDLE.get_mut(cs) = Some(h_sw) });
    arch::init_timer0(timer0_sweep_start_isr);
    SWEEP_BEFORE_SLEEP.store(0, Ordering::Release);
    SWEEP_AFTER_SLEEP.store(0, Ordering::Release);
    for d in 1..=(SWEEP_MAX + 50) {
        SWEEP_FIRED.store(0, Ordering::Release);
        SWEEP_DELAY.store(d, Ordering::Release);
        timer::start(h_arm).unwrap();
        sched::sleep(5);
        assert_eq!(SWEEP_FIRED.load(Ordering::Acquire), 1, "missed timer start at d={}", d);
    }
    let before_sl = SWEEP_BEFORE_SLEEP.load(Ordering::Acquire);
    let after_sl = SWEEP_AFTER_SLEEP.load(Ordering::Acquire);
    assert!(before_sl > 0 && after_sl > 0, "sweep did not hit both before ({}) and after ({}) sleep", before_sl, after_sl);
    timer::delete(h_arm).unwrap();
    timer::delete(h_sw).unwrap();
    println!(
        "Test 9 (ISR start/stop/reset & sweep before={}, after={}): PASS",
        before_sl, after_sl
    );

    // Test 10: Pool full + old handle after slot reuse
    let mut pool: [Option<TimerHandle>; config::MAX_TIMERS] = [None; config::MAX_TIMERS];
    for i in 0..config::MAX_TIMERS {
        pool[i] = Some(timer::create(10, TimerMode::OneShot, oneshot_cb, 0).unwrap());
    }
    assert_eq!(
        timer::create(10, TimerMode::OneShot, oneshot_cb, 0),
        Err(TimerError::PoolFull)
    );
    let old_h = pool[0].unwrap();
    timer::delete(old_h).unwrap();
    let new_h = timer::create(10, TimerMode::OneShot, oneshot_cb, 0).unwrap();
    assert_eq!(timer::start(old_h), Err(TimerError::InvalidHandle));
    assert_eq!(timer::stop(old_h), Err(TimerError::InvalidHandle));
    assert_eq!(timer::delete(old_h), Err(TimerError::InvalidHandle));
    timer::delete(new_h).unwrap();
    for i in 1..config::MAX_TIMERS {
        timer::delete(pool[i].unwrap()).unwrap();
    }
    println!("Test 10 (pool full & stale handle rejected): PASS");

    // Test 11: Timers across u32::MAX wrap
    CB_COUNT.store(0, Ordering::Release);
    sched::set_tick_count(u32::MAX - 10);
    let hw1 = timer::create(20, TimerMode::OneShot, oneshot_cb, 0).unwrap();
    let hw2 = timer::create(8, TimerMode::Periodic, oneshot_cb, 0).unwrap();
    timer::start(hw1).unwrap();
    timer::start(hw2).unwrap();
    sched::sleep(30);
    timer::stop(hw2).unwrap();
    timer::delete(hw1).unwrap();
    timer::delete(hw2).unwrap();
    assert!(CB_COUNT.load(Ordering::Acquire) >= 4);
    assert!(sched::tick_count() < 1000);
    println!("Test 11 (timers across u32::MAX wrap): PASS");

    arch::stop_systick();
    println!("Stage 6 (software timers): PASS");
    arch::exit_qemu(true);
}

pub fn run() -> ! {
    // Note: timer::init() is intentionally called inside `supervisor_task`
    // AFTER `sched::start()` to verify post-start initialization is safe.
    let _sup = sched::create_task(STACK_SUP.take(), supervisor_task, 0, 1);
    sched::start();
}
