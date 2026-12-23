//! Two periodic tasks using `sleep_until`, printing instead of toggling LEDs.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU32, Ordering};

use ferros::arch;
use ferros::config;
use ferros::kernel::sched;
use ferros::kernel::task::StaticStack;
use ferros::println;

static STACK_LED0: StaticStack<1024> = StaticStack::new();
static STACK_LED1: StaticStack<1024> = StaticStack::new();
static DONE: AtomicU32 = AtomicU32::new(0);

extern "C" fn led0_task(_arg: usize) -> ! {
    arch::init_systick((config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1);
    let mut wake = sched::tick_count();
    for i in 0..6u32 {
        println!("[tick {:>3}] LED0: {}", sched::tick_count(), if i % 2 == 0 { "ON" } else { "OFF" });
        let _ = sched::sleep_until(&mut wake, 25);
    }
    if DONE.fetch_add(1, Ordering::AcqRel) == 1 {
        println!("blinky example complete.");
        arch::exit_qemu(true);
    }
    sched::exit();
}

extern "C" fn led1_task(_arg: usize) -> ! {
    let mut wake = sched::tick_count();
    for i in 0..3u32 {
        println!("[tick {:>3}] LED1: {}", sched::tick_count(), if i % 2 == 0 { "ON" } else { "OFF" });
        let _ = sched::sleep_until(&mut wake, 50);
    }
    if DONE.fetch_add(1, Ordering::AcqRel) == 1 {
        println!("blinky example complete.");
        arch::exit_qemu(true);
    }
    sched::exit();
}

#[unsafe(no_mangle)]
pub extern "C" fn ferros_main() -> ! {
    arch::init_uart();
    println!("=== ferros example: blinky ===");
    let _t0 = sched::create_task(STACK_LED0.take(), led0_task, 0, 5);
    let _t1 = sched::create_task(STACK_LED1.take(), led1_task, 0, 6);
    sched::start();
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n[KERNEL PANIC] {}", info);
    arch::exit_qemu(false);
}
