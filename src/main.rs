//! `ferros` kernel entry point: short default demo and feature-gated stage tests.

#![no_std]
#![no_main]
#![cfg_attr(target_arch = "xtensa", feature(asm_experimental_arch))]

use core::panic::PanicInfo;

use ferros::arch;
use ferros::config;
use ferros::kernel::sched;
use ferros::kernel::sync::Queue;
use ferros::kernel::task::StaticStack;
use ferros::println;

mod tests;

static DEMO_STACK_A: StaticStack<1024> = StaticStack::new();
static DEMO_STACK_B: StaticStack<1536> = StaticStack::new();
static DEMO_QUEUE: Queue<u32, 4> = Queue::new();

extern "C" fn demo_producer(_arg: usize) -> ! {
    arch::init_systick((config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1);
    let mut wake = sched::tick_count();
    for i in 1..=5u32 {
        DEMO_QUEUE.send(i).unwrap();
        let _ = sched::sleep_until(&mut wake, 10);
    }
    sched::exit();
}

extern "C" fn demo_consumer(_arg: usize) -> ! {
    for _ in 0..5 {
        let item = DEMO_QUEUE.recv().unwrap();
        println!("demo: received item {} at tick {}", item, sched::tick_count());
    }
    sched::print_cpu_stats();
    println!("ferros v0.1.2 demo complete.");
    arch::exit_qemu(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn ferros_main() -> ! {
    arch::init_uart();
    // Skip early init_mpu() in `test-mpu-auto` to prove `sched::start()` enables it.
    #[cfg(not(feature = "test-mpu-auto"))]
    arch::init_mpu();

    println!("========================================");
    println!("ferros v0.1.2 ({})", arch::NAME);

    #[cfg(any(
        feature = "test-stage1",
        feature = "test-hardfault",
        feature = "test-panic",
        feature = "test-bss-poison",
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
        feature = "test-stage8",
        feature = "deadlock-panic"
    ))]
    tests::stage1::check_data_bss();

    #[cfg(any(feature = "test-stage1", feature = "test-hardfault", feature = "test-panic"))]
    tests::stage1::run();

    #[cfg(feature = "test-stage2")]
    tests::stage2::run();

    #[cfg(feature = "test-stage3")]
    tests::stage3::run();

    #[cfg(feature = "test-stage4")]
    tests::stage4::run();

    #[cfg(feature = "test-stage5a")]
    tests::stage5a::run();

    #[cfg(feature = "test-stage5b")]
    tests::stage5b::run();

    #[cfg(feature = "test-stage6")]
    tests::stage6::run();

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
    tests::stage7::run();

    #[cfg(any(feature = "test-stage8", feature = "deadlock-panic"))]
    tests::stage8::run();

    // Default demo when running plain `cargo run`.
    #[cfg(not(any(
        feature = "test-stage1",
        feature = "test-hardfault",
        feature = "test-panic",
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
        feature = "test-stage8",
        feature = "deadlock-panic"
    )))]
    {
        let _p = sched::create_task(DEMO_STACK_A.take(), demo_producer, 0, 5);
        let _c = sched::create_task(DEMO_STACK_B.take(), demo_consumer, 0, 6);
        sched::start();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n[KERNEL PANIC] {}", info);
    arch::exit_qemu(false);
}
