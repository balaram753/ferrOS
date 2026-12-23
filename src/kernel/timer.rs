//! Software timers (one-shot and periodic) executed by a dedicated timer task.
//!
//! Callbacks run in Thread mode inside the timer task (never in an ISR or
//! critical section). Blocking inside a timer callback panics.
//!
//! Same-tick tie-breaking: timers expiring on the same tick execute in the
//! order they were started/inserted (FIFO sequence tie-breaker).
//!
//! Stopping an already-running callback: if `stop()` is called while a
//! timer's callback is currently executing, `stop()` marks the timer inactive
//! (so a periodic timer will not re-arm) and the in-flight callback finishes.
//! If `stop()` returns *before* the callback has started (even if the timer
//! already expired), the callback is suppressed and will not run.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::config;
use crate::kernel::crit::{self, SyncCell};
use crate::kernel::sched::{self, WakeResult};
use crate::kernel::task::StaticStack;
use crate::kernel::time;

/// Maximum allowed software timer period (`2^30` ticks).
/// Keeping periods <= 2^30 ensures overdue timers and max-period timers
/// remain unambiguously comparable under 32-bit wrap-safe arithmetic (< 2^31).
pub const MAX_TIMER_PERIOD: u32 = 1 << 30;

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum TimerMode {
    OneShot,
    Periodic,
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum TimerError {
    PoolFull,
    InvalidHandle,
    InvalidPeriod,
    NotInitialized,
}

/// Generational handle to a software timer in the static pool.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct TimerHandle {
    pub index: u8,
    pub generation: u16,
}

pub type TimerCallback = fn(TimerHandle, usize);

/// Pure, hardware-free sorted timer list (ordered by wrap-safe `(expiry, seq)`).
pub struct TimerList<const CAP: usize> {
    head: Option<u8>,
    next: [Option<u8>; CAP],
    expiry: [u32; CAP],
    seq: [u32; CAP],
    in_list: [bool; CAP],
    next_seq: u32,
}

impl<const CAP: usize> TimerList<CAP> {
    pub const fn new() -> Self {
        Self {
            head: None,
            next: [None; CAP],
            expiry: [0; CAP],
            seq: [0; CAP],
            in_list: [false; CAP],
            next_seq: 0,
        }
    }

    #[inline]
    fn comes_before(exp_a: u32, seq_a: u32, exp_b: u32, seq_b: u32) -> bool {
        if exp_a != exp_b {
            time::tick_lt(exp_a, exp_b)
        } else {
            (seq_b.wrapping_sub(seq_a) as i32) > 0
        }
    }

    pub fn insert(&mut self, slot: u8, expiry: u32) {
        let idx = slot as usize;
        debug_assert!(idx < CAP);
        debug_assert!(!self.in_list[idx], "timer already in list");

        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.expiry[idx] = expiry;
        self.seq[idx] = seq;
        self.in_list[idx] = true;

        match self.head {
            None => {
                self.next[idx] = None;
                self.head = Some(slot);
            }
            Some(h) if Self::comes_before(expiry, seq, self.expiry[h as usize], self.seq[h as usize]) => {
                self.next[idx] = Some(h);
                self.head = Some(slot);
            }
            Some(mut cur) => {
                while let Some(nxt) = self.next[cur as usize] {
                    if Self::comes_before(expiry, seq, self.expiry[nxt as usize], self.seq[nxt as usize]) {
                        break;
                    }
                    cur = nxt;
                }
                self.next[idx] = self.next[cur as usize];
                self.next[cur as usize] = Some(slot);
            }
        }
    }

    pub fn remove(&mut self, slot: u8) -> bool {
        let idx = slot as usize;
        debug_assert!(idx < CAP);
        if !self.in_list[idx] {
            return false;
        }
        self.in_list[idx] = false;

        if self.head == Some(slot) {
            self.head = self.next[idx];
            self.next[idx] = None;
            return true;
        }

        let mut cur = self.head;
        while let Some(c) = cur {
            if self.next[c as usize] == Some(slot) {
                self.next[c as usize] = self.next[idx];
                self.next[idx] = None;
                return true;
            }
            cur = self.next[c as usize];
        }
        unreachable!("in_list was true but slot not found")
    }

    #[inline]
    pub fn peek_expiry(&self) -> Option<u32> {
        self.head.map(|h| self.expiry[h as usize])
    }

    pub fn pop_due(&mut self, now: u32) -> Option<(u8, u32)> {
        let h = self.head?;
        let exp = self.expiry[h as usize];
        if time::tick_le(exp, now) {
            self.head = self.next[h as usize];
            self.next[h as usize] = None;
            self.in_list[h as usize] = false;
            Some((h, exp))
        } else {
            None
        }
    }

