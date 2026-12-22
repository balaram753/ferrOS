//! Static tasks, stack canary/high-water mark, and Stage 2 round-robin switch.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::arch;
use crate::config;
use crate::kernel::crit::{self, SyncCell};

/// Stack canary word placed just above the MPU guard region.
pub const STACK_CANARY: u32 = 0xDEAD_BEEF;
/// Stack watermark pattern used to measure high-water mark.
pub const STACK_WATERMARK: u32 = 0xA5A5_A5A5;

/// Caller-supplied static stack, aligned to 32 bytes for the MPU guard region.
#[repr(C, align(32))]
pub struct TaskStack<const N: usize> {
    data: [u8; N],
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

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum TaskState {
    Dormant,
    Ready,
    Running,
    Terminated,
}

#[derive(Copy, Clone)]
struct Tcb {
    sp: u32,
    state: TaskState,
    stack_top: usize,
    canary_addr: usize,
    switch_count: u32,
}

impl Tcb {
    const fn empty() -> Self {
        Self {
            sp: 0,
            state: TaskState::Dormant,
            stack_top: 0,
            canary_addr: 0,
            switch_count: 0,
        }
    }
}

struct TaskTable {
    tasks: [Tcb; config::MAX_TASKS],
    count: usize,
    current: usize,
    total_switches: u32,
    exited_count: u32,
}

impl TaskTable {
    const fn new() -> Self {
        Self {
            tasks: [Tcb::empty(); config::MAX_TASKS],
            count: 0,
            current: 0,
            total_switches: 0,
            exited_count: 0,
        }
    }
}

static TASKS: SyncCell<TaskTable> = SyncCell::new(TaskTable::new());
static SCHEDULER_STARTED: AtomicBool = AtomicBool::new(false);

/// Return true once `task::start()` has launched the first task.
pub fn is_started() -> bool {
    SCHEDULER_STARTED.load(Ordering::Acquire)
}

/// Create a static task with a caller-supplied `&'static mut TaskStack<N>`.
pub fn create_task<const N: usize>(
    stack: &'static mut TaskStack<N>,
    entry: extern "C" fn(usize) -> !,
    arg: usize,
) -> usize {
    assert!(
        N >= config::MPU_GUARD_SIZE + 128,
        "stack too small for guard + initial frame"
    );

    let base = stack.data.as_mut_ptr() as usize;
    let top = (base + N) & !7;
    // Canary sits just above the 32-byte MPU guard region, never inside it.
    let canary_addr = (base + config::MPU_GUARD_SIZE + 3) & !3;

    // SAFETY: `stack` is uniquely owned (`&'static mut`) and `canary_addr..top`
    // lies entirely within `stack.data`.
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

    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let tbl = unsafe { TASKS.get_mut(cs) };
        let id = tbl.count;
        assert!(id < config::MAX_TASKS, "exceeded MAX_TASKS");
        tbl.tasks[id] = Tcb {
            sp,
            state: TaskState::Ready,
            stack_top: top,
            canary_addr,
            switch_count: 0,
        };
        tbl.count += 1;
        id
    })
}

/// Wrapper for tasks that may return normally from their entry function.
pub fn create_returning_task<const N: usize>(
    stack: &'static mut TaskStack<N>,
    entry: extern "C" fn(usize),
    arg: usize,
) -> usize {
    // SAFETY: On AAPCS/Thumb-2, a `fn(usize)` returning to `LR = task_exit_handler`
    // executes identically to `fn(usize) -> !` until it returns via `bx lr`.
    let fn_ptr: extern "C" fn(usize) -> ! = unsafe { core::mem::transmute(entry) };
    create_task(stack, fn_ptr, arg)
}

/// Default `LR` target when a task returns from its entry function.
pub extern "C" fn task_exit_handler() -> ! {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let tbl = unsafe { TASKS.get_mut(cs) };
        let cur = tbl.current;
        tbl.tasks[cur].state = TaskState::Terminated;
        tbl.exited_count += 1;
    });

    arch::pend_context_switch();
    loop {
        arch::wfi();
    }
}

/// Voluntarily yield the CPU to the next ready task.
pub fn yield_now() {
    if !is_started() {
        return;
    }
    arch::pend_context_switch();
    #[cfg(target_arch = "arm")]
    // SAFETY: Memory/instruction barriers ensure PendSV executes before returning
    // to the caller when interrupts are enabled.
    unsafe {
        core::arch::asm!("dsb", "isb", options(nomem, nostack));
    }
}

/// Start the scheduler and launch task 0 via `SVC`.
pub fn start() -> ! {
    arch::set_exception_priorities();

    let first_sp = crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let tbl = unsafe { TASKS.get_mut(cs) };
        assert!(tbl.count > 0, "no tasks created");
        tbl.current = 0;
        tbl.tasks[0].state = TaskState::Running;
        tbl.tasks[0].switch_count = 1;
        tbl.tasks[0].sp
    });

    SCHEDULER_STARTED.store(true, Ordering::Release);
    arch::start_first_task(first_sp);
}

/// Called by `PendSV_Handler` with the outgoing task's PSP (after pushing r4-r11).
/// Returns the incoming task's PSP.
#[unsafe(no_mangle)]
pub extern "C" fn context_switch(outgoing_sp: u32) -> u32 {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec` against higher-priority interrupts.
        let tbl = unsafe { TASKS.get_mut(cs) };
        let cur = tbl.current;
        tbl.tasks[cur].sp = outgoing_sp;
        if tbl.tasks[cur].state == TaskState::Running {
            tbl.tasks[cur].state = TaskState::Ready;
        }

        let n = tbl.count;
        let mut next = cur;
        for offset in 1..=n {
            let cand = (cur + offset) % n;
            if tbl.tasks[cand].state == TaskState::Ready {
                next = cand;
                break;
            }
        }

        tbl.tasks[next].state = TaskState::Running;
        tbl.tasks[next].switch_count += 1;
        tbl.total_switches += 1;
        tbl.current = next;
        tbl.tasks[next].sp
    })
}

/// Called from `SysTick_Handler` to trigger preemptive round-robin switches.
pub fn on_systick() {
    if is_started() {
        arch::pend_context_switch();
    }
}

/// Return total context switches performed so far.
pub fn total_switches() -> u32 {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { TASKS.get_mut(cs).total_switches }
    })
}

/// Return switch count for a specific task.
pub fn task_switches(id: usize) -> u32 {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { TASKS.get_mut(cs).tasks[id].switch_count }
    })
}

/// Return how many tasks have reached `task_exit_handler`.
pub fn exited_count() -> u32 {
    crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { TASKS.get_mut(cs).exited_count }
    })
}

/// Check if task `id`'s stack canary (`0xDEAD_BEEF`) is still intact.
pub fn canary_intact(id: usize) -> bool {
    let canary_addr = crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        unsafe { TASKS.get_mut(cs).tasks[id].canary_addr }
    });
    // SAFETY: `canary_addr` is 4-byte aligned inside task `id`'s static stack.
    unsafe { (canary_addr as *const u32).read_volatile() == STACK_CANARY }
}

/// Return `(used_bytes, usable_bytes)` for task `id`'s stack high-water mark.
pub fn high_water_mark(id: usize) -> (usize, usize) {
    let (canary_addr, top) = crit::with_crit(|cs| {
        // SAFETY: Protected by `CritSec`.
        let t = &unsafe { TASKS.get_mut(cs) }.tasks[id];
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
