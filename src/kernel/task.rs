//! Static task stack allocation (`StaticStack`), canary, and watermark constants.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

/// Stack canary word placed just above the MPU guard region.
pub const STACK_CANARY: u32 = 0xDEAD_BEEF;
/// Stack watermark pattern used to measure high-water mark.
pub const STACK_WATERMARK: u32 = 0xA5A5_A5A5;

/// Caller-supplied static stack, aligned to 32 bytes for the MPU guard region.
#[repr(C, align(32))]
pub struct TaskStack<const N: usize> {
    pub(crate) data: [u8; N],
}

impl<const N: usize> TaskStack<N> {
    /// Create a zero-initialized static stack.
    pub const fn new() -> Self {
        Self { data: [0; N] }
    }
}

/// Single-use static stack wrapper (no `static mut`, prevents aliasing).
pub struct StaticStack<const N: usize> {
    taken: AtomicBool,
    stack: UnsafeCell<TaskStack<N>>,
}

impl<const N: usize> StaticStack<N> {
    pub const fn new() -> Self {
        Self {
            taken: AtomicBool::new(false),
            stack: UnsafeCell::new(TaskStack::new()),
        }
    }

    /// Claim exclusive `'static mut` access to this stack. Panics if called twice.
    pub fn take(&'static self) -> &'static mut TaskStack<N> {
        if self.taken.swap(true, Ordering::AcqRel) {
            panic!("StaticStack already taken by another task");
        }
        // SAFETY: `taken` was `false` and is now `true`, so this is the unique
        // mutable reference to `self.stack` for the lifetime of the program.
        unsafe { &mut *self.stack.get() }
    }
}

// SAFETY: `StaticStack<N>` hands out at most one `&'static mut TaskStack<N>`
// via an atomic `swap(true)`.
unsafe impl<const N: usize> Sync for StaticStack<N> {}
