//! Entry point, exception vectors, atomics helpers, and fault reporting.

use core::arch::global_asm;

use crate::println;

// Register save frame (80 bytes, 16-byte aligned), lowest address first:
//   0: a0   4: PS   8: EPC1   12: SAR   16..72: a2..a15
global_asm!(
    r#"
    .section .vectors, "ax"
    .global _vector_base
    .balign 256
_vector_base:
    .org 0x10
    j _unexpected
    .org 0x20
    j _unexpected
    .org 0x30
    wsr a0, excsave1
    j _exception_entry
    .org 0x50
    wsr a0, excsave1
    j _exception_entry
    .org 0x70
    j _unexpected
    .org 0x80

    .section .text._start, "ax"
    .literal_position
    .balign 4
    .global _start
_start:
    movi a2, 0
    wsr a2, intenable
    movi a2, 0x2f
    wsr a2, ps
    rsync
    movi a2, _vector_base
    wsr a2, vecbase
    rsync
    movi a1, _main_stack_top
    movi a2, _sbss
    movi a3, _ebss
    movi a4, 0
1:  bgeu a2, a3, 2f
    s32i a4, a2, 0
    addi a2, a2, 4
    j 1b
2:  movi a0, lx106_boot
    callx0 a0

    .balign 4
_unexpected:
    movi a1, _isr_stack_top
    movi a2, 0x2f
    wsr a2, ps
    rsync
    movi a0, lx106_unexpected
    callx0 a0

    .balign 4
_exception_entry:
    addi a1, a1, -80
    rsr a0, excsave1
    s32i a0, a1, 0
    s32i a2, a1, 16
    s32i a3, a1, 20
    s32i a4, a1, 24
    s32i a5, a1, 28
    s32i a6, a1, 32
    s32i a7, a1, 36
    s32i a8, a1, 40
    s32i a9, a1, 44
    s32i a10, a1, 48
    s32i a11, a1, 52
    s32i a12, a1, 56
    s32i a13, a1, 60
    s32i a14, a1, 64
    s32i a15, a1, 68
    rsr a4, ps
    s32i a4, a1, 4
    rsr a4, epc1
    s32i a4, a1, 8
    rsr a4, sar
    s32i a4, a1, 12
    mov a2, a1
    rsr a3, exccause
    movi a1, _isr_stack_top
    movi a4, 0x21
    wsr a4, ps
    rsync
    movi a0, lx106_exception
    callx0 a0

    /* a2 = stack pointer of the frame to resume */
    .global _restore_frame
_restore_frame:
    mov a1, a2
    l32i a4, a1, 4
    wsr a4, ps
    rsync
    l32i a4, a1, 8
    wsr a4, epc1
    l32i a4, a1, 12
    wsr a4, sar
    l32i a0, a1, 0
    l32i a2, a1, 16
    l32i a3, a1, 20
    l32i a4, a1, 24
    l32i a5, a1, 28
    l32i a6, a1, 32
    l32i a7, a1, 36
    l32i a8, a1, 40
    l32i a9, a1, 44
    l32i a10, a1, 48
    l32i a11, a1, 52
    l32i a12, a1, 56
    l32i a13, a1, 60
    l32i a14, a1, 64
    l32i a15, a1, 68
    addi a1, a1, 80
    rsync
    rfe
"#
);

unsafe extern "C" {
    fn ferros_main() -> !;
}

/// Called by `_start` with `.bss` cleared and interrupts masked.
#[unsafe(no_mangle)]
extern "C" fn lx106_boot() -> ! {
    const WDT_CTL: *mut u32 = 0x6000_0900 as *mut u32;
    // SAFETY: Clears the hardware watchdog enable bit, then unmasks interrupts
    // at CPU level (none are enabled in INTENABLE except the kernel's own).
    unsafe {
        WDT_CTL.write_volatile(WDT_CTL.read_volatile() & !1);
        #[cfg(all(feature = "esp8266-160mhz", not(feature = "qemu-lx106")))]
        clock_160mhz();
        super::context::init_interrupts();
        ferros_main()
    }
}

