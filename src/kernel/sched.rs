//! Fixed-priority preemptive scheduler with 32 levels (0 = highest, 31 = idle)
//! and round-robin time slicing between equal priorities.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::arch;
use crate::config;
use crate::kernel::bitmap::ReadyLists;
use crate::kernel::crit::{self, SyncCell};
use crate::kernel::task::{STACK_CANARY, STACK_WATERMARK, StaticStack, TaskStack};
use crate::kernel::time::{self, DelayList, MAX_DELAY_TICKS};
use crate::kernel::wait::WaitQueue;

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum TaskState {
    Dormant,
    Ready,
    Running,
    Blocked,
    Suspended,
    Terminated,
}

/// Reason a blocked task was woken.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum WakeReason {
    Signaled,
    Timeout,
}

/// Result of `wake_task_locked`, distinguishing an already-woken race from
/// a successful wake that did or did not trigger preemption.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub(crate) enum WakeResult {
    AlreadyWoken,
    WokenNoSwitch,
    WokenPreempt,
}

#[derive(Copy, Clone)]
struct WaitQueueRef(*mut WaitQueue<{ config::MAX_TASKS }>);

// SAFETY: `WaitQueueRef` is only dereferenced inside a `CritSec` on a
// single-core MCU while the target `WaitQueue` is alive.
unsafe impl Send for WaitQueueRef {}

#[derive(Copy, Clone, Eq, PartialEq)]
pub(crate) struct MutexRef(pub(crate) *mut u8);

// SAFETY: `MutexRef` is only dereferenced inside a `CritSec` on a single-core
// MCU and points to a `'static` `MutexInner`.
unsafe impl Send for MutexRef {}

#[derive(Copy, Clone)]
struct Tcb {
    sp: u32,
    state: TaskState,
    base_prio: u8,
    prio: u8,
    slice_remaining: u32,
    is_idle: bool,
    in_timer_callback: bool,
    blocked: bool,
    suspended: bool,
    wake_reason: Option<WakeReason>,
    waiting_on: Option<WaitQueueRef>,
    waiting_mutex: Option<MutexRef>,
    held_head: Option<MutexRef>,
    stack_base: usize,
    stack_top: usize,
    canary_addr: usize,
    switch_count: u32,
}

impl Tcb {
    const fn empty() -> Self {
        Self {
            sp: 0,
            state: TaskState::Dormant,
            base_prio: (config::MAX_PRIORITIES - 1) as u8,
            prio: (config::MAX_PRIORITIES - 1) as u8,
            slice_remaining: config::TIME_SLICE_TICKS,
            is_idle: false,
            in_timer_callback: false,
            blocked: false,
            suspended: false,
            wake_reason: None,
            waiting_on: None,
            waiting_mutex: None,
            held_head: None,
            stack_base: 0,
            stack_top: 0,
            canary_addr: 0,
            switch_count: 0,
        }
    }
}

pub(crate) struct Scheduler {
    tasks: [Tcb; config::MAX_TASKS],
    ready: ReadyLists<{ config::MAX_TASKS }, { config::MAX_PRIORITIES }>,
    delay: DelayList<{ config::MAX_TASKS }>,
    tick_count: u32,
    count: usize,
    current: usize,
    idle_id: usize,
    yield_or_slice_expired: bool,
    total_switches: u32,
    exited_count: u32,
}

impl Scheduler {
    const fn new() -> Self {
        Self {
            tasks: [Tcb::empty(); config::MAX_TASKS],
            ready: ReadyLists::new(),
            delay: DelayList::new(),
            tick_count: 0,
            count: 0,
            current: 0,
            idle_id: usize::MAX,
            yield_or_slice_expired: false,
            total_switches: 0,
            exited_count: 0,
        }
    }
}

static SCHED: SyncCell<Scheduler> = SyncCell::new(Scheduler::new());
static SCHEDULER_STARTED: AtomicBool = AtomicBool::new(false);
static IDLE_STACK: StaticStack<512> = StaticStack::new();
static IDLE_ITERATIONS: AtomicU32 = AtomicU32::new(0);

/// Return true once `SVC` has launched the first task.
pub fn is_started() -> bool {
    SCHEDULER_STARTED.load(Ordering::Acquire)
}

