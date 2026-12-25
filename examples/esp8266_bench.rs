//! ferrOS side of the ESP8266 benchmark. Mirrors benchmarks/esp8266/freertos/bench.c.
//!
//! `scan_*` is a simulated network scan: generated beacon frames, no radio.
#![no_std]
#![no_main]
#![cfg_attr(target_arch = "xtensa", feature(asm_experimental_arch))]
#![cfg(target_arch = "xtensa")]
use core::panic::PanicInfo;
use ferros::arch;
use ferros::kernel::sched;
use ferros::kernel::sync::{EventFlags, Mutex, Queue, Semaphore, WaitMode};
use ferros::kernel::task::StaticStack;

/// A volatile word, matching the `volatile uint32_t` globals of the C version.
struct Word(core::cell::UnsafeCell<u32>);
// SAFETY: Word access is atomic on this CPU and each counter has one writer.
unsafe impl Sync for Word {}
struct Relaxed;
impl Word {
    const fn new(v: u32) -> Self {
        Self(core::cell::UnsafeCell::new(v))
    }
    #[inline(always)]
    fn load(&self, _: Relaxed) -> u32 {
        unsafe { self.0.get().read_volatile() }
    }
    #[inline(always)]
    fn store(&self, v: u32, _: Relaxed) {
        unsafe { self.0.get().write_volatile(v) }
    }
}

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
static CNT: Word = Word::new(0);
static T0: Word = Word::new(0);
static SUM: Word = Word::new(0);

use arch::lx106::context::ccount as cc;
const TICK: u32 = ferros::config::CPU_CLOCK_HZ / ferros::config::TICK_RATE_HZ;

/// Measurements run without the tick unless they say otherwise.
fn t_start() -> u32 {
    arch::stop_systick();
    cc()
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
        let t = cc();
        SUM.store(SUM.load(Relaxed) + t.wrapping_sub(T0.load(Relaxed)), Relaxed);
        hit();
    }
}
fn irq0() {
    if SCAN_MODE.load(Relaxed) != 0 {
        scan_isr();
        return;
    }
    T0.store(cc(), Relaxed);
    let _ = IS.give_from_isr();
}

#[inline(never)]
fn spin(n: u32) {
    unsafe { core::arch::asm!("1: addi {0}, {0}, -1", "bnez {0}, 1b", inout(reg) n => _) };
}

const FRAMES: u32 = 1300;
const APS: u32 = 24;
const FLEN: usize = 64;

#[derive(Clone, Copy)]
struct Ap {
    bssid: [u8; 6],
    ssid: [u8; 12],
    ssid_len: u8,
    chan: u8,
    rssi: i8,
    seen: u32,
}
struct Table {
    aps: [Ap; 32],
    n: usize,
}
const NO_AP: Ap = Ap { bssid: [0; 6], ssid: [0; 12], ssid_len: 0, chan: 0, rssi: -128, seen: 0 };
static TABLE: Mutex<Table> = Mutex::new(Table { aps: [NO_AP; 32], n: 0 });

struct Pool(core::cell::UnsafeCell<[[u8; FLEN]; 8]>);
// SAFETY: A slot is written before its number is queued and read after.
unsafe impl Sync for Pool {}
static POOL: Pool = Pool(core::cell::UnsafeCell::new([[0; FLEN]; 8]));
static STAMP: [Word; 8] = [const { Word::new(0) }; 8];
static FQ: Queue<u32, 8> = Queue::new();
static SD: Semaphore = Semaphore::new(0, 1);
static SCAN_MODE: Word = Word::new(0);
static SCAN_N: Word = Word::new(0);
static DROPPED: Word = Word::new(0);
static WAKE_SUM: Word = Word::new(0);
static WAKE_MAX: Word = Word::new(0);

