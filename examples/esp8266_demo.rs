//! NodeMCU (ESP8266) demo: self-test, then a blinking LED, a queue, and a
//! stats report every 5 seconds. Serial output is 115200 baud, 8N1.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU32, Ordering};

use ferros::kernel::sched;
use ferros::kernel::sync::{Mutex, Queue, Semaphore};
use ferros::kernel::task::StaticStack;
use ferros::{arch, config, println};

static STACK_MAIN: StaticStack<4096> = StaticStack::new();
static STACK_LED: StaticStack<1024> = StaticStack::new();
static STACK_SENSOR: StaticStack<1024> = StaticStack::new();
static STACK_LOGGER: StaticStack<2048> = StaticStack::new();
static STACK_A: StaticStack<1024> = StaticStack::new();
static STACK_B: StaticStack<1024> = StaticStack::new();
static STACK_HIGH: StaticStack<1024> = StaticStack::new();

static READINGS: Queue<u32, 4> = Queue::new();
static SHARED: Mutex<u32> = Mutex::new(0);
static DONE: Semaphore = Semaphore::new(0, 4);
static HIGH_GO: Semaphore = Semaphore::new(0, 1);
static HIGH_RAN: AtomicU32 = AtomicU32::new(0);

fn led(on: bool) {
    #[cfg(target_arch = "xtensa")]
    arch::lx106::gpio::led_set(on);
    #[cfg(not(target_arch = "xtensa"))]
    let _ = on;
}

/// Add to a shared counter in small steps, giving up the CPU inside the lock so
/// a broken mutex would lose updates.
extern "C" fn adder(_arg: usize) -> ! {
    for i in 0..200u32 {
        let mut n = SHARED.lock();
        let before = *n;
        if i % 20 == 0 {
            sched::sleep(1);
        }
        *n = before + 1;
    }
    DONE.give().unwrap();
    sched::exit();
}

extern "C" fn high(_arg: usize) -> ! {
    HIGH_GO.take().unwrap();
    HIGH_RAN.store(1, Ordering::Release);
    DONE.give().unwrap();
    sched::exit();
}

extern "C" fn blinker(_arg: usize) -> ! {
    let mut wake = sched::tick_count();
    let mut on = false;
    loop {
        on = !on;
        led(on);
        let _ = sched::sleep_until(&mut wake, 500);
    }
}

extern "C" fn sensor(_arg: usize) -> ! {
    let mut wake = sched::tick_count();
    let mut n = 0u32;
    loop {
        n += 1;
        READINGS.send(n).unwrap();
        let _ = sched::sleep_until(&mut wake, 1000);
    }
}

extern "C" fn logger(_arg: usize) -> ! {
    loop {
        let n = READINGS.recv().unwrap();
        println!("[{:>7} ms] message {} from the sensor task", sched::tick_count(), n);
    }
}

fn check(name: &str, ok: bool, failed: &mut u32) {
    println!("  {:<38} {}", name, if ok { "PASS" } else { "FAIL" });
    if !ok {
        *failed += 1;
    }
}

extern "C" fn main_task(_arg: usize) -> ! {
    arch::init_systick((config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1);
    let mut failed = 0;
    println!("Self-test:");

    let t0 = sched::tick_count();
    sched::sleep(100);
    let dt = sched::tick_count().wrapping_sub(t0);
    check("sleep(100) takes 100 to 101 ticks", (100..=101).contains(&dt), &mut failed);

    // `high` has a better priority than this task: it must run inside give().
    sched::create_task(STACK_HIGH.take(), high, 0, 1);
    HIGH_GO.give().unwrap();
    check("higher priority task preempts at once", HIGH_RAN.load(Ordering::Acquire) == 1, &mut failed);
    DONE.take().unwrap();

    sched::create_task(STACK_A.take(), adder, 0, 6);
    sched::create_task(STACK_B.take(), adder, 0, 6);
    let both = DONE.take_timeout(3000).is_ok() && DONE.take_timeout(3000).is_ok();
    check("mutex: two tasks count to 400", both && *SHARED.lock() == 400, &mut failed);

    let q0 = sched::tick_count();
    let timed_out = HIGH_GO.take_timeout(50).is_err();
    let waited = sched::tick_count().wrapping_sub(q0);
    check("semaphore timeout after 50 ticks", timed_out && (50..=51).contains(&waited), &mut failed);

    if failed == 0 {
        println!("All tests passed.");
    } else {
        println!("{} test(s) FAILED.", failed);
    }
    println!("The LED should now blink: 0.5 s on, 0.5 s off.\n");

    sched::create_task(STACK_LED.take(), blinker, 0, 4);
    sched::create_task(STACK_SENSOR.take(), sensor, 0, 5);
    sched::create_task(STACK_LOGGER.take(), logger, 0, 6);
    let mut reports = 0u32;
    loop {
        sched::sleep(5000);
        sched::print_cpu_stats();
        reports += 1;
        if cfg!(feature = "qemu-lx106") && reports == 2 {
            arch::exit_qemu(failed == 0);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ferros_main() -> ! {
    arch::init_uart();
    #[cfg(target_arch = "xtensa")]
    arch::lx106::gpio::led_init();
    println!("\n\nferrOS on {}", arch::NAME);
    sched::create_task(STACK_MAIN.take(), main_task, 0, 3);
    sched::start();
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n[KERNEL PANIC] {}", info);
    arch::exit_qemu(false);
}
