use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use ferros::arch;
use ferros::config;
use ferros::kernel::crit::{self, SyncCell};
use ferros::kernel::sched;
use ferros::kernel::sync::{EventFlags, Queue, Semaphore, SyncError, WaitMode};
use ferros::kernel::task::StaticStack;
use ferros::println;

static STACK_SUP: StaticStack<3072> = StaticStack::new();
static STACK_A: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_B: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_C: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_D: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();
static STACK_E: StaticStack<{ config::DEFAULT_STACK_SIZE }> = StaticStack::new();

static SEM_ORDER: Semaphore = Semaphore::new(0, 4);
static SEM_HANDOFF: Semaphore = Semaphore::new(0, 1);
static SEM_TO: Semaphore = Semaphore::new(0, 1);
static SEM_RACE: Semaphore = Semaphore::new(0, 1);
static SEM_ISR: Semaphore = Semaphore::new(0, 1);
static SEM_SUSP: Semaphore = Semaphore::new(0, 1);

static Q_STRESS: Queue<u32, 4> = Queue::new();
static Q_ISR: Queue<u32, 2> = Queue::new();
static Q_SUSP: Queue<u32, 2> = Queue::new();

static EV_TEST: EventFlags = EventFlags::new();
static EV_ISR: EventFlags = EventFlags::new();
static EV_SUSP: EventFlags = EventFlags::new();

struct OrderBuf {
    buf: [u8; 16],
    len: usize,
}
static ORDER: SyncCell<OrderBuf> = SyncCell::new(OrderBuf { buf: [0; 16], len: 0 });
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

static TEST_MODE: AtomicU32 = AtomicU32::new(0);
static DROP_COUNT: AtomicU32 = AtomicU32::new(0);
static RACE_RES: AtomicU32 = AtomicU32::new(0);
static ISR_STEP: AtomicU32 = AtomicU32::new(0);
static PROD_DONE: AtomicU32 = AtomicU32::new(0);
static CONS_COUNT: AtomicU32 = AtomicU32::new(0);
static LAST_SEQ: [AtomicU32; 3] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];

struct DropItem {
    val: u32,
}
impl Drop for DropItem {
    fn drop(&mut self) {
        DROP_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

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
        let i = unsafe { IDS.get_mut(cs) };
        (i.a, i.b, i.c, i.d, i.e)
    })
}

extern "C" fn worker_a(arg: usize) -> ! {
    loop {
        match TEST_MODE.load(Ordering::Acquire) {
            2 => {
                let _ = SEM_ORDER.take();
                order_push(arg as u8);
            }
            3 => {
                let _ = SEM_HANDOFF.take();
                order_push(b'H');
                // Thief must see empty semaphore
                assert_eq!(SEM_HANDOFF.try_take(), Err(SyncError::WouldBlock));
            }
            4 => {
                let _ = SEM_TO.take_timeout(20);
            }
            5 => {
                let res = SEM_RACE.take_timeout(5);
                RACE_RES.store(if res.is_ok() { 1 } else { 2 }, Ordering::Release);
            }
            6 => {
                // Producer 0: 3334 items (0..3334)
                for seq in 1..=3334u32 {
                    let _ = Q_STRESS.send(seq);
                }
                PROD_DONE.fetch_add(1, Ordering::AcqRel);
            }
            8 => {
                let f = EV_TEST.wait(0b0001, WaitMode::Any, true).unwrap();
                assert_ne!(f & 0b0001, 0);
                order_push(b'1');
            }
            9 => {
                let _ = SEM_ISR.take();
                order_push(b'S');
                let v = Q_ISR.recv().unwrap();
                assert_eq!(v, 0xABCD);
                order_push(b'Q');
                let f = EV_ISR.wait(0x04, WaitMode::Any, true).unwrap();
                assert_eq!(f & 0x04, 0x04);
                order_push(b'E');
            }
            10 => {
                let _ = SEM_SUSP.take();
                order_push(b'S');
                let v = Q_SUSP.recv().unwrap();
                assert_eq!(v, 42);
                order_push(b'Q');
                let _ = EV_SUSP.wait(0x01, WaitMode::Any, true).unwrap();
                order_push(b'E');
            }
            11 => {
                let res = SEM_SUSP.take_timeout(5);
                assert_eq!(res, Err(SyncError::Timeout));
                order_push(b'T');
            }
            _ => {}
        }
        let me = sched::current_task();
        sched::suspend(me);
    }
}