/// Set the PLL to 80 MHz from the 26 MHz crystal, then double the CPU clock.
#[cfg(all(feature = "esp8266-160mhz", not(feature = "qemu-lx106")))]
unsafe fn clock_160mhz() {
    type WriteReg = extern "C" fn(block: u32, host: u32, reg: u32, value: u32);
    const ROM_I2C_WRITE_REG: usize = 0x4000_72D8;
    const DPORT_CTL: *mut u32 = 0x3FF0_0014 as *mut u32;
    // SAFETY: Documented boot ROM function and clock-doubler bit (same values as
    // Espressif's SDK uses for a 26 MHz crystal).
    unsafe {
        let write: WriteReg = core::mem::transmute(ROM_I2C_WRITE_REG);
        write(103, 4, 1, 0x88);
        write(103, 4, 2, 0x91);
        DPORT_CTL.write_volatile(DPORT_CTL.read_volatile() | 1);
    }
}

/// NMI, debug, and double exceptions.
#[unsafe(no_mangle)]
extern "C" fn lx106_unexpected() -> ! {
    println!("\n[FAULT] NMI, debug or double exception");
    crate::arch::exit_qemu(false)
}

/// Print a CPU fault and halt.
pub fn report_fault(frame: u32, cause: u32) -> ! {
    let vaddr: u32;
    // SAFETY: Reading EXCVADDR has no side effects; `frame` was just written by
    // `_exception_entry`.
    let (a0, epc) = unsafe {
        core::arch::asm!("rsr {0}, excvaddr", out(reg) vaddr, options(nomem, nostack));
        let f = frame as *const u32;
        (f.read_volatile(), f.add(2).read_volatile())
    };
    let name = match cause {
        0 => "illegal instruction",
        2 => "instruction fetch error",
        3 => "load/store error",
        6 => "divide by zero",
        9 => "unaligned load/store",
        20 => "instruction fetch prohibited",
        28 => "load prohibited",
        29 => "store prohibited",
        _ => "other",
    };
    println!("\n[FAULT] exception {} ({})", cause, name);
    println!("  pc={:#010x} a0={:#010x} addr={:#010x} sp={:#010x}", epc, a0, vaddr, frame + 80);
    if let Some((id, base, _, top)) = crate::kernel::sched::current_task_stack_info() {
        println!("  task {} stack [{:#010x}..{:#010x}]", id, base, top);
    }
    crate::arch::exit_qemu(false)
}

// The LX106 has no compare-and-swap instruction. The compiler turns atomic
// operations into these calls, which mask interrupts instead (single core).
macro_rules! atomic_ops {
    ($t:ty, $load:ident, $store:ident, $swap:ident, $cas:ident,
     $($name:ident => |$a:ident, $b:ident| $e:expr),*) => {
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $load(p: *const $t, _order: i32) -> $t {
            // SAFETY: Aligned word and byte loads are atomic on this CPU.
            unsafe { p.read_volatile() }
        }
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $store(p: *mut $t, v: $t, _order: i32) {
            // SAFETY: Aligned word and byte stores are atomic on this CPU.
            unsafe { p.write_volatile(v) }
        }
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $cas(
            p: *mut $t, expected: *mut $t, new: $t, _ok: i32, _fail: i32,
        ) -> bool {
            let s = crate::arch::irq_save_disable();
            // SAFETY: Pointers come from the compiler; interrupts are masked.
            let same = unsafe {
                let cur = p.read_volatile();
                let same = cur == *expected;
                if same {
                    p.write_volatile(new);
                } else {
                    *expected = cur;
                }
                same
            };
            crate::arch::irq_restore(s);
            same
        }
        atomic_ops!(@rmw $t, $swap => |_a, b| b);
        $(atomic_ops!(@rmw $t, $name => |$a, $b| $e);)*
    };
    (@rmw $t:ty, $name:ident => |$a:ident, $b:ident| $e:expr) => {
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $name(p: *mut $t, $b: $t, _order: i32) -> $t {
            let s = crate::arch::irq_save_disable();
            // SAFETY: Pointer comes from the compiler; interrupts are masked.
            let $a = unsafe { p.read_volatile() };
            let old = $a;
            unsafe { p.write_volatile($e) };
            crate::arch::irq_restore(s);
            old
        }
    };
}
atomic_ops!(u32, __atomic_load_4, __atomic_store_4, __atomic_exchange_4, __atomic_compare_exchange_4,
    __atomic_fetch_add_4 => |a, b| a.wrapping_add(b),
    __atomic_fetch_sub_4 => |a, b| a.wrapping_sub(b),
    __atomic_fetch_or_4 => |a, b| a | b,
    __atomic_fetch_and_4 => |a, b| a & b);
atomic_ops!(u8, __atomic_load_1, __atomic_store_1, __atomic_exchange_1, __atomic_compare_exchange_1,
    __atomic_fetch_or_1 => |a, b| a | b,
    __atomic_fetch_and_1 => |a, b| a & b);