    #[inline]
    pub fn contains(&self, slot: u8) -> bool {
        self.in_list[slot as usize]
    }
}

#[derive(Copy, Clone)]
struct TimerSlot {
    allocated: bool,
    active: bool,
    pending_run: bool,
    generation: u16,
    mode: TimerMode,
    period: u32,
    expiry: u32,
    callback: Option<TimerCallback>,
    arg: usize,
}

impl TimerSlot {
    const fn empty() -> Self {
        Self {
            allocated: false,
            active: false,
            pending_run: false,
            generation: 1,
            mode: TimerMode::OneShot,
            period: 0,
            expiry: 0,
            callback: None,
            arg: 0,
        }
    }
}

struct TimerManager {
    initialized: bool,
    task_id: usize,
    task_sleeping: bool,
    slots: [TimerSlot; config::MAX_TIMERS],
    list: TimerList<{ config::MAX_TIMERS }>,
    missed_expiries: u32,
}

impl TimerManager {
    const fn new() -> Self {
        Self {
            initialized: false,
            task_id: 0,
            task_sleeping: false,
            slots: [TimerSlot::empty(); config::MAX_TIMERS],
            list: TimerList::new(),
            missed_expiries: 0,
        }
    }
}

static TIMERS: SyncCell<TimerManager> = SyncCell::new(TimerManager::new());
static TIMER_STACK: StaticStack<{ config::TIMER_TASK_STACK_SIZE }> = StaticStack::new();
static MISSED_COUNT: AtomicU32 = AtomicU32::new(0);

/// Initialize the software timer subsystem and create the timer service task.
/// Idempotent if called more than once.
pub fn init() {
    let already = crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let tm = unsafe { TIMERS.get_mut(cs) };
        if tm.initialized {
            true
        } else {
            tm.initialized = true;
            false
        }
    });
    if already {
        return;
    }

    let id = sched::create_task(
        TIMER_STACK.take(),
        timer_task_entry,
        0,
        config::TIMER_TASK_PRIO,
    );
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { TIMERS.get_mut(cs).task_id = id };
    });
}

/// Return total missed periodic timer expiries recorded so far.
pub fn missed_expiries() -> u32 {
    MISSED_COUNT.load(Ordering::Acquire)
}

/// Reset missed expiry counter (for tests).
pub fn reset_missed_expiries() {
    MISSED_COUNT.store(0, Ordering::Release);
}

fn validate_period(period: u32) -> Result<(), TimerError> {
    if period == 0 || period > MAX_TIMER_PERIOD {
        Err(TimerError::InvalidPeriod)
    } else {
        Ok(())
    }
}

/// Return `true` if timer `h` is currently pending callback execution (`pop_due`
/// has popped it and `cb` has not started yet).
pub fn is_pending_run(h: TimerHandle) -> bool {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let tm = unsafe { TIMERS.get_mut(cs) };
        let idx = h.index as usize;
        idx < config::MAX_TIMERS
            && tm.slots[idx].allocated
            && tm.slots[idx].generation == h.generation
            && tm.slots[idx].pending_run
    })
}

/// Return `true` if the timer service task is currently blocked waiting for an expiry.
pub fn is_task_sleeping() -> bool {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { TIMERS.get_mut(cs).task_sleeping }
    })
}

/// Create a new timer in the static pool (initially stopped).
/// Return true if any software timer is currently active (or has a pending callback).
pub fn has_active_timers() -> bool {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let tm = unsafe { TIMERS.get_mut(cs) };
        tm.initialized
            && (tm.list.peek_expiry().is_some()
                || tm.slots.iter().any(|s| s.allocated && (s.active || s.pending_run)))
    })
}

pub fn create(
    period_ticks: u32,
    mode: TimerMode,
    callback: TimerCallback,
    arg: usize,
) -> Result<TimerHandle, TimerError> {
    validate_period(period_ticks)?;
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let tm = unsafe { TIMERS.get_mut(cs) };
        if !tm.initialized {
            return Err(TimerError::NotInitialized);
        }
        for i in 0..config::MAX_TIMERS {
            if !tm.slots[i].allocated {
                let generation = tm.slots[i].generation;
                tm.slots[i] = TimerSlot {
                    allocated: true,
                    active: false,
                    pending_run: false,
                    generation,
                    mode,
                    period: period_ticks,
                    expiry: 0,
                    callback: Some(callback),
                    arg,
                };
                return Ok(TimerHandle {
                    index: i as u8,
                    generation,
                });
            }
        }
        Err(TimerError::PoolFull)
    })
}

