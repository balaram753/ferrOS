//! Synchronization primitives: `Semaphore`, `Queue<T, N>`, and `EventFlags`.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::mem::MaybeUninit;
use core::ops::{Deref, DerefMut};

use crate::arch;
use crate::config;
use crate::kernel::crit::{self, SyncCell};
use crate::kernel::sched::{self, MutexRef, WakeReason, WakeResult};
use crate::kernel::time::{self, MAX_DELAY_TICKS};
use crate::kernel::wait::WaitQueue;

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum SyncError {
    WouldBlock,
    Timeout,
    Full,
}

/// Compute the absolute wake deadline (`now + ticks + 1`) for a timeout wait.
fn make_deadline(ticks: u32) -> u32 {
    assert!(
        ticks <= MAX_DELAY_TICKS - 1,
        "timeout exceeds 2^31 - 2 ticks"
    );
    sched::tick_count().wrapping_add(ticks + 1)
}

// ============================================================================
// Counting Semaphore
// ============================================================================

struct SemInner {
    count: u32,
    max: u32,
    waiters: WaitQueue<{ config::MAX_TASKS }>,
}

/// Counting semaphore with a configurable maximum count and direct handoff.
pub struct Semaphore {
    inner: SyncCell<SemInner>,
}

impl Semaphore {
    pub const fn new(initial: u32, max: u32) -> Self {
        assert!(max > 0 && initial <= max, "invalid semaphore bounds");
        Self {
            inner: SyncCell::new(SemInner {
                count: initial,
                max,
                waiters: WaitQueue::new(),
            }),
        }
    }

    pub fn try_take(&self) -> Result<(), SyncError> {
        crit::with_crit(|cs| {
            // SAFETY: Protected by `CritSec`.
            let s = unsafe { self.inner.get_mut(cs) };
            if s.count > 0 {
                s.count -= 1;
                Ok(())
            } else {
                Err(SyncError::WouldBlock)
            }
        })
    }

    pub fn take(&self) -> Result<(), SyncError> {
        sched::assert_can_block();
        self.take_internal(None)
    }

    pub fn take_timeout(&self, ticks: u32) -> Result<(), SyncError> {
        sched::assert_can_block();
        if ticks == 0 {
            return self.try_take();
        }
        let deadline = make_deadline(ticks);
        self.take_internal(Some(deadline))
    }

    fn take_internal(&self, deadline: Option<u32>) -> Result<(), SyncError> {
        loop {
            enum Step {
                Got,
                TimedOut,
                Block(usize),
            }
            let step = crit::with_crit(|cs| {
                // SAFETY: Protected by `CritSec`.
                let s = unsafe { self.inner.get_mut(cs) };
                if s.count > 0 {
                    s.count -= 1;
                    return Step::Got;
                }
                if let Some(dl) = deadline {
                    if time::tick_le(dl, sched::tick_count_in_crit(cs)) {
                        return Step::TimedOut;
                    }
                }
                // SAFETY: Protected by `CritSec`; `as_ptr()` avoids creating `&mut` over `s`.
                let wq_ptr = unsafe { &raw mut (*self.inner.as_ptr()).waiters };
                let cur = sched::prepare_block_in_crit(cs, Some(wq_ptr), deadline);
                sched::set_wait_object_in_crit_cur(cs, sched::WaitObject::Semaphore);
                Step::Block(cur)
            });

            match step {
                Step::Got => return Ok(()),
                Step::TimedOut => return Err(SyncError::Timeout),
                Step::Block(cur) => match sched::finish_block(cur) {
                    WakeReason::Signaled => return Ok(()),
                    WakeReason::Timeout => return Err(SyncError::Timeout),
                },
            }
        }
    }

