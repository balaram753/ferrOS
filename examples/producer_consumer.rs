//! Bounded `Queue<u32, 4>` producer-consumer example.

#![no_std]
#![no_main]

use core::panic::PanicInfo;

use ferros::arch;
use ferros::config;
use ferros::kernel::sched;
use ferros::kernel::sync::Queue;
use ferros::kernel::task::StaticStack;
use ferros::println;

static STACK_PROD: StaticStack<1024> = StaticStack::new();
static STACK_CONS: StaticStack<1024> = StaticStack::new();
static QUEUE: Queue<u32, 4> = Queue::new();

extern "C" fn producer(_arg: usize) -> ! {
    arch::init_systick((config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1);
    for item in 1..=8u32 {
        QUEUE.send(item).unwrap();
        println!("producer: sent {}", item);
        sched::sleep(5);
    }
    sched::exit();
}

extern "C" fn consumer(_arg: usize) -> ! {
    let mut sum = 0u32;
    for _ in 0..8 {
        let item = QUEUE.recv().unwrap();
        println!("consumer: received {}", item);
        sum += item;
    }
    assert_eq!(sum, 36);
    println!("producer_consumer example complete (sum={}).", sum);
    arch::exit_qemu(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn ferros_main() -> ! {
    arch::init_uart();
    println!("=== ferros example: producer_consumer ===");
    let _p = sched::create_task(STACK_PROD.take(), producer, 0, 5);
    let _c = sched::create_task(STACK_CONS.take(), consumer, 0, 6);
    sched::start();
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n[KERNEL PANIC] {}", info);
    arch::exit_qemu(false);
}
