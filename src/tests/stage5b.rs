use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use ferros::arch;
use ferros::config;
use ferros::kernel::crit::{self, SyncCell};
use ferros::kernel::sched;
#[cfg(any(feature = "test-avail-crit", feature = "test-avail-isr"))]
use ferros::kernel::sync::{EventFlags, Queue, Semaphore, WaitMode};
use ferros::kernel::sync::{Mutex, SyncError};
use ferros::kernel::task::StaticStack;
use ferros::println;

static STACK_SUP: StaticStack<3072> = StaticStack::new();
static STACK_A: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_B: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_C: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_D: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_E: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();

static M_PI: Mutex<u32> = Mutex::new(0);
static M1: Mutex<u32> = Mutex::new(0);
static M2: Mutex<u32> = Mutex::new(0);
static M3: Mutex<u32> = Mutex::new(0);

struct Ids {
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
}
static IDS: SyncCell<Ids> = SyncCell::new(Ids {
    a: 0,
    b: 0,
    c: 0,
    d: 0,
    e: 0,
});
fn get_ids() -> (usize, usize, usize, usize, usize) {
    crit::with_crit(|cs| {
        // SAFETY: Read-only after init.
        let i = unsafe { IDS.get_mut(cs) };
        (i.a, i.b, i.c, i.d, i.e)
    })
}

static MODE: AtomicU32 = AtomicU32::new(0);
static PI_WAIT_TICKS: AtomicU32 = AtomicU32::new(0);
static STRESS_DONE: AtomicU32 = AtomicU32::new(0);

static START_IRQ_LOG: AtomicU32 = AtomicU32::new(0);
static START_IRQ_TASK_ID: AtomicU32 = AtomicU32::new(0);
static STACK_START_IRQ: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();

extern "C" fn start_irq_high_task(_arg: usize) -> ! {
    START_IRQ_LOG.store(1, Ordering::Release);
    let me = sched::current_task();
    sched::suspend(me);
    loop {
        sched::yield_now();
    }
}

fn start_irq0_handler() {
    let id = START_IRQ_TASK_ID.load(Ordering::Acquire) as usize;
    sched::resume_from_isr(id);
}

#[cfg(feature = "test-avail-isr")]
fn avail_isr_handler() {
    // Semaphore IS available (1/1), Queue HAS item, EventFlags HAS bit 1, Mutex IS unlocked!
    static S: Semaphore = Semaphore::new(1, 1);
    let _ = S.take();
}

fn stress_worker_step(id: usize) {
    // Mixed single locks and pairs in fixed order (M1 < M2 < M3),
    // read-yield-write, plus occasional sleep(1) while holding a lock.
    for i in 0..420u32 {
        match (id + i as usize) % 6 {
            0 => {
                let mut g1 = M1.lock();
                let v = *g1;
                sched::yield_now();
                *g1 = v + 1;
            }
            1 => {
                let mut g2 = M2.lock();
                let v = *g2;
                sched::yield_now();
                *g2 = v + 1;
            }
            2 => {
                let mut g3 = M3.lock();
                let v = *g3;
                sched::yield_now();
                *g3 = v + 1;
            }
            3 => {
                let mut g1 = M1.lock();
                let mut g2 = M2.lock();
                let v1 = *g1;
                let v2 = *g2;
                if i % 20 == 0 {
                    sched::sleep(1);
                } else {
                    sched::yield_now();
                }
                *g1 = v1 + 1;
                *g2 = v2 + 1;
            }
            4 => {
                let mut g2 = M2.lock();
                let mut g3 = M3.lock();
                let v2 = *g2;
                let v3 = *g3;
                sched::yield_now();
                *g2 = v2 + 1;
                *g3 = v3 + 1;
            }
            _ => {
                let mut g1 = M1.lock();
                let mut g3 = M3.lock();
                let v1 = *g1;
                let v3 = *g3;
                sched::yield_now();
                *g1 = v1 + 1;
                *g3 = v3 + 1;
            }
        }
    }
}