    fn give_inner(&self) -> Result<WakeResult, SyncError> {
        crit::with_crit(|cs| {
            // SAFETY: Protected by `CritSec`.
            let s = unsafe { self.inner.get_mut(cs) };
            if let Some(waiter) = s.waiters.pop_front() {
                // Direct handoff to highest-priority waiter; do not increment `count`.
                let res = sched::wake_signaled_in_crit(cs, waiter as usize);
                debug_assert_ne!(res, WakeResult::AlreadyWoken);
                return Ok(res);
            }
            if s.count >= s.max {
                return Err(SyncError::Full);
            }
            s.count += 1;
            Ok(WakeResult::WokenNoSwitch)
        })
    }

    pub fn give(&self) -> Result<(), SyncError> {
        let res = self.give_inner()?;
        sched::maybe_preempt(res);
        Ok(())
    }

    pub fn give_from_isr(&self) -> Result<(), SyncError> {
        let _ = self.give_inner()?;
        Ok(())
    }

    pub fn count(&self) -> u32 {
        crit::with_crit(|cs| {
            // SAFETY: Protected by `CritSec`.
            unsafe { self.inner.get_mut(cs).count }
        })
    }
}

// ============================================================================
// Bounded Queue<T, N>
// ============================================================================

struct QueueInner<T, const N: usize> {
    buf: [MaybeUninit<T>; N],
    head: usize,
    tail: usize,
    len: usize,
    send_waiters: WaitQueue<{ config::MAX_TASKS }>,
    recv_waiters: WaitQueue<{ config::MAX_TASKS }>,
}

/// Bounded MPMC queue with `T: Send` and `MaybeUninit` static storage.
pub struct Queue<T: Send, const N: usize> {
    inner: SyncCell<QueueInner<T, N>>,
}

impl<T: Send, const N: usize> Queue<T, N> {
    pub const fn new() -> Self {
        assert!(N > 0, "queue capacity must be > 0");
        Self {
            inner: SyncCell::new(QueueInner {
                buf: [const { MaybeUninit::uninit() }; N],
                head: 0,
                tail: 0,
                len: 0,
                send_waiters: WaitQueue::new(),
                recv_waiters: WaitQueue::new(),
            }),
        }
    }

    fn push_and_wake(&self, item: T) -> Result<WakeResult, T> {
        crit::with_crit(|cs| {
            // SAFETY: Protected by `CritSec`.
            let q = unsafe { self.inner.get_mut(cs) };
            if q.len == N {
                return Err(item);
            }
            let tail = q.tail;
            q.buf[tail].write(item);
            q.tail = (tail + 1) % N;
            q.len += 1;

            let res = if let Some(waiter) = q.recv_waiters.pop_front() {
                let r = sched::wake_signaled_in_crit(cs, waiter as usize);
                debug_assert_ne!(r, WakeResult::AlreadyWoken);
                r
            } else {
                WakeResult::WokenNoSwitch
            };
            Ok(res)
        })
    }

    fn pop_and_wake(&self) -> Option<(T, WakeResult)> {
        crit::with_crit(|cs| {
            // SAFETY: Protected by `CritSec`.
            let q = unsafe { self.inner.get_mut(cs) };
            if q.len == 0 {
                return None;
            }
            let head = q.head;
            // SAFETY: `q.len > 0`, so `q.buf[head]` is initialized.
            let item = unsafe { q.buf[head].assume_init_read() };
            q.head = (head + 1) % N;
            q.len -= 1;

            let res = if let Some(waiter) = q.send_waiters.pop_front() {
                let r = sched::wake_signaled_in_crit(cs, waiter as usize);
                debug_assert_ne!(r, WakeResult::AlreadyWoken);
                r
            } else {
                WakeResult::WokenNoSwitch
            };
            Some((item, res))
        })
    }

    pub fn try_send(&self, item: T) -> Result<(), (T, SyncError)> {
        match self.push_and_wake(item) {
            Ok(preempt) => {
                sched::maybe_preempt(preempt);
                Ok(())
            }
            Err(item) => Err((item, SyncError::WouldBlock)),
        }
    }

