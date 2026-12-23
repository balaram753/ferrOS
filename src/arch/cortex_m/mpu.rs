//! ARMv7-M Memory Protection Unit (MPU) driver for stack guard regions.
//!
//! Region 0: Fixed 32-byte no-access guard under the MSP stack (`_msp_guard_start`).
//! Region 1: Dynamic 32-byte no-access guard at the bottom of the running task's stack.

const MPU_TYPE: *const u32 = 0xE000_ED90 as *const u32;
const MPU_CTRL: *mut u32 = 0xE000_ED94 as *mut u32;
const MPU_RNR: *mut u32 = 0xE000_ED98 as *mut u32;
const MPU_RBAR: *mut u32 = 0xE000_ED9C as *mut u32;
const MPU_RASR: *mut u32 = 0xE000_EDA0 as *mut u32;

const SCB_SHCSR: *mut u32 = 0xE000_ED24 as *mut u32;
const SHCSR_MEMFAULTENA: u32 = 1 << 16;

/// `ENABLE = 1` (bit 0), `HFNMIENA = 0` (bit 1), `PRIVDEFENA = 1` (bit 2).
const MPU_CTRL_ENABLE_PRIVDEF: u32 = (1 << 2) | (1 << 0);

/// `XN = 1` (bit 28), `AP = 0b000` (no access, bits 26:24), `SIZE = 4` (32B, bits 5:1), `ENABLE = 1`.
const RASR_GUARD_32B: u32 = (1 << 28) | (4 << 1) | 1;

unsafe extern "C" {
    static _msp_guard_start: u8;
    static _msp_stack_bottom: u8;
    static _stack_top: u8;
}

/// Return `(msp_guard_start, msp_stack_bottom, msp_stack_top)`.
#[inline]
pub fn msp_bounds() -> (usize, usize, usize) {
    (
        (&raw const _msp_guard_start) as usize,
        (&raw const _msp_stack_bottom) as usize,
        (&raw const _stack_top) as usize,
    )
}

/// Memory + instruction barrier after updating MPU regions.
#[inline]
fn mpu_barrier() {
    // SAFETY: `dsb` + `isb` synchronize MPU register writes before subsequent
    // memory accesses; `nomem` is omitted so the compiler cannot reorder accesses.
    unsafe {
        core::arch::asm!("dsb", "isb", options(nostack));
    }
}

/// Initialize the MPU with `PRIVDEFENA = 1`, `HFNMIENA = 0`, configure Region 0
/// as the fixed 32-byte MSP guard, and enable `MemManage` in `SCB.SHCSR`.
pub fn init() {
    // SAFETY: `MPU_TYPE` is read-only.
    let mpu_type = unsafe { MPU_TYPE.read_volatile() };
    let dregion = (mpu_type >> 8) & 0xFF;
    assert!(dregion >= 2, "MPU not present or insufficient regions (DREGION={})", dregion);

    let (msp_guard, _, _) = msp_bounds();
    assert!(msp_guard & 0x1F == 0, "MSP guard address not 32-byte aligned");

    // SAFETY: Configuring MPU Region 0 (MSP guard), disabling Region 1 until
    // the first task starts, enabling MPU (`PRIVDEFENA=1, HFNMIENA=0`), and
    // enabling MemManage fault handler in `SCB.SHCSR`.
    unsafe {
        MPU_CTRL.write_volatile(0);

        // Region 0: fixed MSP guard
        MPU_RNR.write_volatile(0);
        MPU_RBAR.write_volatile((msp_guard as u32) & !0x1F);
        MPU_RASR.write_volatile(RASR_GUARD_32B);

        // Region 1: disabled until first task is scheduled
        MPU_RNR.write_volatile(1);
        MPU_RBAR.write_volatile(0);
        MPU_RASR.write_volatile(0);

        MPU_CTRL.write_volatile(MPU_CTRL_ENABLE_PRIVDEF);
        mpu_barrier();

        let shcsr = SCB_SHCSR.read_volatile();
        SCB_SHCSR.write_volatile(shcsr | SHCSR_MEMFAULTENA);
        mpu_barrier();
    }
}

/// Move MPU Region 1 to guard the 32-byte region at `guard_addr` (must be 32-byte aligned).
#[inline]
pub fn set_task_guard(guard_addr: usize) {
    // SAFETY: Region 1 is dedicated to the running task's stack guard and
    // updated only from handler mode on MSP (`SVCall` / `PendSV`).
    unsafe {
        MPU_RNR.write_volatile(1);
        MPU_RBAR.write_volatile((guard_addr as u32) & !0x1F);
        MPU_RASR.write_volatile(RASR_GUARD_32B);
        mpu_barrier();
    }
}

/// Disable the MPU (used before printing in fault handlers).
#[inline]
pub fn disable() {
    // SAFETY: Disabling MPU restores default background map for fault reporting.
    unsafe {
        MPU_CTRL.write_volatile(0);
        mpu_barrier();
    }
}

/// Read back the current task guard base address from MPU Region 1 (`MPU_RBAR & !0x1F`).
pub fn read_task_guard_addr() -> u32 {
    // SAFETY: Reading MPU_RBAR after selecting Region 1 has no side effects.
    unsafe {
        MPU_RNR.write_volatile(1);
        MPU_RBAR.read_volatile() & !0x1F
    }
}

/// Return true if MPU is currently enabled (`MPU_CTRL.ENABLE == 1`).
pub fn is_enabled() -> bool {
    // SAFETY: Reading MPU_CTRL has no side effects.
    unsafe { (MPU_CTRL.read_volatile() & 1) != 0 }
}