/// Called inside `SVCall_Handler` to mark the scheduler started and select the
/// highest-priority ready task (including any task woken by an IRQ that fired
/// when `cpsie i` unmasked interrupts before `svc #0`).
pub(crate) fn pick_first_task_from_svc() -> u32 {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let s = unsafe { SCHED.get_mut(cs) };
        let hp = s.ready.highest_ready().expect("no ready tasks");
        let first = s.ready.pop_front(hp).unwrap() as usize;
        s.current = first;
        s.tasks[first].state = TaskState::Running;
        s.tasks[first].switch_count = 1;
        arch::set_task_stack_guard(s.tasks[first].stack_base);
        SCHEDULER_STARTED.store(true, Ordering::Release);
        s.tasks[first].sp
    })
}

/// Return how many times the idle loop has executed `wfi`.
pub fn idle_iterations() -> u32 {
    IDLE_ITERATIONS.load(Ordering::Relaxed)
}

extern "C" fn idle_task(_arg: usize) -> ! {
    #[cfg(feature = "test-sleep-idle")]
    {
        sleep(1);
    }
    loop {
        IDLE_ITERATIONS.fetch_add(1, Ordering::Relaxed);
        arch::wfi();
    }
}

#[inline]
fn sync_barrier() {
    #[cfg(target_arch = "arm")]
    // SAFETY: Memory/instruction barriers ensure a pended PendSV executes
    // before returning when interrupts are enabled. `nomem` is omitted so the
    // compiler cannot reorder memory accesses across the context-switch point.
    unsafe {
        core::arch::asm!("dsb", "isb", options(nostack));
    }
}

fn create_task_internal<const N: usize>(
    stack: &'static mut TaskStack<N>,
    entry: extern "C" fn(usize) -> !,
    arg: usize,
    prio: u8,
    is_idle: bool,
    suspended: bool,
) -> usize {
    assert!(
        N >= config::MPU_GUARD_SIZE + 128,
        "stack too small for guard + initial frame"
    );
    assert!((prio as usize) < config::MAX_PRIORITIES, "invalid priority");
    if !is_idle {
        assert!(
            (prio as usize) < config::MAX_PRIORITIES - 1,
            "priority 31 is reserved for the idle task"
        );
    }

    let base = stack.data.as_mut_ptr() as usize;
    assert!(base & 0x1F == 0, "task stack base must be 32-byte aligned");
    let top = (base + N) & !7;
    let canary_addr = (base + config::MPU_GUARD_SIZE + 3) & !3;

    // SAFETY: `stack` is uniquely owned (`&'static mut`) and `canary_addr..top`
    // lies inside `stack.data`.
    unsafe {
        let mut p = (canary_addr + 4) as *mut u32;
        let end = top as *mut u32;
        while p < end {
            p.write_volatile(STACK_WATERMARK);
            p = p.add(1);
        }
        (canary_addr as *mut u32).write_volatile(STACK_CANARY);
    }

    let sp = arch::init_task_stack(top, entry, arg, task_exit_handler);

    let (id, preempt) = crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let s = unsafe { SCHED.get_mut(cs) };
        let id = s.count;
        assert!(id < config::MAX_TASKS, "exceeded MAX_TASKS");
        let state = if suspended {
            TaskState::Suspended
        } else {
            TaskState::Ready
        };
        s.tasks[id] = Tcb {
            sp,
            state,
            base_prio: prio,
            prio,
            slice_remaining: config::TIME_SLICE_TICKS,
            is_idle,
            in_timer_callback: false,
            blocked: false,
            suspended,
            wake_reason: None,
            waiting_on: None,
            waiting_mutex: None,
            held_head: None,
            stack_base: base,
            stack_top: top,
            canary_addr,
            switch_count: 0,
        };
        s.count += 1;
        if is_idle {
            s.idle_id = id;
        }
        if !suspended {
            s.ready.push_back(id as u8, prio);
        }
        let preempt = !suspended && is_started() && prio < s.tasks[s.current].prio;
        if preempt {
            arch::pend_context_switch();
        }
        (id, preempt)
    });

    if preempt {
        sync_barrier();
    }
    id
}

/// Create a ready static task at priority `prio` (`0` = highest, `30` = lowest user).
pub fn create_task<const N: usize>(
    stack: &'static mut TaskStack<N>,
    entry: extern "C" fn(usize) -> !,
    arg: usize,
    prio: u8,
) -> usize {
    create_task_internal(stack, entry, arg, prio, false, false)
}