    pub fn send_from_isr(&self, item: T) -> Result<(), (T, SyncError)> {
        match self.push_and_wake(item) {
            Ok(_) => Ok(()),
            Err(item) => Err((item, SyncError::WouldBlock)),
        }
    }

    pub fn send(&self, item: T) -> Result<(), (T, SyncError)> {
        sched::assert_can_block();
        self.send_internal(item, None)
    }

    pub fn send_timeout(&self, item: T, ticks: u32) -> Result<(), (T, SyncError)> {
        sched::assert_can_block();
        if ticks == 0 {
            return self.try_send(item);
        }
        let deadline = make_deadline(ticks);
        self.send_internal(item, Some(deadline))
    }

    fn send_internal(&self, mut item: T, deadline: Option<u32>) -> Result<(), (T, SyncError)> {
        loop {
            enum Step<T> {
                Sent(WakeResult),
                TimedOut(T),
                Block(T, usize),
            }
            let step = crit::with_crit(|cs| {
                // SAFETY: Protected by `CritSec`.
                let q = unsafe { self.inner.get_mut(cs) };
                if q.len < N {
                    let tail = q.tail;
                    q.buf[tail].write(item);
                    q.tail = (tail + 1) % N;
                    q.len += 1;
                    let res = if let Some(w) = q.recv_waiters.pop_front() {
                        let r = sched::wake_signaled_in_crit(cs, w as usize);
                        debug_assert_ne!(r, WakeResult::AlreadyWoken);
                        r
                    } else {
                        WakeResult::WokenNoSwitch
                    };
                    Step::Sent(res)
                } else if let Some(dl) = deadline.filter(|&d| time::tick_le(d, sched::tick_count_in_crit(cs))) {
                    let _ = dl;
                    Step::TimedOut(item)
                } else {
                    // SAFETY: Protected by `CritSec`; `as_ptr()` avoids creating `&mut` over `q`.
                    let wq_ptr = unsafe { &raw mut (*self.inner.as_ptr()).send_waiters };
                    let cur = sched::prepare_block_in_crit(cs, Some(wq_ptr), deadline);
                    sched::set_wait_object_in_crit_cur(cs, sched::WaitObject::QueueSend);
                    Step::Block(item, cur)
                }
            });

            match step {
                Step::Sent(preempt) => {
                    sched::maybe_preempt(preempt);
                    return Ok(());
                }
                Step::TimedOut(returned) => return Err((returned, SyncError::Timeout)),
                Step::Block(returned, cur) => {
                    item = returned;
                    match sched::finish_block(cur) {
                        WakeReason::Signaled => continue,
                        WakeReason::Timeout => return Err((item, SyncError::Timeout)),
                    }
                }
            }
        }
    }

    pub fn try_recv(&self) -> Result<T, SyncError> {
        match self.pop_and_wake() {
            Some((item, preempt)) => {
                sched::maybe_preempt(preempt);
                Ok(item)
            }
            None => Err(SyncError::WouldBlock),
        }
    }

    pub fn recv_from_isr(&self) -> Result<T, SyncError> {
        match self.pop_and_wake() {
            Some((item, _)) => Ok(item),
            None => Err(SyncError::WouldBlock),
        }
    }

    pub fn recv(&self) -> Result<T, SyncError> {
        sched::assert_can_block();
        self.recv_internal(None)
    }

    pub fn recv_timeout(&self, ticks: u32) -> Result<T, SyncError> {
        sched::assert_can_block();
        if ticks == 0 {
            return self.try_recv();
        }
        let deadline = make_deadline(ticks);
        self.recv_internal(Some(deadline))
    }

