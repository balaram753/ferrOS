//! ARM Semihosting support for QEMU test exit reporting.

/// Semihosting operation: `SYS_EXIT` (0x18).
const SYS_EXIT: u32 = 0x18;
/// `ADP_Stopped_ApplicationExit` — clean exit (exit code 0).
const ADP_STOPPED_APPLICATION_EXIT: u32 = 0x20026;
/// `ADP_Stopped_RunTimeErrorUnknown` — failure exit (non-zero exit code).
const ADP_STOPPED_RUNTIME_ERROR: u32 = 0x20024;

/// Terminate QEMU via ARM semihosting `bkpt #0xAB`.
pub fn exit(success: bool) -> ! {
    let reason = if success {
        ADP_STOPPED_APPLICATION_EXIT
    } else {
        ADP_STOPPED_RUNTIME_ERROR
    };

    // SAFETY: `bkpt #0xAB` with r0 = SYS_EXIT (0x18) and r1 = reason is the
    // standard ARM Thumb-2 semihosting exit call handled by QEMU.
    unsafe {
        core::arch::asm!(
            "bkpt #0xAB",
            in("r0") SYS_EXIT,
            in("r1") reason,
            options(noreturn)
        );
    }
}