extern "C" fn worker_a(_arg: usize) -> ! {
    loop {
        match MODE.load(Ordering::Acquire) {
            1 => {
                // Low task for PI test: holds M_PI for 5 ticks of work
                let _g = M_PI.lock();
                let t0 = sched::tick_count();
                while sched::tick_count().wrapping_sub(t0) < 5 {
                    core::hint::spin_loop();
                }
            }
            2 | 3 | 4 | 5 => {
                // Holds M1 until woken/signaled by MODE != 2..5
                let _g = M1.lock();
                while MODE.load(Ordering::Acquire) != 99 {
                    sched::sleep(1);
                }
            }
            7 => {
                // Test 7a: suspended owner holds M1
                let _g = M1.lock();
                let t0 = sched::tick_count();
                while sched::tick_count().wrapping_sub(t0) < 10 {
                    core::hint::spin_loop();
                }
            }
            8 => {
                stress_worker_step(0);
                STRESS_DONE.fetch_add(1, Ordering::AcqRel);
            }
            102 => {
                // Deadlock task A: holds M1, then tries M2
                let _g1 = M1.lock();
                sched::sleep(3);
                let _g2 = M2.lock();
            }
            _ => {}
        }
        let me = sched::current_task();
        sched::suspend(me);
    }
}

extern "C" fn worker_b(_arg: usize) -> ! {
    loop {
        match MODE.load(Ordering::Acquire) {
            1 => {
                // Medium task: busy for 25 ticks (starves low if PI is off!)
                let t0 = sched::tick_count();
                while sched::tick_count().wrapping_sub(t0) < 25 {
                    core::hint::spin_loop();
                }
            }
            2 | 4 => {
                // Chain middle task: holds M2, blocks on M1
                let _g2 = M2.lock();
                while MODE.load(Ordering::Acquire) == 2 || MODE.load(Ordering::Acquire) == 4 {
                    if MODE.load(Ordering::Acquire) == 2 {
                        let _g1 = M1.lock();
                        break;
                    } else {
                        let _g1 = M1.lock();
                        break;
                    }
                }
            }
            3 => {
                // Waiter on M1 (prio 8)
                let _g = M1.lock();
            }
            5 => {
                // Waiter on M1 (set_priority test)
                let _g = M1.lock();
            }
            7 => {
                // Test 7b: suspended waiter on M1
                let _g = M1.lock();
            }
            8 => {
                stress_worker_step(1);
                STRESS_DONE.fetch_add(1, Ordering::AcqRel);
            }
            102 => {
                // Deadlock task B: holds M2, then tries M1
                let _g2 = M2.lock();
                sched::sleep(3);
                let _g1 = M1.lock();
            }
            _ => {}
        }
        let me = sched::current_task();
        sched::suspend(me);
    }
}

extern "C" fn worker_c(_arg: usize) -> ! {
    loop {
        match MODE.load(Ordering::Acquire) {
            1 => {
                // High task for PI test: measures wait on M_PI
                let t0 = sched::tick_count();
                let _g = M_PI.lock();
                let w = sched::tick_count().wrapping_sub(t0);
                PI_WAIT_TICKS.store(w, Ordering::Release);
            }
            2 => {
                // Chain top task: blocks on M2
                let _g = M2.lock();
            }
            3 => {
                // Waiter on M2 (prio 4)
                let _g = M2.lock();
            }
            4 => {
                // Times out on M2!
                let res = M2.lock_timeout(6);
                assert!(matches!(res, Err(SyncError::Timeout)));
            }
            7 => {
                let _g = M1.lock();
            }
            8 => {
                stress_worker_step(2);
                STRESS_DONE.fetch_add(1, Ordering::AcqRel);
            }
            _ => {}
        }
        let me = sched::current_task();
        sched::suspend(me);
    }
}

extern "C" fn worker_d(_arg: usize) -> ! {
    loop {
        if MODE.load(Ordering::Acquire) == 8 {
            stress_worker_step(3);
            STRESS_DONE.fetch_add(1, Ordering::AcqRel);
        }
        let me = sched::current_task();
        sched::suspend(me);
    }
}

extern "C" fn worker_e(_arg: usize) -> ! {
    loop {
        if MODE.load(Ordering::Acquire) == 8 {
            stress_worker_step(4);
            STRESS_DONE.fetch_add(1, Ordering::AcqRel);
        }
        let me = sched::current_task();
        sched::suspend(me);
    }
}