    fn recv_internal(&self, deadline: Option<u32>) -> Result<T, SyncError> {
        loop {
            enum Step<T> {
                Got(T, WakeResult),
                TimedOut,
                Block(usize),
            }
            let step = crit::with_crit(|cs| {
                // SAFETY: Protected by `CritSec`.
                let q = unsafe { self.inner.get_mut(cs) };
                if q.len > 0 {
                    let head = q.head;
                    // SAFETY: `q.len > 0`, so `q.buf[head]` is initialized.
                    let item = unsafe { q.buf[head].assume_init_read() };
                    q.head = (head + 1) % N;
                    q.len -= 1;
                    let res = if let Some(w) = q.send_waiters.pop_front() {
                        let r = sched::wake_signaled_in_crit(cs, w as usize);
                        debug_assert_ne!(r, WakeResult::AlreadyWoken);
                        r
                    } else {
                        WakeResult::WokenNoSwitch
                    };
                    Step::Got(item, res)
                } else if let Some(dl) = deadline.filter(|&d| time::tick_le(d, sched::tick_count_in_crit(cs))) {
                    let _ = dl;
                    Step::TimedOut
                } else {
                    // SAFETY: Protected by `CritSec`; `as_ptr()` avoids creating `&mut` over `q`.
                    let wq_ptr = unsafe { &raw mut (*self.inner.as_ptr()).recv_waiters };
                    let cur = sched::prepare_block_in_crit(cs, Some(wq_ptr), deadline);
                    sched::set_wait_object_in_crit_cur(cs, sched::WaitObject::QueueRecv);
                    Step::Block(cur)
                }
            });

            match step {
                Step::Got(item, preempt) => {
                    sched::maybe_preempt(preempt);
                    return Ok(item);
                }
                Step::TimedOut => return Err(SyncError::Timeout),
                Step::Block(cur) => match sched::finish_block(cur) {
                    WakeReason::Signaled => continue,
                    WakeReason::Timeout => return Err(SyncError::Timeout),
                },
            }
        }
    }
}

impl<T: Send, const N: usize> Drop for Queue<T, N> {
    fn drop(&mut self) {
        crit::with_crit(|cs| {
            // SAFETY: Dropping `&mut self` inside `CritSec`.
            let q = unsafe { self.inner.get_mut(cs) };
            while q.len > 0 {
                let head = q.head;
                // SAFETY: `q.len > 0`, so `q.buf[head]` is initialized.
                unsafe { q.buf[head].assume_init_drop() };
                q.head = (head + 1) % N;
                q.len -= 1;
            }
        });
    }
}

// ============================================================================
// EventFlags (32-bit)
// ============================================================================

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum WaitMode {
    Any,
    All,
}

struct EventInner {
    flags: u32,
    waiters: WaitQueue<{ config::MAX_TASKS }>,
    wait_mask: [u32; config::MAX_TASKS],
    wait_mode: [WaitMode; config::MAX_TASKS],
    wait_clear: [bool; config::MAX_TASKS],
    matched_snapshot: [u32; config::MAX_TASKS],
}

/// 32-bit event flags supporting any/all waits, optional clear, and
/// multi-waiter broadcast on `set()`.
pub struct EventFlags {
    inner: SyncCell<EventInner>,
}

impl EventFlags {
    pub const fn new() -> Self {
        Self {
            inner: SyncCell::new(EventInner {
                flags: 0,
                waiters: WaitQueue::new(),
                wait_mask: [0; config::MAX_TASKS],
                wait_mode: [WaitMode::Any; config::MAX_TASKS],
                wait_clear: [false; config::MAX_TASKS],
                matched_snapshot: [0; config::MAX_TASKS],
            }),
        }
    }

    #[inline]
    fn matches(flags: u32, mask: u32, mode: WaitMode) -> bool {
        match mode {
            WaitMode::Any => (flags & mask) != 0,
            WaitMode::All => (flags & mask) == mask,
        }
    }

    pub fn try_wait(&self, mask: u32, mode: WaitMode, clear: bool) -> Result<u32, SyncError> {
        assert!(mask != 0, "event mask must be non-zero");
        crit::with_crit(|cs| {
            // SAFETY: Protected by `CritSec`.
            let e = unsafe { self.inner.get_mut(cs) };
            if Self::matches(e.flags, mask, mode) {
                let snap = e.flags;
                if clear {
                    e.flags &= !mask;
                }
                Ok(snap)
            } else {
                Err(SyncError::WouldBlock)
            }
        })
    }

