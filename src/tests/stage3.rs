use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use ferros::arch;
use ferros::config;
use ferros::kernel::crit::{self, SyncCell};
use ferros::kernel::sched::{self, TaskState};
use ferros::kernel::task::StaticStack;
use ferros::println;

static STACK_SUP: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_HIGH: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_LOW: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_RR0: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_RR1: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_RR2: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_PEERA: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_PEERB: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_PREEMPT: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();

struct TaskIds {
    sup: usize,
    high: usize,
    low: usize,
    rr0: usize,
    rr1: usize,
    rr2: usize,
    peer_a: usize,
    peer_b: usize,
    preemptor: usize,
}

static IDS: SyncCell<TaskIds> = SyncCell::new(TaskIds {
    sup: 0,
    high: 0,
    low: 0,
    rr0: 0,
    rr1: 0,
    rr2: 0,
    peer_a: 0,
    peer_b: 0,
    preemptor: 0,
});

struct EventLog {
    buf: [u8; 16],
    len: usize,
}

static LOG: SyncCell<EventLog> = SyncCell::new(EventLog {
    buf: [0; 16],
    len: 0,
});

fn log_clear() {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { LOG.get_mut(cs).len = 0 };
    });
}

fn log_push(b: u8) {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let l = unsafe { LOG.get_mut(cs) };
        if l.len < l.buf.len() {
            l.buf[l.len] = b;
            l.len += 1;
        }
    });
}

fn log_matches(expected: &[u8]) -> bool {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let l = unsafe { LOG.get_mut(cs) };
        &l.buf[..l.len] == expected
    })
}

fn ids() -> (usize, usize, usize, usize, usize, usize, usize, usize, usize) {
    crit::with_crit(|cs| {
        // SAFETY: Read-only after init.
        let i = unsafe { IDS.get_mut(cs) };
        (
            i.sup, i.high, i.low, i.rr0, i.rr1, i.rr2, i.peer_a, i.peer_b, i.preemptor,
        )
    })
}

static LOW_COUNTER: AtomicU32 = AtomicU32::new(0);
static RR_DONE: AtomicU32 = AtomicU32::new(0);
static IRQ_TEST_MODE: AtomicU32 = AtomicU32::new(0);
static IDLE_WAKE_TICKS: AtomicU32 = AtomicU32::new(0);
static EXPIRE_SUSPEND_MODE: AtomicU32 = AtomicU32::new(0);

extern "C" fn high_task(_arg: usize) -> ! {
    loop {
        log_push(b'H');
        let me = sched::current_task();
        sched::suspend(me);
    }
}

extern "C" fn low_task(_arg: usize) -> ! {
    loop {
        LOW_COUNTER.fetch_add(1, Ordering::Relaxed);
        if IRQ_TEST_MODE.load(Ordering::Relaxed) == 7 {
            let (_, _, low_id, ..) = ids();
            log_push(b'L');
            IRQ_TEST_MODE.store(0, Ordering::Relaxed);
            sched::set_priority(low_id, 20);
        }
    }
}

extern "C" fn rr_task(arg: usize) -> ! {
    let (sup, .., rr0, _, _, _, _, _) = ids();
    loop {
        if arg == 0 && RR_DONE.load(Ordering::Acquire) == 0 {
            if sched::task_switches(rr0) >= 30 {
                RR_DONE.store(1, Ordering::Release);
                sched::set_priority(sup, 5);
            }
        }
        core::hint::spin_loop();
    }
}

extern "C" fn peer_a_task(_arg: usize) -> ! {
    let (sup, .., peer_a, _, preemptor) = ids();
    loop {
        if EXPIRE_SUSPEND_MODE.load(Ordering::Acquire) == 1 {
            // Spin until our slice is 1 tick away from expiry, then trigger
            // SysTick (inside a critical section) right before self-suspending,
            // so yield_or_slice_expired is set as peer_a suspends!
            while sched::task_slice_remaining(peer_a) > 1 {
                core::hint::spin_loop();
            }
            crit::with_crit(|_| {
                while sched::task_slice_remaining(peer_a) > 0 {
                    sched::on_systick();
                }
            });
            sched::suspend(peer_a);
        } else if EXPIRE_SUSPEND_MODE.load(Ordering::Acquire) == 2 {
            // Resumed after suspending with slice_remaining == 0: must have full slice!
            let rem0 = sched::task_slice_remaining(peer_a);
            assert_eq!(
                rem0,
                config::TIME_SLICE_TICKS,
                "peer_a did not get full slice on resume: {}",
                rem0
            );
            // Consume 1 tick, preempt with preemptor, verify peer_a keeps place & slice
            while sched::task_slice_remaining(peer_a) == config::TIME_SLICE_TICKS {
                core::hint::spin_loop();
            }
            log_push(b'A');
            sched::resume(preemptor);
            let rem1 = sched::task_slice_remaining(peer_a);
            assert!(rem1 > 0 && rem1 < config::TIME_SLICE_TICKS, "rem1={}", rem1);
            log_push(b'a');
            sched::suspend(peer_a);
        } else {
            log_push(b'1');
            sched::resume(preemptor);
            log_push(b'2');
            sched::yield_now();
            sched::set_priority(sup, 5);
            sched::suspend(peer_a);
        }
    }
}