/// Create a static task in the `Suspended` state.
pub fn create_suspended<const N: usize>(
    stack: &'static mut TaskStack<N>,
    entry: extern "C" fn(usize) -> !,
    arg: usize,
    prio: u8,
) -> usize {
    create_task_internal(stack, entry, arg, prio, false, true)
}

/// Create a task whose entry function may return normally to `task_exit_handler`.
pub fn create_returning_task<const N: usize>(
    stack: &'static mut TaskStack<N>,
    entry: extern "C" fn(usize),
    arg: usize,
    prio: u8,
) -> usize {
    // SAFETY: AAPCS/Thumb-2 `fn(usize)` returning via `LR = task_exit_handler`
    // is ABI-compatible until it returns.
    let fn_ptr: extern "C" fn(usize) -> ! = unsafe { core::mem::transmute(entry) };
    create_task_internal(stack, fn_ptr, arg, prio, false, false)
}

/// Exit the currently running task (called explicitly or via `LR` on return).
pub extern "C" fn task_exit_handler() -> ! {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let s = unsafe { SCHED.get_mut(cs) };
        let cur = s.current;
        assert!(!s.tasks[cur].is_idle, "idle task cannot exit");
        assert!(
            s.tasks[cur].held_head.is_none(),
            "task {} exited while holding a mutex",
            cur
        );
        s.ready.remove(cur as u8);
        s.delay.remove(cur as u8);
        if let Some(wq) = s.tasks[cur].waiting_on.take() {
            // SAFETY: Protected by `CritSec`; `wq` outlives blocked waiters.
            unsafe { (*wq.0).remove(cur as u8) };
        }
        s.tasks[cur].blocked = false;
        s.tasks[cur].suspended = false;
        s.tasks[cur].state = TaskState::Terminated;
        s.exited_count += 1;
        arch::pend_context_switch();
    });
    sync_barrier();
    loop {
        arch::wfi();
    }
}

/// Voluntarily yield the CPU to the next ready task of equal or higher priority.
pub fn yield_now() {
    if !is_started() {
        return;
    }
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let s = unsafe { SCHED.get_mut(cs) };
        let cur = s.current;
        s.tasks[cur].slice_remaining = 0;
        s.yield_or_slice_expired = true;
        arch::pend_context_switch();
    });
    sync_barrier();
}

/// Suspend task `id`. Panics if `id` is the idle task, or if suspending the
/// currently running task from an ISR or critical section.
///
/// Tracks `suspended` separately from `blocked` so a suspended waiting task
/// remains blocked until both resumed and signaled/timed out.
pub fn suspend(id: usize) {
    let need_barrier = crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let s = unsafe { SCHED.get_mut(cs) };
        assert!(id < s.count, "invalid task id");
        assert!(!s.tasks[id].is_idle, "idle task cannot be suspended");
        if id == s.current && s.tasks[id].state == TaskState::Running {
            assert!(!arch::in_isr(), "cannot suspend running task inside an ISR");
            // Note: `crit::with_crit` masked PRIMASK; check `cs.prev_primask`!
            assert!(
                !cs.was_masked(),
                "cannot suspend running task inside a critical section"
            );
        }
        if s.tasks[id].state == TaskState::Terminated || s.tasks[id].state == TaskState::Dormant {
            return false;
        }
        s.tasks[id].suspended = true;
        match s.tasks[id].state {
            TaskState::Ready => {
                s.ready.remove(id as u8);
                s.tasks[id].state = TaskState::Suspended;
                false
            }
            TaskState::Blocked => {
                s.tasks[id].state = TaskState::Suspended;
                false
            }
            TaskState::Running => {
                s.tasks[id].state = TaskState::Suspended;
                arch::pend_context_switch();
                true
            }
            TaskState::Suspended | TaskState::Terminated | TaskState::Dormant => false,
        }
    });
    if need_barrier {
        sync_barrier();
    }
}