    pub fn wait(&self, mask: u32, mode: WaitMode, clear: bool) -> Result<u32, SyncError> {
        sched::assert_can_block();
        self.wait_internal(mask, mode, clear, None)
    }

    pub fn wait_timeout(
        &self,
        mask: u32,
        mode: WaitMode,
        clear: bool,
        ticks: u32,
    ) -> Result<u32, SyncError> {
        sched::assert_can_block();
        if ticks == 0 {
            return self.try_wait(mask, mode, clear);
        }
        let deadline = make_deadline(ticks);
        self.wait_internal(mask, mode, clear, Some(deadline))
    }

    fn wait_internal(
        &self,
        mask: u32,
        mode: WaitMode,
        clear: bool,
        deadline: Option<u32>,
    ) -> Result<u32, SyncError> {
        assert!(mask != 0, "event mask must be non-zero");
        loop {
            enum Step {
                Matched(u32),
                TimedOut,
                Block(usize),
            }
            let step = crit::with_crit(|cs| {
                // SAFETY: Protected by `CritSec`.
                let e = unsafe { self.inner.get_mut(cs) };
                if Self::matches(e.flags, mask, mode) {
                    let snap = e.flags;
                    if clear {
                        e.flags &= !mask;
                    }
                    Step::Matched(snap)
                } else if let Some(dl) = deadline.filter(|&d| time::tick_le(d, sched::tick_count_in_crit(cs))) {
                    let _ = dl;
                    Step::TimedOut
                } else {
                    // SAFETY: Protected by `CritSec`; `as_ptr()` avoids creating `&mut` over `e`.
                    let wq_ptr = unsafe { &raw mut (*self.inner.as_ptr()).waiters };
                    let cur = sched::prepare_block_in_crit(cs, Some(wq_ptr), deadline);
                    sched::set_wait_object_in_crit_cur(cs, sched::WaitObject::EventFlags);
                    e.wait_mask[cur] = mask;
                    e.wait_mode[cur] = mode;
                    e.wait_clear[cur] = clear;
                    Step::Block(cur)
                }
            });

            match step {
                Step::Matched(snap) => return Ok(snap),
                Step::TimedOut => return Err(SyncError::Timeout),
                Step::Block(cur) => match sched::finish_block(cur) {
                    WakeReason::Signaled => {
                        let snap = crit::with_crit(|cs| {
                            // SAFETY: Protected by `CritSec`.
                            unsafe { self.inner.get_mut(cs).matched_snapshot[cur] }
                        });
                        return Ok(snap);
                    }
                    WakeReason::Timeout => return Err(SyncError::Timeout),
                },
            }
        }
    }

    fn set_inner(&self, bits: u32) -> (u32, WakeResult) {
        crit::with_crit(|cs| {
            // SAFETY: Protected by `CritSec`. Use raw pointer field accesses so
            // no `&mut EventInner` aliases `e.waiters` while `wake_signaled_in_crit`
            // removes waiters from `e.waiters` via its raw pointer.
            let e_ptr = self.inner.as_ptr();
            let (current_flags, mut waiter) = unsafe {
                (*e_ptr).flags |= bits;
                ((*e_ptr).flags, (*e_ptr).waiters.peek())
            };

            let mut clear_mask = 0u32;
            let mut wake_res = WakeResult::WokenNoSwitch;

            while let Some(id) = waiter {
                let idx = id as usize;
                // SAFETY: Protected by `CritSec`. Waking `id` unlinks only `id`,
                // so the waiter after it stays valid.
                waiter = unsafe { (*e_ptr).waiters.next_of(id) };
                // SAFETY: Protected by `CritSec`; disjoint fields from `waiters`.
                let (mask, mode, clear) = unsafe {
                    (
                        (*e_ptr).wait_mask[idx],
                        (*e_ptr).wait_mode[idx],
                        (*e_ptr).wait_clear[idx],
                    )
                };
                if Self::matches(current_flags, mask, mode) {
                    unsafe {
                        (*e_ptr).matched_snapshot[idx] = current_flags;
                    }
                    if clear {
                        clear_mask |= mask;
                    }
                    let r = sched::wake_signaled_in_crit(cs, idx);
                    debug_assert_ne!(r, WakeResult::AlreadyWoken);
                    if r == WakeResult::WokenPreempt {
                        wake_res = WakeResult::WokenPreempt;
                    }
                }
            }

            // Clear flags only AFTER all waiters have been checked.
            // SAFETY: Protected by `CritSec`.
            unsafe {
                (*e_ptr).flags &= !clear_mask;
                ((*e_ptr).flags, wake_res)
            }
        })
    }