fn start_or_reset_inner(h: TimerHandle) -> Result<WakeResult, TimerError> {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let tm = unsafe { TIMERS.get_mut(cs) };
        let idx = h.index as usize;
        if idx >= config::MAX_TIMERS || !tm.slots[idx].allocated || tm.slots[idx].generation != h.generation {
            return Err(TimerError::InvalidHandle);
        }

        tm.list.remove(h.index);
        let now = sched::tick_count_in_crit(cs);
        // +1 ensures a one-shot timer never fires early even right before a tick edge.
        let exp = now.wrapping_add(tm.slots[idx].period + 1);
        tm.slots[idx].active = true;
        tm.slots[idx].pending_run = false;
        tm.slots[idx].expiry = exp;
        tm.list.insert(h.index, exp);

        let mut wake_res = WakeResult::WokenNoSwitch;
        if tm.task_sleeping {
            // Wake timer task if this timer is now the earliest expiry.
            if tm.list.peek_expiry() == Some(exp) {
                tm.task_sleeping = false;
                wake_res = sched::wake_signaled_in_crit(cs, tm.task_id);
            }
        }
        Ok(wake_res)
    })
}

pub fn start(h: TimerHandle) -> Result<(), TimerError> {
    let res = start_or_reset_inner(h)?;
    sched::maybe_preempt(res);
    Ok(())
}

pub fn start_from_isr(h: TimerHandle) -> Result<(), TimerError> {
    let _ = start_or_reset_inner(h)?;
    Ok(())
}

pub fn reset(h: TimerHandle) -> Result<(), TimerError> {
    start(h)
}

pub fn reset_from_isr(h: TimerHandle) -> Result<(), TimerError> {
    start_from_isr(h)
}

fn stop_inner(h: TimerHandle) -> Result<(), TimerError> {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let tm = unsafe { TIMERS.get_mut(cs) };
        let idx = h.index as usize;
        if idx >= config::MAX_TIMERS || !tm.slots[idx].allocated || tm.slots[idx].generation != h.generation {
            return Err(TimerError::InvalidHandle);
        }
        tm.slots[idx].active = false;
        tm.slots[idx].pending_run = false;
        tm.list.remove(h.index);
        Ok(())
    })
}

pub fn stop(h: TimerHandle) -> Result<(), TimerError> {
    stop_inner(h)
}

pub fn stop_from_isr(h: TimerHandle) -> Result<(), TimerError> {
    stop_inner(h)
}

pub fn change_period(h: TimerHandle, new_period: u32) -> Result<(), TimerError> {
    validate_period(new_period)?;
    let res = crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let tm = unsafe { TIMERS.get_mut(cs) };
        let idx = h.index as usize;
        if idx >= config::MAX_TIMERS || !tm.slots[idx].allocated || tm.slots[idx].generation != h.generation {
            return Err(TimerError::InvalidHandle);
        }
        tm.slots[idx].period = new_period;
        let mut wake_res = WakeResult::WokenNoSwitch;
        if tm.slots[idx].active {
            tm.list.remove(h.index);
            let now = sched::tick_count_in_crit(cs);
            let exp = now.wrapping_add(new_period + 1);
            tm.slots[idx].expiry = exp;
            tm.list.insert(h.index, exp);
            if tm.task_sleeping && tm.list.peek_expiry() == Some(exp) {
                tm.task_sleeping = false;
                wake_res = sched::wake_signaled_in_crit(cs, tm.task_id);
            }
        }
        Ok(wake_res)
    })?;
    sched::maybe_preempt(res);
    Ok(())
}

pub fn delete(h: TimerHandle) -> Result<(), TimerError> {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let tm = unsafe { TIMERS.get_mut(cs) };
        let idx = h.index as usize;
        if idx >= config::MAX_TIMERS || !tm.slots[idx].allocated || tm.slots[idx].generation != h.generation {
            return Err(TimerError::InvalidHandle);
        }
        tm.list.remove(h.index);
        tm.slots[idx].allocated = false;
        tm.slots[idx].active = false;
        tm.slots[idx].pending_run = false;
        tm.slots[idx].callback = None;
        tm.slots[idx].generation = tm.slots[idx].generation.wrapping_add(1).max(1);
        Ok(())
    })
}

