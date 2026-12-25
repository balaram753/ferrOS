//! ESP8266 UART0 (TXD0 = GPIO1, wired to the USB chip on a NodeMCU).

const UART_FIFO: *mut u32 = 0x6000_0000 as *mut u32;
const UART_STATUS: *const u32 = 0x6000_001C as *const u32;
const UART_CLKDIV: *mut u32 = 0x6000_0014 as *mut u32;
const UART_CONF0: *mut u32 = 0x6000_0020 as *mut u32;
const IOMUX_U0TXD: *mut u32 = 0x6000_0818 as *mut u32;

const BAUD: u32 = 115_200;

pub fn init() {
    // SAFETY: ESP8266 UART0 and pin mux registers.
    unsafe {
        flush();
        IOMUX_U0TXD.write_volatile(0); // function 0: U0TXD
        UART_CLKDIV.write_volatile((crate::config::CPU_CLOCK_HZ + BAUD / 2) / BAUD);
        // 8 data bits, no parity, 1 stop bit; pulse both FIFO resets.
        let conf = (3 << 2) | (1 << 4);
        UART_CONF0.write_volatile(conf | (3 << 17));
        UART_CONF0.write_volatile(conf);
    }
}

fn tx_count() -> u32 {
    // SAFETY: Reading the status register has no side effects.
    (unsafe { UART_STATUS.read_volatile() } >> 16) & 0xFF
}

/// Wait until everything queued has left the FIFO.
pub fn flush() {
    while tx_count() != 0 {}
}

pub fn putc(byte: u8) {
    while tx_count() >= 126 {}
    // SAFETY: Writing the FIFO register queues one byte.
    unsafe { UART_FIFO.write_volatile(byte as u32) };
    #[cfg(feature = "qemu-lx106")]
    // SAFETY: QEMU simcall 4: write(fd = 1, buf, 1).
    unsafe {
        let b = byte;
        core::arch::asm!(".byte 0x00, 0x51, 0x00",
            inout("a2") 4u32 => _, inout("a3") 1u32 => _,
            in("a4") &b as *const u8, in("a5") 1u32);
    }
}
