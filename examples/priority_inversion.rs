//! Priority inversion comparison: `Mutex` (priority inheritance) vs.
//! binary `Semaphore` (no priority inheritance).

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU32, Ordering};

use ferros::arch;
use ferros::config;
use ferros::kernel::sched;
use ferros::kernel::sync::{Mutex, Semaphore};
use ferros::kernel::task::StaticStack;
use ferros::println;

static STACK_SUP: StaticStack<1536> = StaticStack::new();
static STACK_LOW: StaticStack<1024> = StaticStack::new();
static STACK_MED: StaticStack<1024> = StaticStack::new();
static STACK_HIGH: StaticStack<1024> = StaticStack::new();

static MTX: Mutex<()> = Mutex::new(());
static SEM: Semaphore = Semaphore::new(1, 1);

static MODE: AtomicU32 = AtomicU32::new(0); // 0 = Mutex, 1 = Semaphore
static MED_RUN: AtomicU32 = AtomicU32::new(0);
static HIGH_WAIT: AtomicU32 = AtomicU32::new(0);
static DONE: Semaphore = Semaphore::new(0, 1);

fn busy_ticks(ticks: u32) {
    let end = sched::tick_count().wrapping_add(ticks);
    while (sched::tick_count().wrapping_sub(end) as i32) < 0 {
        core::hint::spin_loop();
    }
}

extern "C" fn low_task(_arg: usize) -> ! {
    loop {
        if MODE.load(Ordering::Acquire) == 0 {
            let _g = MTX.lock();
            busy_ticks(5);
        } else {
            SEM.take().unwrap();
            busy_ticks(5);
            SEM.give().unwrap();
        }
        let _ = DONE.give();
        sched::suspend(sched::current_task());
    }
}

extern "C" fn med_task(_arg: usize) -> ! {
    loop {
        if MED_RUN.load(Ordering::Acquire) != 0 {
            busy_ticks(30);
            MED_RUN.store(0, Ordering::Release);
        }
        sched::suspend(sched::current_task());
    }
}

extern "C" fn high_task(_arg: usize) -> ! {
    loop {
        let t0 = sched::tick_count();
        if MODE.load(Ordering::Acquire) == 0 {
            let _g = MTX.lock();
        } else {
            SEM.take().unwrap();
            SEM.give().unwrap();
        }
        let waited = sched::tick_count().wrapping_sub(t0);
        HIGH_WAIT.store(waited, Ordering::Release);
        sched::suspend(sched::current_task());
    }
}

extern "C" fn supervisor(_arg: usize) -> ! {
    arch::init_systick((config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1);
    let low = sched::create_suspended(STACK_LOW.take(), low_task, 0, 10);
    let med = sched::create_suspended(STACK_MED.take(), med_task, 0, 6);
    let high = sched::create_suspended(STACK_HIGH.take(), high_task, 0, 3);

    // Run 1: Mutex with priority inheritance
    MODE.store(0, Ordering::Release);
    sched::resume(low);
    sched::sleep(1); // low holds MTX
    MED_RUN.store(1, Ordering::Release);
    sched::resume(med);
    sched::resume(high); // high blocks on MTX, boosting low to prio 3 above med!
    DONE.take().unwrap();
    sched::sleep(35);
    let wait_mutex = HIGH_WAIT.load(Ordering::Acquire);

    // Run 2: Semaphore with no priority inheritance
    MODE.store(1, Ordering::Release);
    sched::resume(low);
    sched::sleep(1); // low holds SEM
    MED_RUN.store(1, Ordering::Release);
    sched::resume(med);
    sched::resume(high); // high blocks on SEM; med (prio 6) preempts low (prio 10)!
    DONE.take().unwrap();
    sched::sleep(35);
    let wait_sem = HIGH_WAIT.load(Ordering::Acquire);

    println!("Mutex wait (with priority inheritance):    {} ticks", wait_mutex);
    println!("Semaphore wait (no priority inheritance):  {} ticks", wait_sem);
    assert!(wait_mutex < wait_sem);
    println!("priority_inversion example complete.");
    arch::exit_qemu(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn ferros_main() -> ! {
    arch::init_uart();
    println!("=== ferros example: priority_inversion ===");
    let _sup = sched::create_task(STACK_SUP.take(), supervisor, 0, 1);
    sched::start();
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n[KERNEL PANIC] {}", info);
    arch::exit_qemu(false);
}
