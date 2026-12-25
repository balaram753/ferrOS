//! Critical sections and `SyncCell<T>` (replacing `static mut`).

use core::cell::UnsafeCell;

use crate::arch;

/// RAII guard for a nestable `PRIMASK` critical section.
///
/// Interrupts are restored on drop **only** if they were enabled when this
/// guard was created.
pub struct CritSec {
    prev_primask: u32,
}

impl CritSec {
    /// Enter a critical section by disabling interrupts (`cpsid i`).
    #[inline]
    pub fn enter() -> Self {
        Self {
            prev_primask: arch::irq_save_disable(),
        }
    }

    /// Return `true` if interrupts were already masked before entering this `CritSec`.
    #[inline]
    pub fn was_masked(&self) -> bool {
        arch::was_masked(self.prev_primask)
    }
}

impl Drop for CritSec {
    #[inline]
    fn drop(&mut self) {
        arch::irq_restore(self.prev_primask);
    }
}

/// Run a closure inside a nestable `PRIMASK` critical section.
#[inline]
pub fn with_crit<R>(f: impl FnOnce(&CritSec) -> R) -> R {
    let cs = CritSec::enter();
    f(&cs)
}

/// A `Sync` wrapper around `UnsafeCell<T>` for kernel globals without
/// `static mut`.
#[repr(transparent)]
pub struct SyncCell<T>(UnsafeCell<T>);

impl<T> SyncCell<T> {
    /// Construct a new `SyncCell`.
    pub const fn new(val: T) -> Self {
        Self(UnsafeCell::new(val))
    }

    /// Access the inner value mutably while holding a critical section token.
    ///
    /// # Safety
    /// Caller must ensure no other reference to the inner `T` is alive (e.g.
    /// no re-entrant access to the same `SyncCell` within the same critical
    /// section).
    #[inline]
    pub unsafe fn get_mut(&self, _cs: &CritSec) -> &mut T {
        // SAFETY: Interrupts are disabled (`_cs` proves we are in a critical
        // section on a single-core MCU) and the caller guarantees no aliasing.
        unsafe { &mut *self.0.get() }
    }

    /// Return the raw pointer to the underlying `T`.
    #[inline]
    pub const fn as_ptr(&self) -> *mut T {
        self.0.get()
    }
}

// SAFETY: `SyncCell<T>` is `Sync` because all mutable access requires a
// `CritSec` token (single-core, interrupts masked).
unsafe impl<T: Send> Sync for SyncCell<T> {}
