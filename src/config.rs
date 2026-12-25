//! Kernel-wide configuration constants for ferros.

/// Number of fixed priority levels (0 = highest, 31 = lowest / idle).
pub const MAX_PRIORITIES: usize = 32;

/// Maximum number of concurrent tasks (including the idle task).
pub const MAX_TASKS: usize = 16;

/// Default task stack size in bytes (must be a multiple of 32 for MPU alignment).
pub const DEFAULT_STACK_SIZE: usize = 1024;

/// Measured QEMU `lm3s6965evb` SysTick clock frequency in Hz (12.5 MHz:
/// `system_clock_scale = 80 ns` per tick).
#[cfg(not(target_arch = "xtensa"))]
pub const CPU_CLOCK_HZ: u32 = 12_500_000;

/// ESP8266 clock right after the boot ROM: 52 MHz with the 26 MHz crystal used
/// on NodeMCU boards. The PLL is left as the ROM set it.
#[cfg(target_arch = "xtensa")]
pub const CPU_CLOCK_HZ: u32 = 52_000_000;

/// System tick frequency in Hz (1 kHz = 1 ms per tick).
pub const TICK_RATE_HZ: u32 = 1000;

/// Round-robin time slice in ticks for tasks sharing the same priority.
pub const TIME_SLICE_TICKS: u32 = 10;

/// Maximum number of active software timers.
pub const MAX_TIMERS: usize = 8;

/// Priority of the software timer service task (0 = highest).
pub const TIMER_TASK_PRIO: u8 = 2;

/// Stack size in bytes for the software timer service task.
pub const TIMER_TASK_STACK_SIZE: usize = 1024;

/// Size of the MPU no-access stack guard region in bytes (must be a power of 2 >= 32).
pub const MPU_GUARD_SIZE: usize = 32;

/// When `true`, a possible deadlock detected by the idle task panics instead of
/// only printing a warning report.
pub const DEADLOCK_PANIC: bool = cfg!(feature = "deadlock-panic");
