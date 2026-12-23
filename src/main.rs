//! `ferros` kernel binary entry point.
//!
//! Feature flags select earlier stage test suites (`test-stage1`, `test-stage2`,
//! `test-hardfault`, `test-panic`) so `scripts/test-all.ps1` never drops
//! regression coverage as new stages are added.

#![no_std]
#![no_main]

use core::panic::PanicInfo;

use ferros::arch;
#[cfg(feature = "test-stage1")]
use ferros::config;
use ferros::kernel::crit::{self, SyncCell};
use ferros::println;

#[unsafe(no_mangle)]
static INIT_DATA_CHECK: SyncCell<u32> = SyncCell::new(0xCAFE_BABE);
#[unsafe(no_mangle)]
static ZERO_BSS_CHECK: SyncCell<u32> = SyncCell::new(0);

#[cfg(feature = "test-stage2")]
mod stage2_tests {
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
        assert_eq!(svc, 0x40);
        assert_eq!(systick, 0xC0);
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

        let t_asm0 = sched::create_task(STACK3.take(), reg_loop_task, 0x1000_0000, 10);
        let t_asm1 = sched::create_task(STACK4.take(), reg_loop_task, 0x2000_0000, 10);
        let t_asm2 = sched::create_task(STACK5.take(), reg_loop_task, 0x3000_0000, 10);
        arch::init_systick(1199);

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

    extern "C" fn reg_corrupt_fail(got: u32, expected: u32, reg_num: u32) -> ! {
        arch::stop_systick();
        let task_idx = expected >> 28;
        println!(
            "FAIL: asm task {} reg r{} corrupted! got={:#010x}, expected={:#010x}",
            task_idx, reg_num, got, expected
        );
        arch::exit_qemu(false);
    }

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
        assert!(arch::read_ccr_stkalign());
        assert!(arch::is_primask_set());
        assert!(!sched::is_started());

        sched::create_task(STACK0.take(), yield_task_a, 0, 10);
        sched::create_task(STACK1.take(), yield_task_b, 0, 10);
        sched::create_returning_task(STACK2.take(), returning_task, 0, 10);
        sched::start();
    }
}

#[cfg(feature = "test-stage3")]
mod stage3_tests {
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
        arch::init_systick(1199);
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
        arch::init_systick(1199);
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
        arch::init_systick(1199);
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
        arch::init_systick(1199);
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
}

#[cfg(feature = "test-stage4")]
mod stage4_tests {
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
}

#[cfg(feature = "test-stage5a")]
mod stage5a_tests {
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
}

#[cfg(feature = "test-stage5b")]
mod stage5b_tests {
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
}

#[cfg(not(any(
    feature = "test-stage1",
    feature = "test-stage2",
    feature = "test-stage3",
    feature = "test-stage4",
    feature = "test-stage5a",
    feature = "test-stage5b",
    feature = "test-hardfault",
    feature = "test-panic"
)))]
mod stage6_tests {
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
        for d in 1..=200u32 {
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
        for d in 1..=200u32 {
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
        for d in 1..=250u32 {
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
}

#[cfg(any(
    feature = "test-stage7",
    feature = "test-mpu-recursion",
    feature = "test-mpu-auto",
    feature = "test-mpu-mstkerr",
    feature = "test-mpu-pendsv",
    feature = "test-mpu-crit",
    feature = "test-mpu-jump",
    feature = "test-mpu-msp",
    feature = "test-mpu-msp-isr",
    not(any(
        feature = "test-stage1",
        feature = "test-stage2",
        feature = "test-stage3",
        feature = "test-stage4",
        feature = "test-stage5a",
        feature = "test-stage5b",
        feature = "test-stage6",
        feature = "test-hardfault",
        feature = "test-panic"
    ))
))]
mod stage7_tests {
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
}

