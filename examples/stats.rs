//! CPU load table (`print_cpu_stats`) and deadlock report example.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU32, Ordering};

use ferros::arch;
use ferros::config;
use ferros::kernel::sched;
use ferros::kernel::sync::Semaphore;
use ferros::kernel::task::StaticStack;
use ferros::println;

static STACK_SUP: StaticStack<3072> = StaticStack::new();
static STACK_WORK: StaticStack<1024> = StaticStack::new();
static STACK_DEAD: StaticStack<1024> = StaticStack::new();

static WORK_DONE: AtomicU32 = AtomicU32::new(0);
static DEAD_SEM: Semaphore = Semaphore::new(0, 1);
static SUP_SEM: Semaphore = Semaphore::new(0, 1);

extern "C" fn worker(_arg: usize) -> ! {
    let mut wake = sched::tick_count();
    while WORK_DONE.load(Ordering::Acquire) == 0 {
        let t0 = sched::now_cycles();
        while sched::now_cycles().saturating_sub(t0) < 37_500 {
            core::hint::spin_loop();
        }
        let _ = sched::sleep_until(&mut wake, 10);
    }
    sched::exit();
}

extern "C" fn stuck_task(_arg: usize) -> ! {
    DEAD_SEM.take().unwrap();
    sched::exit();
}

fn wake_sup_isr() {
    let _ = SUP_SEM.give_from_isr();
}

extern "C" fn supervisor(_arg: usize) -> ! {
    arch::init_systick((config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1);
    arch::init_timer0(wake_sup_isr);

    let _w = sched::create_task(STACK_WORK.take(), worker, 0, 5);
    sched::sleep(2);
    sched::reset_cpu_stats();
    sched::sleep(100);
    sched::print_cpu_stats();

    WORK_DONE.store(1, Ordering::Release);
    sched::sleep(15);

    // Trigger a possible-deadlock report and wake supervisor via Timer0A.
    sched::set_waiting_for_irq(sched::current_task(), true);
    let _d = sched::create_task(STACK_DEAD.take(), stuck_task, 0, 5);
    arch::arm_timer0_oneshot(15 * (config::CPU_CLOCK_HZ / config::TICK_RATE_HZ));
    SUP_SEM.take().unwrap();

    DEAD_SEM.give().unwrap();
    sched::sleep(5);
    println!("stats example complete.");
    arch::exit_qemu(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn ferros_main() -> ! {
    arch::init_uart();
    println!("=== ferros example: stats ===");
    let _sup = sched::create_task(STACK_SUP.take(), supervisor, 0, 2);
    sched::start();
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n[KERNEL PANIC] {}", info);
    arch::exit_qemu(false);
}