extern "C" fn timer_task_entry(_arg: usize) -> ! {
    loop {
        enum Step {
            Run {
                slot: usize,
                handle: TimerHandle,
                cb: TimerCallback,
                arg: usize,
            },
            Sleep(usize),
        }

        let step = crit::with_crit(|cs| {
            // SAFETY: Protected by `CritSec`.
            let tm = unsafe { TIMERS.get_mut(cs) };
            let now = sched::tick_count_in_crit(cs);

            if let Some((slot_u8, exp)) = tm.list.pop_due(now) {
                let idx = slot_u8 as usize;
                let s = &mut tm.slots[idx];
                let handle = TimerHandle {
                    index: slot_u8,
                    generation: s.generation,
                };
                let cb = s.callback.expect("active timer missing callback");
                let arg = s.arg;

                if s.mode == TimerMode::Periodic {
                    // Advance on the original schedule (`exp + period`) in O(1)
                    // without a loop, so interrupt-off time is constant.
                    let mut next_exp = exp.wrapping_add(s.period);
                    if time::tick_le(next_exp, now) {
                        let behind = now.wrapping_sub(next_exp);
                        let skipped = (behind / s.period) + 1;
                        tm.missed_expiries += skipped;
                        MISSED_COUNT.fetch_add(skipped, Ordering::Relaxed);
                        next_exp = next_exp.wrapping_add(skipped.wrapping_mul(s.period));
                    }
                    s.expiry = next_exp;
                    tm.list.insert(slot_u8, next_exp);
                } else {
                    s.active = false;
                }
                s.pending_run = true;

                Step::Run {
                    slot: idx,
                    handle,
                    cb,
                    arg,
                }
            } else {
                // Record our own task ID right before blocking so `init()` is
                // safe even if called after `sched::start()`.
                tm.task_id = sched::current_task_in_crit(cs);
                let next_exp = tm.list.peek_expiry();
                tm.task_sleeping = true;
                let cur = sched::prepare_block_in_crit(cs, None, next_exp);
                sched::set_wait_object_in_crit_cur(cs, sched::WaitObject::TimerService);
                Step::Sleep(cur)
            }
        });

        match step {
            Step::Sleep(cur) => {
                let _ = sched::finish_block(cur);
                crit::with_crit(|cs| {
                    // SAFETY: Protected by `CritSec`.
                    unsafe { TIMERS.get_mut(cs).task_sleeping = false };
                });
            }
            Step::Run {
                slot,
                handle,
                cb,
                arg,
            } => {
                // Guard against `stop()` / `delete()` called after `pop_due`
                // and before the callback starts.
                let should_run = crit::with_crit(|cs| {
                    // SAFETY: Protected by `CritSec`.
                    let tm = unsafe { TIMERS.get_mut(cs) };
                    let s = &mut tm.slots[slot];
                    if s.allocated && s.generation == handle.generation && s.pending_run {
                        s.pending_run = false;
                        true
                    } else {
                        false
                    }
                });
                if should_run {
                    sched::set_in_timer_callback(true);
                    cb(handle, arg);
                    sched::set_in_timer_callback(false);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overdue_and_max_period_ordering() {
        let mut tl: TimerList<4> = TimerList::new();
        let now = 1000u32;
        let overdue = now.wrapping_sub(50);
        let max_fut = now.wrapping_add(MAX_TIMER_PERIOD);
        tl.insert(0, max_fut);
        tl.insert(1, overdue);
        assert_eq!(tl.pop_due(now), Some((1, overdue)));
        assert_eq!(tl.pop_due(now), None);
        assert_eq!(tl.peek_expiry(), Some(max_fut));
    }

    #[test]
    fn randomized_timer_list_across_wrap() {
        const CAP: usize = 8;
        let mut tl: TimerList<CAP> = TimerList::new();
        // Reference model: Vec<(slot, expiry, seq)>
        let mut ref_list: Vec<(u8, u32, u64)> = Vec::new();
        let mut seq = 0u64;
        let mut now: u32 = u32::MAX - 40;

        let mut rng: u32 = 0x5EED_719E;
        let mut next_rand = || -> u32 {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng
        };

        for _ in 0..3000 {
            let op = next_rand() % 4;
            let slot = (next_rand() % CAP as u32) as u8;
            match op {
                0 | 1 if !ref_list.iter().any(|&(s, _, _)| s == slot) => {
                    let delay = 1 + (next_rand() % 50);
                    let exp = now.wrapping_add(delay);
                    seq += 1;
                    tl.insert(slot, exp);
                    ref_list.push((slot, exp, seq));
                }
                2 => {
                    let got = tl.remove(slot);
                    let exp = if let Some(pos) = ref_list.iter().position(|&(s, _, _)| s == slot) {
                        ref_list.remove(pos);
                        true
                    } else {
                        false
                    };
                    assert_eq!(got, exp);
                }
                _ => {
                    now = now.wrapping_add(1 + (next_rand() % 4));
                    while let Some((got_slot, got_exp)) = tl.pop_due(now) {
                        let base = now.wrapping_sub(200);
                        ref_list.sort_by_key(|&(_, e, s)| (e.wrapping_sub(base), s));
                        let (exp_slot, exp_exp, _) = ref_list.remove(0);
                        assert!(time::tick_le(exp_exp, now));
                        assert_eq!(got_slot, exp_slot);
                        assert_eq!(got_exp, exp_exp);
                    }
                    assert!(ref_list.iter().all(|&(_, e, _)| !time::tick_le(e, now)));
                }
            }
        }
    }
}