extern "C" fn worker_b(arg: usize) -> ! {
    loop {
        match TEST_MODE.load(Ordering::Acquire) {
            2 => {
                let _ = SEM_ORDER.take();
                order_push(arg as u8);
            }
            6 => {
                // Producer 1: 3333 items
                for seq in 1..=3333u32 {
                    let _ = Q_STRESS.send(10_000 + seq);
                }
                PROD_DONE.fetch_add(1, Ordering::AcqRel);
            }
            8 => {
                let f = EV_TEST.wait(0b0001, WaitMode::Any, true).unwrap();
                assert_ne!(f & 0b0001, 0);
                order_push(b'2');
            }
            _ => {}
        }
        let me = sched::current_task();
        sched::suspend(me);
    }
}

extern "C" fn worker_c(arg: usize) -> ! {
    loop {
        match TEST_MODE.load(Ordering::Acquire) {
            2 => {
                let _ = SEM_ORDER.take();
                order_push(arg as u8);
            }
            6 => {
                // Producer 2: 3333 items
                for seq in 1..=3333u32 {
                    let _ = Q_STRESS.send(20_000 + seq);
                }
                PROD_DONE.fetch_add(1, Ordering::AcqRel);
            }
            8 => {
                let f = EV_TEST.wait(0b0011, WaitMode::All, false).unwrap();
                assert_eq!(f & 0b0011, 0b0011);
                order_push(b'3');
            }
            _ => {}
        }
        let me = sched::current_task();
        sched::suspend(me);
    }
}

extern "C" fn worker_d(arg: usize) -> ! {
    loop {
        match TEST_MODE.load(Ordering::Acquire) {
            2 => {
                let _ = SEM_ORDER.take();
                order_push(arg as u8);
            }
            6 => {
                // Consumer 0
                while CONS_COUNT.load(Ordering::Acquire) < 10_000 {
                    if let Ok(item) = Q_STRESS.recv_timeout(2) {
                        let p = (item / 10_000) as usize;
                        let seq = item % 10_000;
                        let prev = LAST_SEQ[p].swap(seq, Ordering::AcqRel);
                        assert_eq!(prev + 1, seq, "out-of-order item for prod {}", p);
                        CONS_COUNT.fetch_add(1, Ordering::AcqRel);
                    }
                }
            }
            _ => {}
        }
        let me = sched::current_task();
        sched::suspend(me);
    }
}

extern "C" fn worker_e(_arg: usize) -> ! {
    loop {
        if TEST_MODE.load(Ordering::Acquire) == 6 {
            // Consumer 1
            while CONS_COUNT.load(Ordering::Acquire) < 10_000 {
                if let Ok(item) = Q_STRESS.recv_timeout(2) {
                    let p = (item / 10_000) as usize;
                    let seq = item % 10_000;
                    let prev = LAST_SEQ[p].swap(seq, Ordering::AcqRel);
                    assert_eq!(prev + 1, seq, "out-of-order item for prod {}", p);
                    CONS_COUNT.fetch_add(1, Ordering::AcqRel);
                }
            }
        }
        let me = sched::current_task();
        sched::suspend(me);
    }
}

fn irq0_sync_handler() {
    match ISR_STEP.load(Ordering::Acquire) {
        1 => {
            SEM_ISR.give_from_isr().unwrap();
        }
        2 => {
            Q_ISR.send_from_isr(0xABCD).unwrap();
        }
        3 => {
            EV_ISR.set_from_isr(0x04);
        }
        _ => {}
    }
}

static SEM_LOST: Semaphore = Semaphore::new(0, 1);
static Q_LOST: Queue<u32, 2> = Queue::new();
static EV_LOST: EventFlags = EventFlags::new();
static LOST_MODE: AtomicU32 = AtomicU32::new(0);
static IN_CALL: AtomicU32 = AtomicU32::new(0);
static FIRST_HIT: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_HIT: AtomicU32 = AtomicU32::new(0);
static CUR_OFFSET: AtomicU32 = AtomicU32::new(0);

