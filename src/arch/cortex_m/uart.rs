//! Minimal LM3S6965 UART0 driver (PL011-compatible Stellaris UART).
//!
//! Base address on `lm3s6965evb` is `0x4000_C000`.

const UART0_BASE: usize = 0x4000_C000;

/// UART Data Register (read/write byte).
const UARTDR: *mut u32 = UART0_BASE as *mut u32;
/// UART Flag Register.
const UARTFR: *const u32 = (UART0_BASE + 0x18) as *const u32;
/// UART Integer Baud-Rate Divisor.
const UARTIBRD: *mut u32 = (UART0_BASE + 0x24) as *mut u32;
/// UART Fractional Baud-Rate Divisor.
const UARTFBRD: *mut u32 = (UART0_BASE + 0x28) as *mut u32;
/// UART Line Control Register.
const UARTLCR_H: *mut u32 = (UART0_BASE + 0x2C) as *mut u32;
/// UART Control Register.
const UARTCTL: *mut u32 = (UART0_BASE + 0x30) as *mut u32;

/// Transmit FIFO Full bit in `UARTFR`.
const UARTFR_TXFF: u32 = 1 << 5;

/// Configure UART0 for 115200 8N1 (assuming 16 MHz / QEMU default clock).
pub fn init() {
    // SAFETY: `0x4000_C000` is the memory-mapped UART0 peripheral on LM3S6965.
    // Single-core initialization before any tasks or interrupts are enabled.
    unsafe {
        // Disable UART while configuring
        UARTCTL.write_volatile(0);
        // 115200 baud @ 16 MHz: 16_000_000 / (16 * 115200) = 8.6805
        UARTIBRD.write_volatile(8);
        UARTFBRD.write_volatile(44);
        // 8-bit, no parity, 1 stop bit, FIFOs enabled (WLEN = 0b11 << 5, FEN = 1 << 4)
        UARTLCR_H.write_volatile((0b11 << 5) | (1 << 4));
        // Enable UART, TX, and RX
        UARTCTL.write_volatile((1 << 0) | (1 << 8) | (1 << 9));
    }
}

/// Write a single byte to UART0, spinning while the TX FIFO is full.
pub fn putc(byte: u8) {
    // SAFETY: `UARTFR` and `UARTDR` are valid MMIO registers for LM3S6965 UART0.
    unsafe {
        while (UARTFR.read_volatile() & UARTFR_TXFF) != 0 {}
        UARTDR.write_volatile(byte as u32);
    }
}
