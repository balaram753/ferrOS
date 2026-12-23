//! ferros side of the ferros vs FreeRTOS benchmark. Mirrors freertos/bench.c.
#![no_std]
#![no_main]
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
use ferros::arch;
use ferros::kernel::sched;
use ferros::kernel::sync::{EventFlags, Mutex, Queue, Semaphore, WaitMode};
use ferros::kernel::task::StaticStack;

const N: u32 = 1000;
const MAIN: u8 = 10;
const HIGH: u8 = 5;

static A: Semaphore = Semaphore::new(0, 1);
static B: Semaphore = Semaphore::new(0, 1);
static U: Semaphore = Semaphore::new(0, 1);
static YS: Semaphore = Semaphore::new(0, 1);
static MS: Semaphore = Semaphore::new(0, 1);
static IS: Semaphore = Semaphore::new(0, 1);
static M: Mutex<u32> = Mutex::new(0);
static QU: Queue<u32, 8> = Queue::new();
static QH: Queue<u32, 8> = Queue::new();
static EV: EventFlags = EventFlags::new();
static CNT: AtomicU32 = AtomicU32::new(0);
static T0: AtomicU32 = AtomicU32::new(0);
static SUM: AtomicU32 = AtomicU32::new(0);

#[inline(always)]
fn cvr() -> u32 {
    unsafe { (0xE000_E018 as *const u32).read_volatile() }
}
fn t_start() -> u32 {
    arch::init_systick(0x00FF_FFFF);
    while cvr() == 0 {}
    cvr()
}
fn puts(s: &str) {
    for b in s.bytes() {
        arch::uart_putc(b);
    }
}
fn putn(mut v: u32) {
    let mut b = [0u8; 10];
    let mut i = 10;
    loop {
        i -= 1;
        b[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for c in &b[i..] {
        arch::uart_putc(*c);
    }
}
fn report(name: &str, cycles: u32, ops: u32) {
    if CNT.load(Relaxed) != ops {
        puts("BAD_COUNT ");
    }
    CNT.store(0, Relaxed);
    puts("R ");
    puts(name);
    puts(" ");
    putn(cycles);
    puts(" ");
    putn(ops);
    puts("\n");
}
#[inline(always)]
fn hit() {
    CNT.store(CNT.load(Relaxed) + 1, Relaxed);
}

extern "C" fn h_yield(_: usize) -> ! {
    loop {
        YS.take().unwrap();
        for _ in 0..N {
            hit();
            sched::yield_now();
        }
    }
}
extern "C" fn h_pp(_: usize) -> ! {
    loop {
        A.take().unwrap();
        hit();
        B.give().unwrap();
    }
}
extern "C" fn h_q(_: usize) -> ! {
    loop {
        let _ = core::hint::black_box(QH.recv());
        hit();
    }
}
extern "C" fn h_ev(_: usize) -> ! {
    loop {
        EV.wait(1, WaitMode::Any, true).unwrap();
        hit();
    }
}
extern "C" fn h_susp(_: usize) -> ! {
    let me = sched::current_task();
    loop {
        sched::suspend(me);
        hit();
    }
}
extern "C" fn h_mtx(_: usize) -> ! {
    loop {
        MS.take().unwrap();
        let mut g = M.lock();
        *g += 1;
        hit();
        drop(g);
    }
}
extern "C" fn h_isr(_: usize) -> ! {
    loop {
        IS.take().unwrap();
        let t = cvr();
        SUM.store(SUM.load(Relaxed) + (T0.load(Relaxed) - t), Relaxed);
        hit();
    }
}
fn irq0() {
    T0.store(cvr(), Relaxed);
    let _ = IS.give_from_isr();
}

static S0: StaticStack<2048> = StaticStack::new();
static S1: StaticStack<1024> = StaticStack::new();
static S2: StaticStack<1024> = StaticStack::new();
static S3: StaticStack<1024> = StaticStack::new();
static S4: StaticStack<1024> = StaticStack::new();
static S5: StaticStack<1024> = StaticStack::new();
static S6: StaticStack<1024> = StaticStack::new();
static S7: StaticStack<1024> = StaticStack::new();

extern "C" fn bench(_: usize) -> ! {
    sched::create_task(S1.take(), h_yield, 0, MAIN);
    sched::create_task(S2.take(), h_pp, 0, HIGH);
    sched::create_task(S3.take(), h_q, 0, HIGH);
    sched::create_task(S4.take(), h_ev, 0, HIGH);
    let hs = sched::create_task(S5.take(), h_susp, 0, HIGH);
    sched::create_task(S6.take(), h_mtx, 0, HIGH);
    sched::create_task(S7.take(), h_isr, 0, HIGH);
    sched::yield_now(); // let h_yield reach its semaphore
    arch::register_irq0(irq0);

    // Self check: 1,000,000 iterations of a 2-instruction loop = 2,000,000 instructions.
    let t = t_start();
    unsafe { core::arch::asm!("1: subs {0}, #1", "bne 1b", inout(reg) 1_000_000u32 => _) };
    let e = t - cvr();
    CNT.store(1_000_000, Relaxed);
    report("calibration", e, 1_000_000);

    YS.give().unwrap();
    let t = t_start();
    for _ in 0..N {
        hit();
        sched::yield_now();
    }
    let e = t - cvr();
    sched::yield_now();
    report("yield_switch", e, 2 * N);

    let t = t_start();
    for _ in 0..N {
        U.give().unwrap();
        U.take().unwrap();
        hit();
    }
    let e = t - cvr();
    report("sem_uncontended", e, N);

    let t = t_start();
    for _ in 0..N {
        let mut g = M.lock();
        *g += 1;
        drop(g);
        hit();
    }
    let e = t - cvr();
    report("mutex_uncontended", e, N);

    let t = t_start();
    for i in 0..N {
        QU.send(i).unwrap();
        let _ = core::hint::black_box(QU.recv());
        hit();
    }
    let e = t - cvr();
    report("queue_uncontended", e, N);

    let t = t_start();
    for _ in 0..N {
        A.give().unwrap();
        B.take().unwrap();
    }
    let e = t - cvr();
    report("sem_pingpong", e, N);

    let t = t_start();
    for i in 0..N {
        QH.send(i).unwrap();
    }
    let e = t - cvr();
    report("queue_handoff", e, N);

    let t = t_start();
    for _ in 0..N {
        EV.set(1);
    }
    let e = t - cvr();
    report("event_wake", e, N);

    let t = t_start();
    for _ in 0..N {
        sched::resume(hs);
    }
    let e = t - cvr();
    report("resume_suspend", e, N);

    let t = t_start();
    for _ in 0..N {
        let mut g = M.lock();
        MS.give().unwrap();
        *g += 1;
        drop(g);
    }
    let e = t - cvr();
    report("mutex_contended_pi", e, N);

    let _ = t_start();
    SUM.store(0, Relaxed);
    for _ in 0..N {
        arch::pend_irq0();
    }
    let e = SUM.load(Relaxed);
    report("isr_to_task", e, N);

    let t = t_start();
    for _ in 0..N {
        unsafe {
            (0xE000_ED04 as *mut u32).write_volatile(1 << 26);
            core::arch::asm!("dsb", "isb");
        }
        hit();
    }
    let e = t - cvr();
    report("tick_isr", e, N);

    puts("S sem ");
    putn(core::mem::size_of::<Semaphore>() as u32);
    puts("\nS mutex_u32 ");
    putn(core::mem::size_of::<Mutex<u32>>() as u32);
    puts("\nS queue_8xu32 ");
    putn(core::mem::size_of::<Queue<u32, 8>>() as u32);
    puts("\nS event ");
    putn(core::mem::size_of::<EventFlags>() as u32);
    puts("\nDONE\n");
    arch::exit_qemu(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn ferros_main() -> ! {
    arch::init_uart();
    sched::create_task(S0.take(), bench, 0, MAIN);
    sched::start();
}
#[panic_handler]
fn panic(i: &PanicInfo) -> ! {
    ferros::println!("PANIC {}", i);
    arch::exit_qemu(false);
}