fn make_beacon(f: &mut [u8; FLEN], n: u32) {
    let ap = (n * 7) % APS;
    f[0] = 0x80;
    f[4] = 0xFF;
    f[16..22].copy_from_slice(&[0x02, 0x11, 0x22, 0x33, 0x44, ap as u8]);
    f[36..43].copy_from_slice(&[0, 5, b'n', b'e', b't', b'0' + (ap / 10) as u8, b'0' + (ap % 10) as u8]);
    f[43..49].copy_from_slice(&[1, 4, 0x82, 0x84, 0x8B, 0x96]);
    f[49..52].copy_from_slice(&[3, 1, (1 + ap % 13) as u8]);
    f[63] = (-(40 + ((n * 13) % 50) as i32)) as u8;
}
fn scan_isr() {
    let n = SCAN_N.load(Relaxed);
    SCAN_N.store(n + 1, Relaxed);
    let slot = n & 7;
    STAMP[slot as usize].store(cc(), Relaxed);
    if FQ.send_from_isr(slot).is_err() {
        DROPPED.store(DROPPED.load(Relaxed) + 1, Relaxed);
    }
}
fn parse(f: &[u8; FLEN], t: &mut Table) -> bool {
    if f[0] != 0x80 {
        return false;
    }
    let (mut ssid, mut chan): (&[u8], u8) = (&[], 0);
    let mut i = 36;
    while i + 2 <= FLEN - 1 {
        let (id, len) = (f[i], f[i + 1] as usize);
        let Some(body) = f.get(i + 2..i + 2 + len) else { return false };
        match id {
            0 => ssid = body,
            3 => {
                chan = body.first().copied().unwrap_or(0);
                break;
            }
            _ => {}
        }
        i += 2 + len;
    }
    if ssid.is_empty() || chan == 0 || ssid.len() > 12 {
        return false;
    }
    let k = (0..t.n)
        .find(|&k| (0..6).all(|j| t.aps[k].bssid[j] == f[16 + j]))
        .unwrap_or(t.n);
    let known = k < t.n;
    let Some(a) = t.aps.get_mut(k) else { return false };
    if !known {
        t.n += 1;
        for j in 0..6 {
            a.bssid[j] = f[16 + j];
        }
        for (d, s) in a.ssid.iter_mut().zip(ssid) {
            *d = *s;
        }
        a.ssid_len = ssid.len() as u8;
        a.chan = chan;
    }
    a.rssi = a.rssi.max(f[63] as i8);
    a.seen += 1;
    true
}
extern "C" fn h_scan(_: usize) -> ! {
    let mut got = 0;
    loop {
        let slot = FQ.recv().unwrap() as usize;
        let w = cc().wrapping_sub(STAMP[slot].load(Relaxed));
        WAKE_SUM.store(WAKE_SUM.load(Relaxed) + w, Relaxed);
        if w > WAKE_MAX.load(Relaxed) {
            WAKE_MAX.store(w, Relaxed);
        }
        let mut t = TABLE.lock();
        // SAFETY: This slot is not rewritten until 8 frames later.
        if parse(unsafe { &(*POOL.0.get())[slot] }, &mut t) {
            hit();
        }
        drop(t);
        got += 1;
        if got == FRAMES {
            got = 0;
            SD.give().unwrap();
        }
    }
}
fn scan() {
    sched::create_task(S8.take(), h_scan, 0, HIGH);
    SCAN_MODE.store(1, Relaxed);
    let mut total = 0;
    arch::init_systick(TICK - 1); // a real system keeps its tick running
    for n in 0..FRAMES {
        // SAFETY: The parser has finished with this slot.
        make_beacon(unsafe { &mut (*POOL.0.get())[(n & 7) as usize] }, n);
        let t = cc();
        arch::pend_irq0();
        total += cc().wrapping_sub(t);
    }
    SD.take().unwrap();
    arch::stop_systick();
    SCAN_MODE.store(0, Relaxed);
    report("scan_frame", total, FRAMES);
    CNT.store(FRAMES, Relaxed);
    report("scan_wake", WAKE_SUM.load(Relaxed), FRAMES);
    puts("SCAN aps ");
    putn(TABLE.lock().n as u32);
    puts(" dropped ");
    putn(DROPPED.load(Relaxed));
    puts(" wake_max ");
    putn(WAKE_MAX.load(Relaxed));
    puts("\n");
}

static S8: StaticStack<1024> = StaticStack::new();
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
    unsafe { core::arch::asm!("1: addi {0}, {0}, -1", "bnez {0}, 1b", inout(reg) 1_000_000u32 => _) };
    let e = cc().wrapping_sub(t);
    CNT.store(1_000_000, Relaxed);
    report("calibration", e, 1_000_000);

    YS.give().unwrap();
    let t = t_start();
    for _ in 0..N {
        hit();
        sched::yield_now();
    }
    let e = cc().wrapping_sub(t);
    sched::yield_now();
    report("yield_switch", e, 2 * N);

    let t = t_start();
    for _ in 0..N {
        U.give().unwrap();
        U.take().unwrap();
        hit();
    }
    let e = cc().wrapping_sub(t);
    report("sem_uncontended", e, N);

    let t = t_start();
    for _ in 0..N {
        let mut g = M.lock();
        *g += 1;
        drop(g);
        hit();
    }
    let e = cc().wrapping_sub(t);
    report("mutex_uncontended", e, N);

    let t = t_start();
    for i in 0..N {
        QU.send(i).unwrap();
        let _ = core::hint::black_box(QU.recv());
        hit();
    }
    let e = cc().wrapping_sub(t);
    report("queue_uncontended", e, N);

    let t = t_start();
    for _ in 0..N {
        A.give().unwrap();
        B.take().unwrap();
    }
    let e = cc().wrapping_sub(t);
    report("sem_pingpong", e, N);

    let t = t_start();
    for i in 0..N {
        QH.send(i).unwrap();
    }
    let e = cc().wrapping_sub(t);
    report("queue_handoff", e, N);

    let t = t_start();
    for _ in 0..N {
        EV.set(1);
    }
    let e = cc().wrapping_sub(t);
    report("event_wake", e, N);

    let t = t_start();
    for _ in 0..N {
        sched::resume(hs);
    }
    let e = cc().wrapping_sub(t);
    report("resume_suspend", e, N);

    let t = t_start();
    for _ in 0..N {
        let mut g = M.lock();
        MS.give().unwrap();
        *g += 1;
        drop(g);
    }
    let e = cc().wrapping_sub(t);
    report("mutex_contended_pi", e, N);

    let _ = t_start();
    SUM.store(0, Relaxed);
    for _ in 0..N {
        arch::pend_irq0();
    }
    let e = SUM.load(Relaxed);
    report("isr_to_task", e, N);

    // Cost of one 1 kHz tick: the same loop with and without ticks.
    let t = t_start();
    spin(5_200_000 / 4);
    let base = cc().wrapping_sub(t);
    arch::init_systick(TICK - 1);
    let t = cc();
    spin(5_200_000 / 4);
    let e = cc().wrapping_sub(t) - base;
    arch::stop_systick();
    CNT.store(100, Relaxed);
    report("tick_isr", e, 100);

    scan();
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
    puts("\n\nBENCH ferrOS\n");
    sched::create_task(S0.take(), bench, 0, MAIN);
    sched::start();
}
#[panic_handler]
fn panic(i: &PanicInfo) -> ! {
    ferros::println!("PANIC {}", i);
    arch::exit_qemu(false);
}