fn resume_inner(id: usize) -> bool {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let s = unsafe { SCHED.get_mut(cs) };
        assert!(id < s.count, "invalid task id");
        if !s.tasks[id].suspended {
            return false;
        }
        s.tasks[id].suspended = false;

        // If still blocked on a WaitQueue or DelayList, return to `Blocked`
        // without making it Ready until it is signaled or times out.
        if s.tasks[id].blocked {
            s.tasks[id].state = TaskState::Blocked;
            return false;
        }

        let prio = s.tasks[id].prio;
        s.tasks[id].state = TaskState::Ready;
        s.tasks[id].slice_remaining = config::TIME_SLICE_TICKS;
        s.ready.push_back(id as u8, prio);
        if is_started() && prio < s.tasks[s.current].prio {
            arch::pend_context_switch();
            return true;
        }
        false
    })
}

/// Resume a suspended task from Thread mode (preempts immediately if higher priority).
pub fn resume(id: usize) {
    if resume_inner(id) {
        sync_barrier();
    }
}

/// Resume a suspended task from an ISR (deferred switch via PendSV on ISR return).
pub fn resume_from_isr(id: usize) {
    let _ = resume_inner(id);
}

/// Change task `id`'s base priority (`0`..`30`) and recalculate its effective
/// priority (plus any inheritance chain if it is blocked on a mutex).
pub fn set_priority(id: usize, new_prio: u8) {
    assert!(
        (new_prio as usize) < config::MAX_PRIORITIES - 1,
        "priority 31 is reserved for the idle task"
    );
    let need_barrier = crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let s = unsafe { SCHED.get_mut(cs) };
        assert!(id < s.count, "invalid task id");
        assert!(!s.tasks[id].is_idle, "cannot change idle task priority");

        s.tasks[id].base_prio = new_prio;
        recalculate_priority_chain(s, id)
    });
    if need_barrier {
        sync_barrier();
    }
}

/// Apply effective priority `new_eff` to task `id` and reposition it in
/// whichever ready list or wait queue it currently resides in.
fn apply_effective_priority(s: &mut Scheduler, id: usize, new_eff: u8) -> bool {
    let old_eff = s.tasks[id].prio;
    if new_eff == old_eff {
        return false;
    }
    s.tasks[id].prio = new_eff;
    match s.tasks[id].state {
        TaskState::Ready => {
            s.ready.remove(id as u8);
            s.ready.push_back(id as u8, new_eff);
            if is_started() && new_eff < s.tasks[s.current].prio {
                arch::pend_context_switch();
                return true;
            }
        }
        TaskState::Running => {
            if is_started()
                && s.ready.highest_ready().is_some_and(|hp| hp < new_eff)
            {
                arch::pend_context_switch();
                return true;
            }
        }
        TaskState::Blocked | TaskState::Suspended => {
            if let Some(wq) = s.tasks[id].waiting_on {
                // SAFETY: Protected by `CritSec`; `wq` is valid while task is waiting on it.
                unsafe { (*wq.0).reposition(id as u8, new_eff) };
            }
        }
        _ => {}
    }
    false
}

/// Recalculate `start_id`'s effective priority from `base_prio` and all held
/// mutexes, then walk up `waiting_mutex -> owner` iteratively (no recursion).
fn recalculate_priority_chain(s: &mut Scheduler, start_id: usize) -> bool {
    let mut need_preempt = false;
    let mut cur = start_id;
    for _ in 0..config::MAX_TASKS {
        let mut eff = s.tasks[cur].base_prio;
        #[cfg(not(feature = "test-no-pi"))]
        {
            let mut m = s.tasks[cur].held_head;
            while let Some(mref) = m {
                // SAFETY: Protected by `CritSec`; `mref` points to a `'static` `MutexMeta`.
                let (top_waiter, next_m) = unsafe { crate::kernel::sync::mutex_meta_info(mref) };
                if let Some(w) = top_waiter {
                    eff = eff.min(s.tasks[w as usize].prio);
                }
                m = next_m;
            }
        }

        let old_eff = s.tasks[cur].prio;
        if apply_effective_priority(s, cur, eff) {
            need_preempt = true;
        }
        if eff == old_eff {
            break;
        }

        #[cfg(not(feature = "test-no-pi"))]
        {
            if let Some(wm) = s.tasks[cur].waiting_mutex {
                // SAFETY: Protected by `CritSec`.
                if let Some(owner) = unsafe { crate::kernel::sync::mutex_owner(wm) } {
                    cur = owner;
                    continue;
                }
            }
        }
        break;
    }
    need_preempt
}