extern "C" fn peer_b_task(_arg: usize) -> ! {
    let (sup, _, _, _, _, _, _, peer_b, preemptor) = ids();
    loop {
        if EXPIRE_SUSPEND_MODE.load(Ordering::Acquire) == 1 {
            log_push(b'B');
            // Consume 1 tick so slice_remaining < TIME_SLICE_TICKS, then
            // preempt peer_b mid-slice; peer_b must stay at front with rem=9!
            while sched::task_slice_remaining(peer_b) == config::TIME_SLICE_TICKS {
                core::hint::spin_loop();
            }
            let before_rem = sched::task_slice_remaining(peer_b);
            sched::resume(preemptor);
            let rem = sched::task_slice_remaining(peer_b);
            assert!(
                rem > 0 && rem <= before_rem && rem < config::TIME_SLICE_TICKS,
                "slice not preserved: before={}, after={}",
                before_rem,
                rem
            );
            log_push(b'b');
            EXPIRE_SUSPEND_MODE.store(0, Ordering::Release);
            sched::set_priority(sup, 5);
            // `sup` (prio 5) preempts immediately and suspends `peer_b`
        } else if EXPIRE_SUSPEND_MODE.load(Ordering::Acquire) == 2 {
            // peer_a was resumed after its slice hit 0: verify it has a full slice
            // and keeps its place at the front when preempted by preemptor!
            log_push(b'B');
            EXPIRE_SUSPEND_MODE.store(0, Ordering::Release);
            sched::set_priority(sup, 5);
            sched::suspend(peer_b);
        } else {
            log_push(b'B');
            sched::suspend(peer_b);
        }
    }
}

extern "C" fn preemptor_task(_arg: usize) -> ! {
    loop {
        log_push(b'P');
        let me = sched::current_task();
        sched::suspend(me);
    }
}

fn irq0_handler() {
    let (sup, high, ..) = ids();
    match IRQ_TEST_MODE.load(Ordering::Acquire) {
        6 => sched::resume_from_isr(high),
        8 => sched::resume_from_isr(sup),
        _ => {}
    }
}

fn systick_idle_wake_hook() {
    let t = IDLE_WAKE_TICKS.fetch_add(1, Ordering::AcqRel) + 1;
    if t == 5 {
        arch::set_systick_hook(None);
        arch::pend_irq0();
    }
}