    pub fn set(&self, bits: u32) -> u32 {
        let (flags, preempt) = self.set_inner(bits);
        sched::maybe_preempt(preempt);
        flags
    }

    pub fn set_from_isr(&self, bits: u32) -> u32 {
        let (flags, _) = self.set_inner(bits);
        flags
    }
}

// ============================================================================
// Mutex<T> with Priority Inheritance & Deadlock Detection
// ============================================================================

#[repr(C)]
pub(crate) struct MutexMeta {
    pub(crate) owner: Option<usize>,
    pub(crate) waiters: WaitQueue<{ config::MAX_TASKS }>,
    pub(crate) next_held: Option<MutexRef>,
    pub(crate) contended_count: u32,
}

/// Read `(top_waiter, next_held)` from a `MutexRef` inside a critical section.
///
/// # Safety
/// Caller must hold a `CritSec`, and `mref` must point to a valid `'static`
/// `MutexMeta`.
pub(crate) unsafe fn mutex_meta_info(mref: MutexRef) -> (Option<u8>, Option<MutexRef>) {
    // SAFETY: `MutexRef` points directly to `MutexMeta`.
    let m = unsafe { &*(mref.0 as *const MutexMeta) };
    (m.waiters.peek(), m.next_held)
}

/// Read `owner` from a `MutexRef` inside a critical section.
///
/// # Safety
/// Caller must hold a `CritSec`, and `mref` must point to a valid `'static`
/// `MutexMeta`.
pub(crate) unsafe fn mutex_owner(mref: MutexRef) -> Option<usize> {
    // SAFETY: `MutexRef` points directly to `MutexMeta`.
    unsafe { (&*(mref.0 as *const MutexMeta)).owner }
}

/// Priority-inheritance mutex.
///
/// `meta` and `data` are separate fields so kernel metadata operations never
/// create a `&mut` overlapping `data` while an owner holds a `MutexGuard`.
/// `lock` requires `&'static self` so `mem::forget` on a `MutexGuard` cannot
/// leave the kernel holding a dangling pointer to a dropped mutex.
pub struct Mutex<T: Send> {
    meta: SyncCell<MutexMeta>,
    data: UnsafeCell<T>,
}

// SAFETY: `Mutex<T>` serializes all access to `data` through ownership
// (guarded by `meta` inside `CritSec`) and requires `T: Send`.
unsafe impl<T: Send> Sync for Mutex<T> {}

/// RAII guard for `Mutex<T>`. `!Send` so it must be dropped by the locking task.
pub struct MutexGuard<'a, T: Send + 'static> {
    mutex: &'static Mutex<T>,
    _not_send: PhantomData<(*const (), &'a ())>,
}

impl<T: Send + 'static> Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: Holding `MutexGuard` guarantees exclusive access to `data`.
        unsafe { &*self.mutex.data.get() }
    }
}

impl<T: Send + 'static> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: Holding `MutexGuard` guarantees exclusive access to `data`.
        unsafe { &mut *self.mutex.data.get() }
    }
}