/// Return the idle task's ID (valid after `sched::start()`).
pub fn idle_task_id() -> usize {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { SCHED.get_mut(cs).idle_id }
    })
}

/// Create the idle task at priority 31 and launch the highest-priority ready
/// task via `SVC`.
pub fn start() -> ! {
    arch::init_mpu();
    arch::set_exception_priorities();
    create_task_internal(
        IDLE_STACK.take(),
        idle_task,
        0,
        (config::MAX_PRIORITIES - 1) as u8,
        true,
        false,
    );

    arch::start_first_task();
}

/// Called by `PendSV_Handler`. Saves `outgoing_sp` and selects the next task.
#[unsafe(no_mangle)]
pub extern "C" fn context_switch(outgoing_sp: u32) -> u32 {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec` against interrupts.
        let s = unsafe { SCHED.get_mut(cs) };
        let cur = s.current;
        s.tasks[cur].sp = outgoing_sp;

        // Verify outgoing SP is in bounds and stack canary is intact (catches
        // large stack frames that jump over the 32-byte MPU guard).
        let guard_end = s.tasks[cur].stack_base + config::MPU_GUARD_SIZE;
        let min_sp = s.tasks[cur].canary_addr + 4;
        let max_sp = s.tasks[cur].stack_top;
        let sp_usize = outgoing_sp as usize;
        // SAFETY: `canary_addr` is valid SRAM inside task `cur`'s static stack.
        let canary = unsafe { (s.tasks[cur].canary_addr as *const u32).read_volatile() };
        if sp_usize < min_sp || sp_usize > max_sp || canary != STACK_CANARY {
            arch::disable_mpu();
            crate::println!("\nSTACK OVERFLOW: task {} (caught at context switch)", cur);
            crate::println!(
                "  stack range: [{:#010x}..{:#010x}] (guard [{:#010x}..{:#010x}])",
                guard_end,
                max_sp,
                s.tasks[cur].stack_base,
                guard_end
            );
            crate::println!(
                "  SP: {:#010x}  canary: {:#010x} (expected {:#010x})",
                outgoing_sp,
                canary,
                STACK_CANARY
            );
            arch::exit_qemu(false);
        }

        if s.tasks[cur].state == TaskState::Running {
            s.tasks[cur].state = TaskState::Ready;
            let prio = s.tasks[cur].prio;
            if s.yield_or_slice_expired || s.tasks[cur].slice_remaining == 0 {
                s.tasks[cur].slice_remaining = config::TIME_SLICE_TICKS;
                s.ready.push_back(cur as u8, prio);
            } else {
                // Preempted by a higher priority: stay at the front and keep remaining slice.
                s.ready.push_front(cur as u8, prio);
            }
        }
        s.yield_or_slice_expired = false;

        let hp = s.ready.highest_ready().expect("idle task must be ready");
        let next = s.ready.pop_front(hp).unwrap() as usize;
        s.tasks[next].state = TaskState::Running;
        s.tasks[next].switch_count += 1;
        s.total_switches += 1;
        s.current = next;
        arch::set_task_stack_guard(s.tasks[next].stack_base);
        s.tasks[next].sp
    })
}

/// Return `(task_id, guard_start, guard_end, stack_top)` for the current task
/// if the scheduler has started. Used by fault handlers.
pub fn current_task_stack_info() -> Option<(usize, usize, usize, usize)> {
    if !is_started() {
        return None;
    }
    Some(crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let s = unsafe { SCHED.get_mut(cs) };
        let cur = s.current;
        let base = s.tasks[cur].stack_base;
        (cur, base, base + config::MPU_GUARD_SIZE, s.tasks[cur].stack_top)
    }))
}

/// Return the 32-byte aligned stack base (MPU guard start) for task `id`.
pub fn task_stack_base(id: usize) -> usize {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let s = unsafe { SCHED.get_mut(cs) };
        assert!(id < s.count, "invalid task id");
        s.tasks[id].stack_base
    })
}

/// Wake a blocked task with `reason`.
///
/// Atomic inside `CritSec`: if `wake_reason` is already set, returns
/// `WakeResult::AlreadyWoken`. Removes the task from both the delay list and
/// any wait queue in the same critical section, clears `blocked`, and moves the
/// task to `Ready` if it is not `suspended`.
fn wake_task_locked(s: &mut Scheduler, id: usize, reason: WakeReason) -> WakeResult {
    if s.tasks[id].wake_reason.is_some() {
        return WakeResult::AlreadyWoken;
    }
    s.tasks[id].wake_reason = Some(reason);
    s.tasks[id].blocked = false;
    s.delay.remove(id as u8);
    if let Some(wq) = s.tasks[id].waiting_on.take() {
        // SAFETY: Protected by `CritSec`; `wq` is valid while task is waiting on it.
        unsafe { (*wq.0).remove(id as u8) };
    }
    let timed_out_mutex = if reason == WakeReason::Timeout {
        s.tasks[id].waiting_mutex.take()
    } else {
        s.tasks[id].waiting_mutex = None;
        None
    };

    let mut preempt = false;
    if !s.tasks[id].suspended && s.tasks[id].state == TaskState::Blocked {
        let prio = s.tasks[id].prio;
        s.tasks[id].state = TaskState::Ready;
        s.tasks[id].slice_remaining = config::TIME_SLICE_TICKS;
        s.ready.push_back(id as u8, prio);
        if is_started() && prio < s.tasks[s.current].prio {
            arch::pend_context_switch();
            preempt = true;
        }
    }

    if let Some(wm) = timed_out_mutex {
        // SAFETY: Protected by `CritSec`.
        if let Some(owner) = unsafe { crate::kernel::sync::mutex_owner(wm) } {
            if recalculate_priority_chain(s, owner) {
                preempt = true;
            }
        }
    }

    if preempt {
        WakeResult::WokenPreempt
    } else {
        WakeResult::WokenNoSwitch
    }
}

/// Block the currently running task with an optional wake deadline, and
/// optionally enqueue it into `wq`.
///
/// Panics if called from an ISR, inside a critical section, or from the idle task.
pub fn block_current(deadline: Option<u32>) -> WakeReason {
    block_on_wait_queue(None, deadline)
}

/// Set whether the current task is executing a user timer callback.
pub(crate) fn set_in_timer_callback(in_cb: bool) {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let s = unsafe { SCHED.get_mut(cs) };
        let cur = s.current;
        s.tasks[cur].in_timer_callback = in_cb;
    });
}

/// Panic if the caller is in an ISR, inside a critical section, inside a
/// timer callback, or the idle task.
pub(crate) fn assert_can_block() {
    assert!(!arch::in_isr(), "cannot block/sleep inside an ISR");
    assert!(
        !arch::is_primask_set(),
        "cannot block/sleep inside a critical section"
    );
    let (is_idle, in_cb) = crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let s = unsafe { SCHED.get_mut(cs) };
        let t = &s.tasks[s.current];
        (t.is_idle, t.in_timer_callback)
    });
    assert!(!in_cb, "cannot block inside a timer callback");
    assert!(!is_idle, "idle task cannot block/sleep");
}

/// Prepare to block the currently running task on `wq` inside an existing
/// critical section, so checking a condition and joining `wq` are atomic.
pub(crate) fn prepare_block_in_crit(
    cs: &crit::CritSec,
    wq: Option<*mut WaitQueue<{ config::MAX_TASKS }>>,
    deadline: Option<u32>,
) -> usize {
    assert!(!arch::in_isr(), "cannot block/sleep inside an ISR");
    assert!(
        !cs.was_masked(),
        "cannot block/sleep inside a critical section"
    );
    // SAFETY: Protected by `CritSec`.
    let s = unsafe { SCHED.get_mut(cs) };
    let cur = s.current;
    assert!(!s.tasks[cur].is_idle, "idle task cannot block/sleep");
    s.tasks[cur].blocked = true;
    s.tasks[cur].state = TaskState::Blocked;
    s.tasks[cur].wake_reason = None;
    s.tasks[cur].waiting_on = wq.map(WaitQueueRef);
    if let Some(q) = wq {
        // SAFETY: `q` is valid and protected by `CritSec`.
        unsafe { (*q).insert(cur as u8, s.tasks[cur].prio) };
    }
    if let Some(dl) = deadline {
        s.delay.insert(cur as u8, dl);
    }
    arch::pend_context_switch();
    cur
}

/// Complete a block prepared with `prepare_block_in_crit` by waiting for the
/// context switch and returning the `WakeReason`.
pub(crate) fn finish_block(cur: usize) -> WakeReason {
    sync_barrier();
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { SCHED.get_mut(cs) }.tasks[cur]
            .wake_reason
            .take()
            .expect("task woken without WakeReason")
    })
}

/// Block the currently running task on `wq` with an optional wake deadline.
pub(crate) fn block_on_wait_queue(
    wq: Option<*mut WaitQueue<{ config::MAX_TASKS }>>,
    deadline: Option<u32>,
) -> WakeReason {
    let cur = crit::with_crit(|cs| prepare_block_in_crit(cs, wq, deadline));
    finish_block(cur)
}

/// Wake `id` with `WakeReason::Signaled` inside an existing critical section.
pub(crate) fn wake_signaled_in_crit(_cs: &crit::CritSec, id: usize) -> WakeResult {
    // SAFETY: Caller holds `CritSec`.
    let s = unsafe { SCHED.get_mut(_cs) };
    wake_task_locked(s, id, WakeReason::Signaled)
}

/// Execute `sync_barrier()` if `res == WakeResult::WokenPreempt` (must be called outside `CritSec`).
pub(crate) fn maybe_preempt(res: WakeResult) {
    if res == WakeResult::WokenPreempt {
        sync_barrier();
    }
}

/// Return `true` if task `id` is currently in the delay list.
pub fn is_in_delay_list(id: usize) -> bool {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { SCHED.get_mut(cs).delay.contains(id as u8) }
    })
}

/// Sleep for at least `ticks` full ticks.
///
/// `sleep(0)` yields to equal-priority ready tasks without blocking.
/// Panics if `ticks > 2^31 - 2` (since `ticks + 1` must fit in `2^31 - 1`),
/// or if called from an ISR, critical section, or idle task.
pub fn sleep(ticks: u32) {
    assert_can_block();
    assert!(
        ticks <= MAX_DELAY_TICKS - 1,
        "sleep duration exceeds 2^31 - 2"
    );
    if ticks == 0 {
        yield_now();
        return;
    }

    // Add 1 so we always wait at least `ticks` full tick intervals even if
    // called just before a SysTick edge.
    let now = tick_count();
    let deadline = now.wrapping_add(ticks + 1);
    let _ = block_current(Some(deadline));
}

/// Sleep until `last_wake + period` for drift-free periodic execution.
///
/// Returns `true` if woken on time (advancing `*last_wake` to `last_wake + period`),
/// or `false` if the deadline was already missed (in which case it does not
/// block and resets `*last_wake = now` to prevent a burst of catch-up wakes).
pub fn sleep_until(last_wake: &mut u32, period: u32) -> bool {
    assert_can_block();
    assert!(
        period > 0 && period <= MAX_DELAY_TICKS,
        "period must be in 1..=MAX_DELAY_TICKS"
    );

    let next_wake = last_wake.wrapping_add(period);
    let now = tick_count();
    if time::tick_le(next_wake, now) {
        *last_wake = now;
        return false;
    }

    let _ = block_current(Some(next_wake));
    *last_wake = next_wake;
    true
}

/// Return the current 32-bit system tick counter inside an existing critical section.
pub(crate) fn tick_count_in_crit(cs: &crit::CritSec) -> u32 {
    // SAFETY: Protected by `CritSec`.
    unsafe { SCHED.get_mut(cs).tick_count }
}

/// Return the current 32-bit system tick counter.
pub fn tick_count() -> u32 {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { SCHED.get_mut(cs).tick_count }
    })
}

/// Set the system tick counter (for wraparound testing).
pub fn set_tick_count(val: u32) {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { SCHED.get_mut(cs).tick_count = val };
    });
}

/// Called from `SysTick_Handler` every tick to wake due sleepers and enforce
/// round-robin time slicing.
pub fn on_systick() {
    if !is_started() {
        return;
    }
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let s = unsafe { SCHED.get_mut(cs) };
        s.tick_count = s.tick_count.wrapping_add(1);
        let now = s.tick_count;

        while let Some(id) = s.delay.pop_due(now) {
            let _ = wake_task_locked(s, id as usize, WakeReason::Timeout);
        }

        let cur = s.current;
        if s.tasks[cur].slice_remaining > 0 {
            s.tasks[cur].slice_remaining -= 1;
        }
        if s.tasks[cur].slice_remaining == 0 {
            s.yield_or_slice_expired = true;
            arch::pend_context_switch();
        } else if s
            .ready
            .highest_ready()
            .is_some_and(|hp| hp < s.tasks[cur].prio)
        {
            arch::pend_context_switch();
        }
    });
}

/// Return task `id`'s current effective priority.
pub fn task_priority(id: usize) -> u8 {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { SCHED.get_mut(cs).tasks[id].prio }
    })
}

/// Return task `id`'s base priority.
pub fn task_base_priority(id: usize) -> u8 {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { SCHED.get_mut(cs).tasks[id].base_prio }
    })
}

/// Access scheduler internals inside an existing critical section (for `Mutex`).
pub(crate) fn with_sched_in_crit<R>(
    cs: &crit::CritSec,
    f: impl FnOnce(&mut Scheduler) -> R,
) -> R {
    // SAFETY: Protected by `CritSec`.
    f(unsafe { SCHED.get_mut(cs) })
}

pub(crate) fn sched_current(s: &Scheduler) -> usize {
    s.current
}

pub(crate) fn sched_held_head(s: &Scheduler, id: usize) -> Option<MutexRef> {
    s.tasks[id].held_head
}

pub(crate) fn sched_set_held_head(s: &mut Scheduler, id: usize, head: Option<MutexRef>) {
    s.tasks[id].held_head = head;
}

pub(crate) fn sched_waiting_mutex(s: &Scheduler, id: usize) -> Option<MutexRef> {
    s.tasks[id].waiting_mutex
}

pub(crate) fn sched_set_waiting_mutex(s: &mut Scheduler, id: usize, m: Option<MutexRef>) {
    s.tasks[id].waiting_mutex = m;
}

pub(crate) fn sched_recalc_chain(s: &mut Scheduler, id: usize) -> bool {
    recalculate_priority_chain(s, id)
}

pub(crate) fn sched_wake_signaled(s: &mut Scheduler, id: usize) -> WakeResult {
    wake_task_locked(s, id, WakeReason::Signaled)
}

/// Return task's remaining time slice ticks.
pub fn task_slice_remaining(id: usize) -> u32 {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { SCHED.get_mut(cs).tasks[id].slice_remaining }
    })
}

/// Return current running task ID inside an existing critical section.
pub(crate) fn current_task_in_crit(cs: &crit::CritSec) -> usize {
    // SAFETY: Protected by `CritSec`.
    unsafe { SCHED.get_mut(cs).current }
}

/// Return current running task ID.
pub fn current_task() -> usize {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { SCHED.get_mut(cs).current }
    })
}

/// Return task state.
pub fn task_state(id: usize) -> TaskState {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { SCHED.get_mut(cs).tasks[id].state }
    })
}

/// Return total context switches performed so far.
pub fn total_switches() -> u32 {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { SCHED.get_mut(cs).total_switches }
    })
}

/// Return switch count for task `id`.
pub fn task_switches(id: usize) -> u32 {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { SCHED.get_mut(cs).tasks[id].switch_count }
    })
}

/// Return how many tasks have exited.
pub fn exited_count() -> u32 {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { SCHED.get_mut(cs).exited_count }
    })
}

/// Check if task `id`'s stack canary (`0xDEAD_BEEF`) is intact.
pub fn canary_intact(id: usize) -> bool {
    let canary_addr = crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { SCHED.get_mut(cs).tasks[id].canary_addr }
    });
    // SAFETY: `canary_addr` is 4-byte aligned inside task `id`'s static stack.
    unsafe { (canary_addr as *const u32).read_volatile() == STACK_CANARY }
}

/// Return `(used_bytes, usable_bytes)` for task `id`'s stack high-water mark.
pub fn high_water_mark(id: usize) -> (usize, usize) {
    let (canary_addr, top) = crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let t = &unsafe { SCHED.get_mut(cs) }.tasks[id];
        (t.canary_addr, t.stack_top)
    });

    let start = canary_addr + 4;
    let usable = top - start;
    let mut p = start as *const u32;
    let end = top as *const u32;

    // SAFETY: `start..top` lies inside task `id`'s static stack.
    unsafe {
        while p < end {
            if p.read_volatile() != STACK_WATERMARK {
                break;
            }
            p = p.add(1);
        }
    }
    let used = top - (p as usize);
    (used, usable)
}
