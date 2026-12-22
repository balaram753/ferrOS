//! Kernel `print!` and `println!` macros backed by `arch::uart_putc`.

use core::fmt::{self, Write};

use crate::arch;
use crate::kernel::crit;

struct UartWriter;

impl Write for UartWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            if byte == b'\n' {
                arch::uart_putc(b'\r');
            }
            arch::uart_putc(byte);
        }
        Ok(())
    }
}

/// Print formatted arguments to UART0 inside a critical section so lines from
/// tasks and ISRs do not interleave.
pub fn _print(args: fmt::Arguments) {
    crit::with_crit(|_| {
        let _ = UartWriter.write_fmt(args);
    });
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {
        $crate::kernel::print::_print(core::format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! println {
    () => {
        $crate::print!("\n")
    };
    ($($arg:tt)*) => {
        $crate::kernel::print::_print(core::format_args!("{}\n", core::format_args!($($arg)*)))
    };
}
