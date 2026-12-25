//! Stage regression test suites (selected via Cargo features).

pub mod stage1;

#[cfg(feature = "test-stage2")]
pub mod stage2;

#[cfg(feature = "test-stage3")]
pub mod stage3;

#[cfg(feature = "test-stage4")]
pub mod stage4;

#[cfg(feature = "test-stage5a")]
pub mod stage5a;

#[cfg(feature = "test-stage5b")]
pub mod stage5b;

#[cfg(feature = "test-stage6")]
pub mod stage6;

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
pub mod stage7;

#[cfg(any(feature = "test-stage8", feature = "deadlock-panic"))]
pub mod stage8;

/// Short tick used to force frequent switches: 1,200 cycles at 12.5 MHz (96 us),
/// or 192 us on other clocks.
#[allow(dead_code)]
#[cfg(target_arch = "arm")]
pub const FAST_TICK: u32 = 1199;
#[allow(dead_code)]
#[cfg(not(target_arch = "arm"))]
pub const FAST_TICK: u32 = ferros::config::CPU_CLOCK_HZ / 5_200 - 1;