impl<T: Send> Mutex<T> {
    pub const fn new(val: T) -> Self {
        Self {
            meta: SyncCell::new(MutexMeta {
                owner: None,
                waiters: WaitQueue::new(),
                next_held: None,
                contended_count: 0,
            }),
            data: UnsafeCell::new(val),
        }
    }

    fn meta_ref(&'static self) -> MutexRef {
        MutexRef(self.meta.as_ptr() as *mut u8)
    }

    /// Return how many times `lock` / `lock_timeout` had to block on this mutex.
    pub fn contended_count(&'static self) -> u32 {
        crit::with_crit(|_cs| {
            // SAFETY: Protected by `CritSec`.
            unsafe { (*self.meta.as_ptr()).contended_count }
        })
    }

    pub fn try_lock(&'static self) -> Result<MutexGuard<'static, T>, SyncError> {
        assert!(!arch::in_isr(), "Mutex::try_lock cannot be called from an ISR");
        let self_ref = self.meta_ref();
        let acquired = crit::with_crit(|cs| {
            sched::with_sched_in_crit(cs, |s| {
                // SAFETY: Protected by `CritSec`; touches `meta` only, never `data`.
                let m = self.meta.as_ptr();
                let cur = sched::sched_current(s);
                unsafe {
                    if (*m).owner.is_none() {
                        (*m).owner = Some(cur);
                        (*m).next_held = sched::sched_held_head(s, cur);
                        sched::sched_set_held_head(s, cur, Some(self_ref));
                        true
                    } else {
                        false
                    }
                }
            })
        });
        if acquired {
            Ok(MutexGuard {
                mutex: self,
                _not_send: PhantomData,
            })
        } else {
            Err(SyncError::WouldBlock)
        }
    }

    pub fn lock(&'static self) -> MutexGuard<'static, T> {
        sched::assert_can_block();
        self.lock_internal(None).expect("unbounded mutex lock failed")
    }

    pub fn lock_timeout(&'static self, ticks: u32) -> Result<MutexGuard<'static, T>, SyncError> {
        sched::assert_can_block();
        if ticks == 0 {
            return self.try_lock();
        }
        let deadline = make_deadline(ticks);
        self.lock_internal(Some(deadline))
    }

    fn lock_internal(&'static self, deadline: Option<u32>) -> Result<MutexGuard<'static, T>, SyncError> {
        let self_ref = self.meta_ref();

        enum Step {
            Acquired,
            TimedOut,
            Block(usize),
        }

        let step = crit::with_crit(|cs| {
            // SAFETY: Protected by `CritSec`; use raw pointer `m` so no `&mut`
            // aliases `m.waiters` across `prepare_block_in_crit` / `sched_recalc_chain`.
            let m = self.meta.as_ptr();
            let cur = sched::with_sched_in_crit(cs, |s| sched::sched_current(s));

            let owner_opt = unsafe { (*m).owner };
            if owner_opt.is_none() {
                unsafe {
                    (*m).owner = Some(cur);
                    sched::with_sched_in_crit(cs, |s| {
                        (*m).next_held = sched::sched_held_head(s, cur);
                        sched::sched_set_held_head(s, cur, Some(self_ref));
                    });
                }
                return Step::Acquired;
            }

            let owner = owner_opt.unwrap();
            if owner == cur {
                panic!("Mutex self-lock detected: task {} already owns mutex", cur);
            }

            // Deadlock cycle detection: walk `owner -> waiting_mutex -> owner ...`
            sched::with_sched_in_crit(cs, |s| {
                let mut probe = owner;
                for _ in 0..config::MAX_TASKS {
                    if let Some(wm) = sched::sched_waiting_mutex(s, probe) {
                        // SAFETY: Protected by `CritSec`.
                        if let Some(next_owner) = unsafe { mutex_owner(wm) } {
                            if next_owner == cur {
                                panic!(
                                    "Mutex deadlock cycle detected: task {} -> task {} -> ... -> task {}",
                                    cur, owner, cur
                                );
                            }
                            probe = next_owner;
                            continue;
                        }
                    }
                    break;
                }
            });

            if let Some(dl) = deadline {
                if time::tick_le(dl, sched::tick_count_in_crit(cs)) {
                    return Step::TimedOut;
                }
            }

            let wq_ptr = unsafe {
                (*m).contended_count += 1;
                &raw mut (*m).waiters
            };
            let cur_id = sched::prepare_block_in_crit(cs, Some(wq_ptr), deadline);
            sched::set_wait_object_in_crit_cur(cs, sched::WaitObject::Mutex);
            sched::with_sched_in_crit(cs, |s| {
                sched::sched_set_waiting_mutex(s, cur_id, Some(self_ref));
                let _ = sched::sched_recalc_chain(s, owner);
            });
            Step::Block(cur_id)
        });

        match step {
            Step::Acquired => Ok(MutexGuard {
                mutex: self,
                _not_send: PhantomData,
            }),
            Step::TimedOut => Err(SyncError::Timeout),
            Step::Block(cur) => match sched::finish_block(cur) {
                WakeReason::Signaled => Ok(MutexGuard {
                    mutex: self,
                    _not_send: PhantomData,
                }),
                WakeReason::Timeout => Err(SyncError::Timeout),
            },
        }
    }

    fn unlock_internal(&'static self) {
        let self_ref = self.meta_ref();
        let preempt = crit::with_crit(|cs| {
            // SAFETY: Protected by `CritSec`; use raw pointer `m` so no `&mut`
            // aliases `m.waiters` or `m.next_held` during scheduler calls.
            let m = self.meta.as_ptr();
            let old_owner = unsafe { (*m).owner.expect("unlock on unowned mutex") };

            sched::with_sched_in_crit(cs, |s| {
                // Unlink `self_ref` from `old_owner`'s held list (supports out-of-order unlock).
                let mut prev: Option<MutexRef> = None;
                let mut cur_m = sched::sched_held_head(s, old_owner);
                while let Some(mr) = cur_m {
                    // SAFETY: Protected by `CritSec`.
                    let next_m = unsafe { (&*(mr.0 as *const MutexMeta)).next_held };
                    if mr == self_ref {
                        match prev {
                            None => sched::sched_set_held_head(s, old_owner, next_m),
                            Some(p) => {
                                // SAFETY: Protected by `CritSec`.
                                unsafe { (&mut *(p.0 as *mut MutexMeta)).next_held = next_m };
                            }
                        }
                        break;
                    }
                    prev = Some(mr);
                    cur_m = next_m;
                }
                // SAFETY: Protected by `CritSec`.
                let next_waiter = unsafe {
                    (*m).next_held = None;
                    (*m).waiters.pop_front()
                };

                if let Some(next_w) = next_waiter {
                    let next_id = next_w as usize;
                    // SAFETY: Protected by `CritSec`.
                    unsafe {
                        (*m).owner = Some(next_id);
                        (*m).next_held = sched::sched_held_head(s, next_id);
                    }
                    sched::sched_set_held_head(s, next_id, Some(self_ref));
                    sched::sched_set_waiting_mutex(s, next_id, None);

                    let r1 = sched::sched_wake_signaled(s, next_id);
                    let r2 = sched::sched_recalc_chain(s, old_owner);
                    let r3 = sched::sched_recalc_chain(s, next_id);
                    if r1 == WakeResult::WokenPreempt || r2 || r3 {
                        WakeResult::WokenPreempt
                    } else {
                        WakeResult::WokenNoSwitch
                    }
                } else {
                    // SAFETY: Protected by `CritSec`.
                    unsafe { (*m).owner = None };
                    if sched::sched_recalc_chain(s, old_owner) {
                        WakeResult::WokenPreempt
                    } else {
                        WakeResult::WokenNoSwitch
                    }
                }
            })
        });
        sched::maybe_preempt(preempt);
    }
}

impl<T: Send + 'static> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        self.mutex.unlock_internal();
    }
}
