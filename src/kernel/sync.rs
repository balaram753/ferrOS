//! Synchronization primitives: `Semaphore`, `Queue<T, N>`, and `EventFlags`.

use core::mem::MaybeUninit;

use crate::config;
use crate::kernel::crit::{self, SyncCell};
use crate::kernel::sched::{self, WakeReason, WakeResult};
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
        self.take_internal(None)
    }

    pub fn take_timeout(&self, ticks: u32) -> Result<(), SyncError> {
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
                let cur = sched::prepare_block_in_crit(cs, Some(&raw mut s.waiters), deadline);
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
        self.send_internal(item, None)
    }

    pub fn send_timeout(&self, item: T, ticks: u32) -> Result<(), (T, SyncError)> {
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
                    let cur = sched::prepare_block_in_crit(cs, Some(&raw mut q.send_waiters), deadline);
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
        self.recv_internal(None)
    }

    pub fn recv_timeout(&self, ticks: u32) -> Result<T, SyncError> {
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
                    let cur = sched::prepare_block_in_crit(cs, Some(&raw mut q.recv_waiters), deadline);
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
        self.wait_internal(mask, mode, clear, None)
    }

    pub fn wait_timeout(
        &self,
        mask: u32,
        mode: WaitMode,
        clear: bool,
        ticks: u32,
    ) -> Result<u32, SyncError> {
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
                    let cur = sched::prepare_block_in_crit(cs, Some(&raw mut e.waiters), deadline);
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
            // SAFETY: Protected by `CritSec`.
            let e = unsafe { self.inner.get_mut(cs) };
            e.flags |= bits;
            let current_flags = e.flags;

            let mut snap = [0u8; config::MAX_TASKS];
            let count = e.waiters.snapshot(&mut snap);
            let mut clear_mask = 0u32;
            let mut wake_res = WakeResult::WokenNoSwitch;

            for &id in &snap[..count] {
                let idx = id as usize;
                let mask = e.wait_mask[idx];
                if Self::matches(current_flags, mask, e.wait_mode[idx]) {
                    e.matched_snapshot[idx] = current_flags;
                    if e.wait_clear[idx] {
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
            e.flags &= !clear_mask;
            (e.flags, wake_res)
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
