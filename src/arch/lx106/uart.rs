//! ESP8266 UART0 (TXD0 = GPIO1, wired to the USB chip on a NodeMCU).
//!
//! Output that does not fit in the 128-byte hardware FIFO goes to a RAM buffer,
//! which the tick interrupt empties. Printing only has to wait when the buffer
//! is full too, or when no tick is running.

use core::cell::UnsafeCell;

const UART_FIFO: *mut u32 = 0x6000_0000 as *mut u32;
#[cfg(not(feature = "qemu-lx106"))]
const UART_STATUS: *const u32 = 0x6000_001C as *const u32;
const UART_CLKDIV: *mut u32 = 0x6000_0014 as *mut u32;
const UART_CONF0: *mut u32 = 0x6000_0020 as *mut u32;
const IOMUX_U0TXD: *mut u32 = 0x6000_0818 as *mut u32;

const BAUD: u32 = 115_200;
const FIFO_LIMIT: u32 = 126;
/// RAM buffer size. Must be a power of two.
const BUF: usize = 1024;

struct Tx {
    buf: [u8; BUF],
    head: usize,
    tail: usize,
}
struct Shared(UnsafeCell<Tx>);
// SAFETY: Single core. Every access happens with interrupts masked or from the
// interrupt handler, which cannot nest.
unsafe impl Sync for Shared {}
static TX: Shared = Shared(UnsafeCell::new(Tx { buf: [0; BUF], head: 0, tail: 0 }));

pub fn init() {
    // SAFETY: ESP8266 UART0 and pin mux registers.
    unsafe {
        IOMUX_U0TXD.write_volatile(0); // function 0: U0TXD
        UART_CLKDIV.write_volatile((crate::config::UART_CLOCK_HZ + BAUD / 2) / BAUD);
        // 8 data bits, no parity, 1 stop bit; pulse both FIFO resets.
        let conf = (3 << 2) | (1 << 4);
        UART_CONF0.write_volatile(conf | (3 << 17));
        UART_CONF0.write_volatile(conf);
    }
}

#[cfg(not(feature = "qemu-lx106"))]
fn fifo_level() -> u32 {
    // SAFETY: Reading the status register has no side effects.
    (unsafe { UART_STATUS.read_volatile() } >> 16) & 0xFF
}

/// QEMU has no ESP8266 UART. Model a FIFO that empties at 115200 baud, so tests
/// see the same delays as the board.
#[cfg(feature = "qemu-lx106")]
static MODEL: UnsafeSync = UnsafeSync(UnsafeCell::new((0, 0)));
#[cfg(feature = "qemu-lx106")]
struct UnsafeSync(UnsafeCell<(u32, u32)>);
#[cfg(feature = "qemu-lx106")]
// SAFETY: Same rule as `Shared`.
unsafe impl Sync for UnsafeSync {}
#[cfg(feature = "qemu-lx106")]
fn fifo_level() -> u32 {
    const PER_BYTE: u32 = crate::config::CPU_CLOCK_HZ / (BAUD / 10);
    let now = super::context::ccount();
    // SAFETY: Interrupts are masked by the caller.
    let (level, since) = unsafe { &mut *MODEL.0.get() };
    let sent = now.wrapping_sub(*since) / PER_BYTE;
    if sent >= *level {
        *level = 0;
        *since = now;
    } else {
        *level -= sent;
        *since = since.wrapping_add(sent * PER_BYTE);
    }
    *level
}

fn fifo_write(byte: u8) {
    // SAFETY: Writing the FIFO register queues one byte.
    unsafe { UART_FIFO.write_volatile(byte as u32) };
    #[cfg(feature = "qemu-lx106")]
    // SAFETY: Interrupts are masked. QEMU simcall 4: write(fd = 1, buf, 1).
    unsafe {
        (*MODEL.0.get()).0 += 1;
        let b = byte;
        core::arch::asm!(".byte 0x00, 0x51, 0x00",
            inout("a2") 4u32 => _, inout("a3") 1u32 => _,
            in("a4") &b as *const u8, in("a5") 1u32);
    }
}

/// Move buffered bytes to the FIFO while there is room. Interrupts must be
/// masked, or the caller must be the interrupt handler.
#[inline]
pub(super) fn drain() {
    // SAFETY: See the function's contract.
    let tx = unsafe { &mut *TX.0.get() };
    if tx.head == tx.tail {
        return;
    }
    let mut room = FIFO_LIMIT.saturating_sub(fifo_level());
    while room > 0 && tx.head != tx.tail {
        fifo_write(tx.buf[tx.tail % BUF]);
        tx.tail = tx.tail.wrapping_add(1);
        room -= 1;
    }
}

#[inline(never)]
pub fn putc(byte: u8) {
    let s = super::context::irq_save_disable();
    loop {
        drain();
        // SAFETY: Interrupts are masked.
        let tx = unsafe { &mut *TX.0.get() };
        if tx.head == tx.tail && fifo_level() < FIFO_LIMIT {
            fifo_write(byte);
            break;
        }
        if super::context::systick_enabled() && tx.head.wrapping_sub(tx.tail) < BUF {
            tx.buf[tx.head % BUF] = byte;
            tx.head = tx.head.wrapping_add(1);
            break;
        }
    }
    super::context::irq_restore(s);
}

/// Wait until all output has been sent. Used before a halt or restart.
pub fn flush() {
    let s = super::context::irq_save_disable();
    loop {
        drain();
        // SAFETY: Interrupts are masked.
        let tx = unsafe { &*TX.0.get() };
        if tx.head == tx.tail && fifo_level() == 0 {
            break;
        }
    }
    super::context::irq_restore(s);
}