fn timer0_lost_wakeup_isr() {
    let d = CUR_OFFSET.load(Ordering::Relaxed);
    if IN_CALL.load(Ordering::Acquire) != 0 {
        let _ = FIRST_HIT.fetch_min(d, Ordering::AcqRel);
        let _ = LAST_HIT.fetch_max(d, Ordering::AcqRel);
    }
    match LOST_MODE.load(Ordering::Acquire) {
        1 => {
            let _ = SEM_LOST.give_from_isr();
        }
        2 => {
            let _ = Q_LOST.send_from_isr(0x55);
        }
        3 => {
            EV_LOST.set_from_isr(0x01);
        }
        4 => {
            let _ = Q_LOST.recv_from_isr();
        }
        _ => {}
    }
}

extern "C" fn supervisor_task(_arg: usize) -> ! {
    let (a, b, c, d, e) = get_ids();
    let reload = (config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1;
    arch::init_systick(reload);

    #[cfg(feature = "test-suspend-crit")]
    {
        let me = sched::current_task();
        crit::with_crit(|_| {
            sched::suspend(me);
        });
        loop {
            arch::wfi();
        }
    }

    // Measure QEMU clock speed: 3,125,000 * 2 instr = 6,250,000 instructions
    // (= 200 ms at -icount shift=5, 32 ns/instr).
    let clk_t0 = sched::tick_count();
    let mut iters: u32 = 3_125_000;
    #[cfg(target_arch = "xtensa")]
    // SAFETY: Tight register-only countdown loop with known instruction count.
    unsafe {
        core::arch::asm!("1:", "addi {0}, {0}, -1", "bnez {0}, 1b", inout(reg) iters);
    }
    #[cfg(target_arch = "arm")]
    // SAFETY: Tight register-only countdown loop with known instruction count.
    unsafe {
        core::arch::asm!(
            "1:",
            "subs {0}, #1",
            "bne 1b",
            inout(reg) iters,
            options(nomem, nostack),
        );
    }
    let _ = iters;
    let clk_ticks = sched::tick_count().wrapping_sub(clk_t0);
    println!(
        "Clock measurement: 6,250,000 instrs = {} ticks (reload={})",
        clk_ticks, reload
    );

    // Test 12 (Lost-wakeup sweep): step 1 timer cycle at a time across the
    // whole call; print first and last offset where IRQ landed inside call.
    arch::init_timer0(timer0_lost_wakeup_isr);
    let mut sweep_fail = false;

    // 1. Semaphore take
    LOST_MODE.store(1, Ordering::Release);
    FIRST_HIT.store(u32::MAX, Ordering::Release);
    LAST_HIT.store(0, Ordering::Release);
    for d in 1..=350u32 {
        let _ = SEM_LOST.try_take();
        CUR_OFFSET.store(d, Ordering::Release);
        arch::arm_timer0_oneshot(d);
        IN_CALL.store(1, Ordering::Release);
        let res = SEM_LOST.take_timeout(3);
        IN_CALL.store(0, Ordering::Release);
        if res.is_err() && SEM_LOST.try_take().is_ok() {
            println!("FAIL [lost-wakeup]: Semaphore timed out at d={}!", d);
            sweep_fail = true;
            break;
        }
    }
    let sem_first = FIRST_HIT.load(Ordering::Acquire);
    let sem_last = LAST_HIT.load(Ordering::Acquire);

    // 2. Queue recv (empty)
    LOST_MODE.store(2, Ordering::Release);
    FIRST_HIT.store(u32::MAX, Ordering::Release);
    LAST_HIT.store(0, Ordering::Release);
    for d in 1..=350u32 {
        while Q_LOST.try_recv().is_ok() {}
        CUR_OFFSET.store(d, Ordering::Release);
        arch::arm_timer0_oneshot(d);
        IN_CALL.store(1, Ordering::Release);
        let res = Q_LOST.recv_timeout(3);
        IN_CALL.store(0, Ordering::Release);
        if res.is_err() && Q_LOST.try_recv().is_ok() {
            println!("FAIL [lost-wakeup]: Queue recv timed out at d={}!", d);
            sweep_fail = true;
            break;
        }
    }
    let qrecv_first = FIRST_HIT.load(Ordering::Acquire);
    let qrecv_last = LAST_HIT.load(Ordering::Acquire);

    // 3. Queue send (full)
    LOST_MODE.store(4, Ordering::Release);
    FIRST_HIT.store(u32::MAX, Ordering::Release);
    LAST_HIT.store(0, Ordering::Release);
    for d in 1..=350u32 {
        while Q_LOST.try_send(1).is_ok() {}
        CUR_OFFSET.store(d, Ordering::Release);
        arch::arm_timer0_oneshot(d);
        IN_CALL.store(1, Ordering::Release);
        let res = Q_LOST.send_timeout(2, 3);
        IN_CALL.store(0, Ordering::Release);
        if res.is_err() && Q_LOST.try_send(3).is_ok() {
            println!("FAIL [lost-wakeup]: Queue send timed out at d={}!", d);
            sweep_fail = true;
            break;
        }
    }
    let qsend_first = FIRST_HIT.load(Ordering::Acquire);
    let qsend_last = LAST_HIT.load(Ordering::Acquire);

    // 4. EventFlags wait
    LOST_MODE.store(3, Ordering::Release);
    FIRST_HIT.store(u32::MAX, Ordering::Release);
    LAST_HIT.store(0, Ordering::Release);
    for d in 1..=350u32 {
        let _ = EV_LOST.try_wait(0x01, WaitMode::Any, true);
        CUR_OFFSET.store(d, Ordering::Release);
        arch::arm_timer0_oneshot(d);
        IN_CALL.store(1, Ordering::Release);
        let res = EV_LOST.wait_timeout(0x01, WaitMode::Any, true, 3);
        IN_CALL.store(0, Ordering::Release);
        if res.is_err() && EV_LOST.try_wait(0x01, WaitMode::Any, true).is_ok() {
            println!("FAIL [lost-wakeup]: EventFlags timed out at d={}!", d);
            sweep_fail = true;
            break;
        }
    }
    let ev_first = FIRST_HIT.load(Ordering::Acquire);
    let ev_last = LAST_HIT.load(Ordering::Acquire);

    LOST_MODE.store(0, Ordering::Release);
    assert!(!sweep_fail, "lost-wakeup detected in Timer0 sweep!");
    println!(
        "Test 12 (1-cycle sweep: sem=[{}..={}], q_recv=[{}..={}], q_send=[{}..={}], ev=[{}..={}]): PASS",
        sem_first, sem_last, qrecv_first, qrecv_last, qsend_first, qsend_last, ev_first, ev_last
    );

    // Test 2: Waiters wake in priority order, FIFO between equals
    TEST_MODE.store(2, Ordering::Release);
    order_clear();
    sched::set_priority(a, 10);
    sched::set_priority(b, 5);
    sched::set_priority(c, 10);
    sched::set_priority(d, 5);
    sched::resume(a);
    sched::resume(b);
    sched::resume(c);
    sched::resume(d);
    sched::sleep(2); // all 4 block on SEM_ORDER in order a, b, c, d
    for _ in 0..4 {
        SEM_ORDER.give().unwrap();
    }
    sched::sleep(2);
    assert!(order_eq(b"BDAC"), "Test 2 failed: wrong waiter wake order");
    println!("Test 2 (waiters wake prio order + FIFO equals [B,D,A,C]): PASS");

    // Test 3: Direct handoff (no token stealing) + max semaphore bound
    assert_eq!(SEM_HANDOFF.give(), Ok(()));
    assert_eq!(SEM_HANDOFF.give(), Err(SyncError::Full));
    assert_eq!(SEM_HANDOFF.try_take(), Ok(()));
    TEST_MODE.store(3, Ordering::Release);
    order_clear();
    sched::set_priority(a, 1);
    sched::resume(a);
    sched::sleep(1); // `a` blocks on SEM_HANDOFF
    SEM_HANDOFF.give().unwrap(); // `a` (prio 1) preempts immediately and takes token
    assert!(order_eq(b"H"));
    assert_eq!(SEM_HANDOFF.try_take(), Err(SyncError::WouldBlock));
    println!("Test 3 (direct handoff prevents stealing & max bound): PASS");

    // Test 4: Timeouts are never early, and task is gone from both lists afterwards
    let t0 = sched::tick_count();
    assert_eq!(SEM_TO.take_timeout(15), Err(SyncError::Timeout));
    let elapsed = sched::tick_count().wrapping_sub(t0);
    assert!(elapsed >= 15, "timeout was early: {}", elapsed);
    let me = sched::current_task();
    assert!(!sched::is_in_delay_list(me), "still in delay list after timeout");

    // Also verify signaled task leaves delay list
    TEST_MODE.store(4, Ordering::Release);
    sched::set_priority(a, 3);
    sched::resume(a);
    sched::sleep(2);
    assert!(sched::is_in_delay_list(a));
    SEM_TO.give().unwrap();
    assert!(!sched::is_in_delay_list(a), "signaled task still in delay list!");
    sched::sleep(2);
    println!("Test 4 (timeouts never early & removed from both lists): PASS");

    // Test 5: Signal and timeout on the same tick (both orders)
    TEST_MODE.store(5, Ordering::Release);
    // Order A: timeout runs first, then give() -> token goes to count (1)
    RACE_RES.store(0, Ordering::Release);
    sched::set_priority(a, 3);
    sched::resume(a);
    sched::sleep(2);
    crit::with_crit(|_| {
        // Advance ticks until `a`'s deadline expires inside this critical section
        while sched::is_in_delay_list(a) {
            sched::on_systick();
        }
        SEM_RACE.give().unwrap();
    });
    sched::sleep(2);
    assert_eq!(RACE_RES.load(Ordering::Acquire), 2); // Timeout won
    assert_eq!(SEM_RACE.try_take(), Ok(())); // Token not lost!

    // Order B: give() runs first, then on_systick -> signal wins, count == 0
    RACE_RES.store(0, Ordering::Release);
    sched::resume(a);
    sched::sleep(2);
    crit::with_crit(|_| {
        SEM_RACE.give().unwrap();
        for _ in 0..10 {
            sched::on_systick();
        }
    });
    sched::sleep(2);
    assert_eq!(RACE_RES.load(Ordering::Acquire), 1); // Signal won
    assert_eq!(SEM_RACE.try_take(), Err(SyncError::WouldBlock)); // No extra token
    println!("Test 5 (same-tick signal vs timeout race, both orders): PASS");

    // Test 6: 3 producers, 2 consumers, 10,000 items through Queue<u32, 4>
    TEST_MODE.store(6, Ordering::Release);
    PROD_DONE.store(0, Ordering::Release);
    CONS_COUNT.store(0, Ordering::Release);
    for s in &LAST_SEQ {
        s.store(0, Ordering::Release);
    }
    sched::set_priority(a, 6);
    sched::set_priority(b, 6);
    sched::set_priority(c, 6);
    sched::set_priority(d, 5);
    sched::set_priority(e, 5);
    sched::resume(a);
    sched::resume(b);
    sched::resume(c);
    sched::resume(d);
    sched::resume(e);
    while CONS_COUNT.load(Ordering::Acquire) < 10_000 {
        sched::sleep(2);
    }
    assert_eq!(PROD_DONE.load(Ordering::Acquire), 3);
    assert_eq!(LAST_SEQ[0].load(Ordering::Acquire), 3334);
    assert_eq!(LAST_SEQ[1].load(Ordering::Acquire), 3333);
    assert_eq!(LAST_SEQ[2].load(Ordering::Acquire), 3333);
    println!("Test 6 (3 producers, 2 consumers, 10000 items): PASS");

    // Test 7: Queue full/empty, timed-out send returns item, Drop count
    DROP_COUNT.store(0, Ordering::Release);
    {
        let q: Queue<DropItem, 2> = Queue::new();
        assert!(matches!(q.try_recv(), Err(SyncError::WouldBlock)));
        assert!(q.try_send(DropItem { val: 1 }).is_ok());
        assert!(q.try_send(DropItem { val: 2 }).is_ok());
        let Err((returned, err)) = q.send_timeout(DropItem { val: 99 }, 4) else {
            panic!("expected timeout on full queue");
        };
        assert_eq!(err, SyncError::Timeout);
        assert_eq!(returned.val, 99);
        assert_eq!(DROP_COUNT.load(Ordering::Acquire), 0);
        drop(returned);
        assert_eq!(DROP_COUNT.load(Ordering::Acquire), 1);
        // Dropping `q` must drop the 2 items inside
    }
    assert_eq!(DROP_COUNT.load(Ordering::Acquire), 3);
    println!("Test 7 (queue full/empty, timeout returns item, drop): PASS");

    // Test 8: Event flags any, all, clear, multiple waiters woken by one set()
    TEST_MODE.store(8, Ordering::Release);
    order_clear();
    sched::set_priority(a, 4);
    sched::set_priority(b, 6);
    sched::set_priority(c, 8);
    sched::resume(a);
    sched::resume(b);
    sched::resume(c);
    sched::sleep(2);
    let rem = EV_TEST.set(0b0011);
    sched::sleep(2);
    assert!(order_eq(b"123"), "Test 8 failed: not all waiters woken in prio order");
    assert_eq!(rem, 0b0010, "flags cleared too early or wrong clear mask");
    assert_eq!(EV_TEST.try_wait(0b0001, WaitMode::Any, false), Err(SyncError::WouldBlock));
    assert_eq!(EV_TEST.try_wait(0b0010, WaitMode::Any, true), Ok(0b0010));
    println!("Test 8 (event flags any/all/clear & multi-wake): PASS");

    // Test 9: ISR gives semaphore, sends queue, sets flag -> wakes high task
    TEST_MODE.store(9, Ordering::Release);
    order_clear();
    arch::register_irq0(irq0_sync_handler);
    sched::set_priority(a, 1);
    sched::resume(a);
    sched::sleep(1);
    ISR_STEP.store(1, Ordering::Release);
    arch::pend_irq0();
    assert!(order_eq(b"S"));
    ISR_STEP.store(2, Ordering::Release);
    arch::pend_irq0();
    assert!(order_eq(b"SQ"));
    ISR_STEP.store(3, Ordering::Release);
    arch::pend_irq0();
    assert!(order_eq(b"SQE"));
    println!("Test 9 (ISR give/send/set wakes high task): PASS");

    // Test 11 (Bug 2): suspend while waiting with timeout -> timeout passes -> give()
    TEST_MODE.store(11, Ordering::Release);
    order_clear();
    sched::set_priority(a, 1);
    sched::resume(a);
    sched::sleep(1); // `a` blocks on SEM_SUSP with timeout 5
    sched::suspend(a);
    sched::sleep(10); // timeout passes while suspended
    SEM_SUSP.give().unwrap(); // must NOT be stolen by already-timed-out `a`!
    assert_eq!(
        SEM_SUSP.try_take(),
        Ok(()),
        "Bug 2: token lost to suspended task whose timeout already passed!"
    );
    sched::resume(a);
    assert!(order_eq(b"T"));
    println!("Test 11 (suspended timeout + give does not lose token): PASS");

    // Test 10 (Bug 1): suspend + resume while waiting forever on Sem, Queue, EventFlags
    TEST_MODE.store(10, Ordering::Release);
    order_clear();
    sched::set_priority(a, 1);
    sched::resume(a);
    sched::sleep(1); // `a` blocks forever on SEM_SUSP
    sched::suspend(a);
    sched::resume(a);
    sched::sleep(1);
    assert!(order_eq(b""), "Bug 1a: task woke from SEM_SUSP on resume without signal!");
    SEM_SUSP.give().unwrap();
    assert!(order_eq(b"S")); // `a` now blocks forever on Q_SUSP

    sched::suspend(a);
    sched::resume(a);
    sched::sleep(1);
    assert!(order_eq(b"S"), "Bug 1b: task woke from Q_SUSP on resume without send!");
    Q_SUSP.send(42).unwrap();
    assert!(order_eq(b"SQ")); // `a` now blocks forever on EV_SUSP

    sched::suspend(a);
    sched::resume(a);
    sched::sleep(1);
    assert!(order_eq(b"SQ"), "Bug 1c: task woke from EV_SUSP on resume without set!");
    EV_SUSP.set(0x01);
    assert!(order_eq(b"SQE"));
    println!("Test 10 (suspend+resume on forever Sem/Queue/Event): PASS");

    arch::stop_systick();
    println!("Stage 5A (WaitQueue, Semaphore, Queue, EventFlags): PASS");
    arch::exit_qemu(true);
}

pub fn run() -> ! {
    let _sup = sched::create_task(STACK_SUP.take(), supervisor_task, 0, 2);
    let a = sched::create_suspended(STACK_A.take(), worker_a, b'A' as usize, 10);
    let b = sched::create_suspended(STACK_B.take(), worker_b, b'B' as usize, 10);
    let c = sched::create_suspended(STACK_C.take(), worker_c, b'C' as usize, 10);
    let d = sched::create_suspended(STACK_D.take(), worker_d, b'D' as usize, 10);
    let e = sched::create_suspended(STACK_E.take(), worker_e, b'E' as usize, 10);
    crit::with_crit(|cs| {
        // SAFETY: Single-threaded init before `sched::start()`.
        *unsafe { IDS.get_mut(cs) } = Ids { a, b, c, d, e };
    });
    sched::start();
}
