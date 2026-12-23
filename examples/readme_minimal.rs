#![no_std]
#![no_main]

use core::panic::PanicInfo;
use ferros::{arch, config, kernel::{sched, task::StaticStack}, println};

static STACK: StaticStack<1024> = StaticStack::new();

extern "C" fn worker(_arg: usize) -> ! {
    arch::init_systick((config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1);
    let mut wake = sched::tick_count();
    for i in 0..3 {
        println!("tick {}: hello {}", sched::tick_count(), i);
        let _ = sched::sleep_until(&mut wake, 10);
    }
    arch::exit_qemu(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn ferros_main() -> ! {
    arch::init_uart();
    let _ = sched::create_task(STACK.take(), worker, 0, 5);
    sched::start();
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n[KERNEL PANIC] {}", info);
    arch::exit_qemu(false);
}