extern "C" fn supervisor_task(_arg: usize) -> ! {
    let (sup, high, low, rr0, rr1, rr2, peer_a, peer_b, _preemptor) = ids();

    // Test 2: High-priority preemption on resume
    log_clear();
    log_push(b'1');
    sched::resume(high);
    log_push(b'3');
    assert!(log_matches(b"1H3"), "Test 2 failed");
    println!("Test 2 (high prio preempt on resume): PASS");

    // Test 3: Low-priority task makes no progress while higher one is ready
    arch::init_systick(super::FAST_TICK);
    let before = LOW_COUNTER.load(Ordering::Relaxed);
    for _ in 0..20_000 {
        core::hint::spin_loop();
    }
    let after = LOW_COUNTER.load(Ordering::Relaxed);
    assert_eq!(before, after, "Test 3 failed");
    println!("Test 3 (low prio starved while high ready): PASS");

    // Test 4: Three equal-priority tasks get equal time slices (within 1 slice)
    RR_DONE.store(0, Ordering::Release);
    sched::resume(rr0);
    sched::resume(rr1);
    sched::resume(rr2);
    sched::set_priority(sup, 15);
    let s0 = sched::task_switches(rr0);
    let s1 = sched::task_switches(rr1);
    let s2 = sched::task_switches(rr2);
    sched::suspend(rr0);
    sched::suspend(rr1);
    sched::suspend(rr2);
    let max_s = s0.max(s1).max(s2);
    let min_s = s0.min(s1).min(s2);
    println!("Test 4 (RR slices): rr0={}, rr1={}, rr2={}", s0, s1, s2);
    assert!(max_s - min_s <= 1, "Test 4 failed");
    println!("Test 4 (equal-prio RR within 1 slice): PASS");

    // Test 5: Preempted task resumes before its equal-priority peers
    arch::stop_systick();
    log_clear();
    sched::resume(peer_a);
    sched::resume(peer_b);
    sched::set_priority(sup, 15);
    assert!(log_matches(b"1P2B"), "Test 5 failed: preempted task did not resume before peer");
    println!("Test 5 (preempted task stays at front): PASS");

    // Test 5b: Slice expires just as peer_a suspends -> yield_or_slice_expired
    // is cleared on switch so peer_b still keeps its place & slice when preempted!
    // Then resume peer_a and verify it gets a full slice and keeps its place.
    log_clear();
    EXPIRE_SUSPEND_MODE.store(1, Ordering::Release);
    sched::resume(peer_a);
    sched::resume(peer_b);
    sched::resume(rr0); // peer_b's equal-priority peer
    arch::init_systick(super::FAST_TICK);
    sched::set_priority(sup, 15);
    arch::stop_systick();
    sched::suspend(rr0);
    sched::suspend(peer_b);
    assert!(log_matches(b"BPb"), "Test 5b failed: slice-expire+suspend leaked flag");

    // Extend Test 5b: resume peer_a (which suspended with slice_remaining == 0)
    log_clear();
    EXPIRE_SUSPEND_MODE.store(2, Ordering::Release);
    sched::resume(peer_a);
    sched::resume(peer_b);
    arch::init_systick(super::FAST_TICK);
    sched::set_priority(sup, 15);
    arch::stop_systick();
    if !log_matches(b"APaB") {
        let mut tmp = [0u8; 16];
        let len = crit::with_crit(|cs| {
            // SAFETY: Protected by `CritSec`.
            let l = unsafe { LOG.get_mut(cs) };
            tmp[..l.len].copy_from_slice(&l.buf[..l.len]);
            l.len
        });
        panic!(
            "Test 5b ext failed: peer_a lost slice or place (log={:?})",
            core::str::from_utf8(&tmp[..len])
        );
    }
    println!("Test 5b (expire+suspend clears flag & refills slice on resume): PASS");

    // Test 6: Pended test IRQ resumes high task before interrupted task continues
    arch::register_irq0(irq0_handler);
    IRQ_TEST_MODE.store(6, Ordering::Release);
    log_clear();
    log_push(b'1');
    arch::pend_irq0();
    log_push(b'3');
    assert!(log_matches(b"1H3"), "Test 6 failed");
    println!("Test 6 (IRQ resume preempts on ISR return): PASS");

    // Test 7: Self-suspend, suspend ready task, double resume, set_priority
    sched::suspend(low);
    assert_eq!(sched::task_state(low), TaskState::Suspended);
    sched::resume(low);
    assert_eq!(sched::task_state(low), TaskState::Ready);
    sched::resume(low);
    assert_eq!(sched::task_state(low), TaskState::Ready);
    sched::suspend(low);
    assert_eq!(sched::task_state(low), TaskState::Suspended);

    log_clear();
    IRQ_TEST_MODE.store(7, Ordering::Release);
    sched::resume(low);
    sched::set_priority(low, 2);
    assert!(log_matches(b"L"), "Test 7 failed");
    sched::suspend(low);
    println!("Test 7 (suspend/double-resume/set_priority): PASS");

    // Test 8: Everything suspended -> idle runs -> interrupt wakes supervisor
    IRQ_TEST_MODE.store(8, Ordering::Release);
    let idle_before = sched::idle_iterations();
    IDLE_WAKE_TICKS.store(0, Ordering::Release);
    arch::set_systick_hook(Some(systick_idle_wake_hook));
    // The deadlock report printed on the way to idle takes a while on the LX106.
    #[cfg(target_arch = "xtensa")]
    arch::init_systick(config::CPU_CLOCK_HZ / config::TICK_RATE_HZ - 1);
    #[cfg(target_arch = "arm")]
    arch::init_systick(super::FAST_TICK);
    sched::suspend(sup);
    let idle_after = sched::idle_iterations();
    arch::stop_systick();
    println!(
        "Test 8 (idle iterations {} -> {}, woken by IRQ0): PASS",
        idle_before, idle_after
    );
    assert!(idle_after > idle_before, "Test 8 failed");

    println!("Stage 3 (32-level priority scheduler): PASS");
    arch::exit_qemu(true);
}

pub fn run() -> ! {
    let sup = sched::create_task(STACK_SUP.take(), supervisor_task, 0, 5);
    let high = sched::create_suspended(STACK_HIGH.take(), high_task, 0, 1);
    let low = sched::create_task(STACK_LOW.take(), low_task, 0, 20);
    let rr0 = sched::create_suspended(STACK_RR0.take(), rr_task, 0, 10);
    let rr1 = sched::create_suspended(STACK_RR1.take(), rr_task, 1, 10);
    let rr2 = sched::create_suspended(STACK_RR2.take(), rr_task, 2, 10);
    let peer_a = sched::create_suspended(STACK_PEERA.take(), peer_a_task, 0, 10);
    let peer_b = sched::create_suspended(STACK_PEERB.take(), peer_b_task, 0, 10);
    let preemptor = sched::create_suspended(STACK_PREEMPT.take(), preemptor_task, 0, 2);

    crit::with_crit(|cs| {
        // SAFETY: Single-threaded init before `sched::start()`.
        *unsafe { IDS.get_mut(cs) } = TaskIds {
            sup,
            high,
            low,
            rr0,
            rr1,
            rr2,
            peer_a,
            peer_b,
            preemptor,
        };
    });

    sched::start();
}