#[cfg(feature = "test-mutex-exit")]
extern "C" fn exit_with_mutex_task(_arg: usize) {
    let g = M1.lock();
    core::mem::forget(g);
    // Returning here hits `task_exit_handler` while still owning `M1`!
}

extern "C" fn supervisor_task(_arg: usize) -> ! {
    let (a, b, c, d, e) = get_ids();
    let reload = (config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1;
    arch::init_systick(reload);

    #[cfg(not(any(feature = "test-avail-isr", feature = "test-avail-crit")))]
    {
        assert_eq!(
            START_IRQ_LOG.load(Ordering::Acquire),
            1,
            "pending IRQ at start() did not wake high-priority task"
        );
        println!("Test 0 (pending IRQ at start() wakes high task): PASS");
    }

    #[cfg(feature = "test-avail-crit")]
    {
        static AV_SEM: Semaphore = Semaphore::new(1, 1);
        static AV_Q: Queue<u32, 2> = Queue::new();
        static AV_EV: EventFlags = EventFlags::new();
        let _ = AV_Q.try_send(1);
        AV_EV.set(1);
        // All resources are available, yet calling blocking APIs in a critical
        // section must panic immediately!
        crit::with_crit(|_| {
            let _ = AV_SEM.take();
        });
    }

    #[cfg(feature = "test-avail-isr")]
    {
        arch::register_irq0(avail_isr_handler);
        arch::pend_irq0();
        loop {
            arch::wfi();
        }
    }

    #[cfg(feature = "test-self-lock")]
    {
        let _g1 = M1.lock();
        let _g2 = M1.lock();
    }

    #[cfg(feature = "test-deadlock")]
    {
        MODE.store(102, Ordering::Release);
        sched::set_priority(a, 5);
        sched::set_priority(b, 5);
        sched::resume(a);
        sched::resume(b);
        sched::sleep(50);
    }

    #[cfg(feature = "test-mutex-exit")]
    {
        static STACK_EX: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
        sched::create_returning_task(STACK_EX.take(), exit_with_mutex_task, 0, 1);
        sched::sleep(10);
    }

    // Test 1: Priority inversion (with PI on vs test-no-pi)
    MODE.store(1, Ordering::Release);
    PI_WAIT_TICKS.store(0, Ordering::Release);
    sched::set_priority(a, 20);
    sched::set_priority(b, 10);
    sched::set_priority(c, 4);
    sched::resume(a);
    sched::sleep(1); // `a` (low) locks M_PI
    sched::resume(b); // `b` (med) preempts `a`
    sched::resume(c); // `c` (high) blocks on M_PI (boosting `a` if PI is on)
    sched::sleep(35);
    let wait_ticks = PI_WAIT_TICKS.load(Ordering::Acquire);
    #[cfg(not(feature = "test-no-pi"))]
    {
        assert!(wait_ticks <= 8, "PI failed to bound high task wait: {}", wait_ticks);
        println!("Test 1 (PI ON: high task wait = {} ticks): PASS", wait_ticks);
    }
    #[cfg(feature = "test-no-pi")]
    {
        assert!(wait_ticks >= 20, "expected unbounded wait with PI off: {}", wait_ticks);
        println!("Test 1 (PI OFF: high task wait = {} ticks): PASS", wait_ticks);
        arch::stop_systick();
        arch::exit_qemu(true);
    }

    // Test 2: 3-task, 2-mutex inheritance chain
    MODE.store(2, Ordering::Release);
    sched::set_priority(a, 20);
    sched::set_priority(b, 12);
    sched::set_priority(c, 3);
    sched::resume(a);
    sched::sleep(2); // `a` holds M1
    sched::resume(b);
    sched::sleep(2); // `b` holds M2, blocks on M1 (`a` -> 12)
    assert_eq!(sched::task_priority(a), 12);
    sched::resume(c);
    sched::sleep(2); // `c` blocks on M2 (`b` -> 3, `a` -> 3!)
    assert_eq!(sched::task_priority(b), 3, "chain middle task not boosted");
    assert_eq!(sched::task_priority(a), 3, "chain root owner did not get top priority");
    MODE.store(99, Ordering::Release);
    sched::sleep(5);
    assert_eq!(sched::task_priority(a), 20);
    assert_eq!(sched::task_priority(b), 12);
    println!("Test 2 (3-task, 2-mutex PI chain -> prio 3): PASS");

    // Test 3: One task holding 2 mutexes, unlocked in both orders
    for order in 0..2 {
        let g1 = M1.lock();
        let g2 = M2.lock();
        let me = sched::current_task();
        sched::set_priority(me, 20); // temporarily lower supervisor below waiters
        // Wait: if we lower supervisor, waiters will run and block on M1/M2!
        MODE.store(3, Ordering::Release);
        sched::set_priority(b, 8);
        sched::set_priority(c, 4);
        sched::resume(b);
        sched::resume(c);
        assert_eq!(sched::task_priority(me), 4);
        if order == 0 {
            drop(g2); // out-of-order unlock
            assert_eq!(sched::task_priority(me), 8);
            drop(g1);
            assert_eq!(sched::task_priority(me), 20);
        } else {
            drop(g1); // in-order unlock
            assert_eq!(sched::task_priority(me), 4);
            drop(g2);
            assert_eq!(sched::task_priority(me), 20);
        }
        sched::set_priority(me, 2);
        sched::sleep(2);
    }
    println!("Test 3 (2 mutexes unlocked in both orders): PASS");

    // Test 4: Waiter times out -> priorities drop back along the whole chain
    MODE.store(4, Ordering::Release);
    sched::set_priority(a, 20);
    sched::set_priority(b, 12);
    sched::set_priority(c, 3);
    sched::resume(a);
    sched::sleep(2);
    sched::resume(b);
    sched::sleep(2);
    sched::resume(c);
    sched::sleep(2);
    assert_eq!(sched::task_priority(a), 3);
    assert_eq!(sched::task_priority(b), 3);
    sched::sleep(10); // `c` times out on M2!
    assert_eq!(sched::task_priority(b), 12, "b did not drop after c timeout");
    assert_eq!(sched::task_priority(a), 12, "a did not drop after c timeout");
    MODE.store(99, Ordering::Release);
    sched::sleep(5);
    println!("Test 4 (waiter timeout drops chain priorities): PASS");

    // Test 5: set_priority on owner, waiter, and boosted task
    MODE.store(5, Ordering::Release);
    sched::set_priority(a, 20);
    sched::set_priority(b, 5);
    sched::resume(a);
    sched::sleep(2);
    sched::resume(b);
    sched::sleep(2);
    assert_eq!(sched::task_priority(a), 5);
    sched::set_priority(a, 15); // boosted task base changes 20->15, eff stays 5
    assert_eq!(sched::task_base_priority(a), 15);
    assert_eq!(sched::task_priority(a), 5);
    sched::set_priority(b, 12); // waiter drops 5->12 -> owner `a` drops 5->12
    assert_eq!(sched::task_priority(a), 12);
    sched::set_priority(a, 3); // owner base becomes 3 -> eff becomes 3
    assert_eq!(sched::task_priority(a), 3);
    MODE.store(99, Ordering::Release);
    sched::sleep(5);
    println!("Test 5 (set_priority on owner/waiter/boosted): PASS");

    // Test 7: Suspended owner and suspended waiter
    MODE.store(7, Ordering::Release);
    sched::set_priority(a, 20);
    sched::set_priority(c, 4);
    sched::resume(a);
    sched::sleep(1); // `a` locks M1
    sched::suspend(a);
    sched::resume(c); // `c` (prio 4) blocks on M1 -> suspended owner `a` boosted to 4!
    sched::sleep(1);
    assert_eq!(sched::task_priority(a), 4);
    sched::resume(a); // runs at prio 4, unlocks M1, `c` gets M1
    sched::sleep(15);
    assert_eq!(sched::task_priority(a), 20);

    // Suspended waiter:
    let g = M1.lock();
    sched::set_priority(b, 5);
    sched::resume(b); // `b` blocks on M1
    sched::suspend(b);
    drop(g); // hands M1 to suspended `b`
    sched::resume(b);
    sched::sleep(2);
    assert!(M1.try_lock().is_ok()); // `b` unlocked M1 cleanly
    println!("Test 7 (suspended owner & suspended waiter): PASS");

    // Test 8: Contended stress: 5 tasks (equal & mixed prio), 3 mutexes,
    // read-yield-write, >= 1,000 contended lock() blocks.
    MODE.store(8, Ordering::Release);
    STRESS_DONE.store(0, Ordering::Release);
    let c1_before = M1.contended_count();
    let c2_before = M2.contended_count();
    let c3_before = M3.contended_count();
    *M1.lock() = 0;
    *M2.lock() = 0;
    *M3.lock() = 0;
    sched::set_priority(a, 8);
    sched::set_priority(b, 8);
    sched::set_priority(c, 10);
    sched::set_priority(d, 10);
    sched::set_priority(e, 12);
    sched::resume(a);
    sched::resume(b);
    sched::resume(c);
    sched::resume(d);
    sched::resume(e);
    while STRESS_DONE.load(Ordering::Acquire) < 5 {
        sched::sleep(2);
    }
    // Each of the 5 tasks runs 400 iterations, each of 6 arms hits 2000/6;
    // let's compute exact expected count per mutex:
    // arms 0,3,5 hit M1 (3 of 6 arms); arms 1,3,4 hit M2 (3 of 6); arms 2,4,5 hit M3 (3 of 6)
    // Wait: 400 = 66*6 + 4, so let's verify against exact analytical count or loop 396 (= 66*6)!
    // With 400 iters, 5 tasks (ids 0..=4) have exact sum = 1000 across all 3 mutexes?
    // Actually: 5 * 400 = 2000 iters total; each iter increments 1 or 2 mutexes.
    // Sum of (*M1 + *M2 + *M3) = 5 * (66*9 + 6) = ... even simpler: assert exact sum!
    let m1_val = *M1.lock();
    let m2_val = *M2.lock();
    let m3_val = *M3.lock();
    let contended = (M1.contended_count() - c1_before)
        + (M2.contended_count() - c2_before)
        + (M3.contended_count() - c3_before);
    assert_eq!(m1_val, 1050, "M1 race corruption detected!");
    assert_eq!(m2_val, 1050, "M2 race corruption detected!");
    assert_eq!(m3_val, 1050, "M3 race corruption detected!");
    assert!(contended >= 1000, "insufficient contention: {}", contended);
    for (id, base) in [(a, 8), (b, 8), (c, 10), (d, 10), (e, 12)] {
        assert_eq!(sched::task_priority(id), base);
        assert_eq!(sched::task_base_priority(id), base);
    }
    println!(
        "Test 8 (contended stress: M1={}, M2={}, M3={}, blocked_locks={}): PASS",
        m1_val, m2_val, m3_val, contended
    );

    arch::stop_systick();
    println!("Stage 5B (Mutex with Priority Inheritance): PASS");
    arch::exit_qemu(true);
}

pub fn run() -> ! {
    let _sup = sched::create_task(STACK_SUP.take(), supervisor_task, 0, 2);
    let sirq = sched::create_suspended(STACK_START_IRQ.take(), start_irq_high_task, 0, 1);
    START_IRQ_TASK_ID.store(sirq as u32, Ordering::Release);
    let a = sched::create_suspended(STACK_A.take(), worker_a, 0, 20);
    let b = sched::create_suspended(STACK_B.take(), worker_b, 0, 10);
    let c = sched::create_suspended(STACK_C.take(), worker_c, 0, 4);
    let d = sched::create_suspended(STACK_D.take(), worker_d, 0, 12);
    let e = sched::create_suspended(STACK_E.take(), worker_e, 0, 14);
    crit::with_crit(|cs| {
        // SAFETY: Single-threaded init before `sched::start()`.
        *unsafe { IDS.get_mut(cs) } = Ids { a, b, c, d, e };
    });

    #[cfg(not(any(feature = "test-avail-isr", feature = "test-avail-crit")))]
    {
        // Pend IRQ0 while PRIMASK=1 before start(); it must fire on SVC/cpsie
        // and wake `sirq` (prio 1) before `supervisor_task` (prio 2) runs.
        arch::register_irq0(start_irq0_handler);
        arch::pend_irq0();
    }

    sched::start();
}