#[cfg(any(
    feature = "test-stage8",
    feature = "deadlock-panic",
    not(any(
        feature = "test-stage1",
        feature = "test-stage2",
        feature = "test-stage3",
        feature = "test-stage4",
        feature = "test-stage5a",
        feature = "test-stage5b",
        feature = "test-stage6",
        feature = "test-stage7",
        feature = "test-mpu-recursion",
        feature = "test-mpu-auto",
        feature = "test-mpu-mstkerr",
        feature = "test-mpu-pendsv",
        feature = "test-mpu-crit",
        feature = "test-mpu-jump",
        feature = "test-mpu-msp",
        feature = "test-mpu-msp-isr",
        feature = "test-hardfault",
        feature = "test-panic"
    ))
))]
mod stage8_tests {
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
            let _ = sched::sleep_until(&mut wake, 10);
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
                let t = sched::now_cycles();
                let target = IRQ_TARGET_TICK.load(Ordering::Acquire);
                if sched::tick_count() == target && arch::systick_cvr() > 10_000 {
                    IRQ_IN_WINDOW.fetch_add(1, Ordering::AcqRel);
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
        let w50 = sched::create_task(STACK_W1.take(), load_worker, 62_500, 4);
        let w30 = sched::create_task(STACK_W2.take(), load_worker, 37_500, 5);
        let w20 = sched::create_task(STACK_W3.take(), load_worker, 25_000, 6);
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
        println!("Test 2b (higher-prio IRQ 1-cycle sweep, in_window={}): PASS", in_win);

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
        let _sup = sched::create_task(STACK_SUP.take(), supervisor_task, 0, 2);
        sched::start();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ferros_main() -> ! {
    arch::init_uart();
    // Skip early init_mpu() in `test-mpu-auto` to prove `sched::start()` enables it.
    #[cfg(not(feature = "test-mpu-auto"))]
    arch::init_mpu();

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
    println!(".data check = {:#010x} (expected 0xcafebabe)", data_val);
    println!(".bss  check = {:#010x} (expected 0x00000000)", bss_val);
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

    #[cfg(feature = "test-stage1")]
    {
        println!(
            "config: {} priorities, {} max tasks, {} Hz tick",
            config::MAX_PRIORITIES,
            config::MAX_TASKS,
            config::TICK_RATE_HZ
        );
        println!("Stage 1 (boot + UART + print + panic + fault dump): PASS");
        arch::exit_qemu(true);
    }

    #[cfg(feature = "test-stage2")]
    {
        stage2_tests::run();
    }

    #[cfg(feature = "test-stage3")]
    {
        stage3_tests::run();
    }

    #[cfg(feature = "test-stage4")]
    {
        stage4_tests::run();
    }

    #[cfg(feature = "test-stage5a")]
    {
        stage5a_tests::run();
    }

    #[cfg(feature = "test-stage5b")]
    {
        stage5b_tests::run();
    }

    #[cfg(feature = "test-stage6")]
    {
        stage6_tests::run();
    }

    #[cfg(any(
        feature = "test-stage7",
        feature = "test-mpu-recursion",
        feature = "test-mpu-auto",
        feature = "test-mpu-mstkerr",
        feature = "test-mpu-pendsv",
        feature = "test-mpu-crit",
        feature = "test-mpu-jump",
        feature = "test-mpu-msp",
        feature = "test-mpu-msp-isr"
    ))]
    {
        stage7_tests::run();
    }

    #[cfg(any(
        feature = "test-stage8",
        feature = "deadlock-panic",
        not(any(
            feature = "test-stage1",
            feature = "test-stage2",
            feature = "test-stage3",
            feature = "test-stage4",
            feature = "test-stage5a",
            feature = "test-stage5b",
            feature = "test-stage6",
            feature = "test-stage7",
            feature = "test-mpu-recursion",
            feature = "test-mpu-auto",
            feature = "test-mpu-mstkerr",
            feature = "test-mpu-pendsv",
            feature = "test-mpu-crit",
            feature = "test-mpu-jump",
            feature = "test-mpu-msp",
            feature = "test-mpu-msp-isr",
            feature = "test-hardfault",
            feature = "test-panic"
        ))
    ))]
    {
        stage8_tests::run();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n[KERNEL PANIC] {}", info);
    arch::exit_qemu(false);
}
