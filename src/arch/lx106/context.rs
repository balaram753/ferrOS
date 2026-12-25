//! Interrupt dispatch, context switch requests, and the CCOUNT-based tick.

use core::cell::UnsafeCell;
use core::arch::asm;

/// CCOMPARE0 timer interrupt.
const INT_TIMER: u32 = 1 << 6;
/// Software interrupt.
const INT_SOFT: u32 = 1 << 7;
/// Size of the register frame pushed by `_exception_entry`.
const FRAME_BYTES: usize = 80;

struct State {
    /// Read by tasks without masking, so always accessed as volatile.
    in_isr: bool,
    switch_pending: bool,
    irq0_pending: bool,
    /// A deadline passed while it was being programmed; handle it now.
    timer_due: bool,
    tick_on: bool,
    /// CCOUNT value at which the last processed tick was due.
    last_tick: u32,
    /// Cycles per tick minus one.
    reload: u32,
    timer0_deadline: Option<u32>,
    irq0_cb: Option<fn()>,
    timer0_cb: Option<fn()>,
    tick_hook: Option<fn()>,
}

struct Shared(UnsafeCell<State>);
// SAFETY: Single core. Fields are only changed with interrupts masked or from
// the interrupt handler, which cannot nest.
unsafe impl Sync for Shared {}

static STATE: Shared = Shared(UnsafeCell::new(State {
    in_isr: false,
    switch_pending: false,
    irq0_pending: false,
    timer_due: false,
    tick_on: false,
    last_tick: 0,
    reload: 0,
    timer0_deadline: None,
    irq0_cb: None,
    timer0_cb: None,
    tick_hook: None,
}));

/// Volatile access to one field, without masking interrupts.
macro_rules! field {
    ($f:ident) => {
        // SAFETY: Word or byte reads are atomic on this CPU.
        unsafe { (&raw const (*STATE.0.get()).$f).read_volatile() }
    };
    ($f:ident = $v:expr) => {
        // SAFETY: Word or byte writes are atomic on this CPU.
        unsafe { (&raw mut (*STATE.0.get()).$f).write_volatile($v) }
    };
}

/// Access the port state with interrupts masked. `f` must not call `with` again.
#[inline]
fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let s = irq_save_disable();
    // SAFETY: Interrupts are masked and `f` is not re-entrant.
    let r = f(unsafe { &mut *STATE.0.get() });
    irq_restore(s);
    r
}

#[inline]
pub fn ccount() -> u32 {
    let v: u32;
    // SAFETY: Reading CCOUNT has no side effects.
    unsafe { asm!("rsr {0}, ccount", out(reg) v, options(nomem, nostack)) };
    v
}

#[inline]
fn soft_irq() {
    // SAFETY: Pends software interrupt 7.
    unsafe { asm!("wsr {0}, intset", "rsync", in(reg) INT_SOFT, options(nostack)) };
}

/// Mask interrupts and return the previous PS.
#[inline(always)]
pub fn irq_save_disable() -> u32 {
    let ps: u32;
    // SAFETY: Raises INTLEVEL to 15. `nomem` is omitted so memory accesses are
    // not moved across the start of the critical section.
    unsafe { asm!("rsil {0}, 15", out(reg) ps, options(nostack)) };
    ps
}

#[inline(always)]
pub fn irq_restore(prev: u32) {
    // SAFETY: Restores the PS value saved by the matching `irq_save_disable`.
    unsafe { asm!("wsr {0}, ps", "rsync", in(reg) prev, options(nostack)) };
}

/// Whether interrupts were masked in a saved PS. An interrupt handler runs at
/// level 1, which does not count (matching PRIMASK on Cortex-M).
#[inline(always)]
pub fn ps_masked(ps: u32) -> bool {
    ps & 0xF > 1
}

#[inline]
pub fn is_masked() -> bool {
    let ps: u32;
    // SAFETY: Reading PS has no side effects.
    unsafe { asm!("rsr {0}, ps", out(reg) ps, options(nomem, nostack)) };
    ps_masked(ps)
}

#[inline(always)]
pub fn in_isr() -> bool {
    field!(in_isr)
}

#[inline]
pub fn wait_for_interrupt() {
    // SAFETY: Sleeps with INTLEVEL 0 until an interrupt arrives.
    unsafe { asm!("waiti 0", options(nostack)) };
}

/// Clear stale interrupts left by the boot ROM and enable the two we use.
///
/// # Safety
/// Call once at boot, after VECBASE points at our vectors.
pub unsafe fn init_interrupts() {
    unsafe {
        asm!(
            "wsr {all}, intclear",
            "rsr {t}, ccount",
            "addi {t}, {t}, -1",
            "wsr {t}, ccompare0",
            "wsr {en}, intenable",
            "movi {t}, 0x20",
            "wsr {t}, ps",
            "rsync",
            all = in(reg) u32::MAX,
            en = in(reg) INT_TIMER | INT_SOFT,
            t = out(reg) _,
            options(nostack)
        );
    }
}

#[inline(always)]
pub fn pend_context_switch() {
    field!(switch_pending = true);
    // The handler checks the flag on its way out.
    if !field!(in_isr) {
        soft_irq();
    }
}

/// Wait until a requested switch has happened. The interrupt can arrive a few
/// instructions late, so poll the flag. Returns at once if it cannot run yet.
#[inline(always)]
pub fn sync_barrier() {
    if is_masked() || field!(in_isr) {
        return;
    }
    while field!(switch_pending) {}
}

/// Build the first register frame of a task. See `boot.rs` for the layout.
pub fn init_task_stack(
    stack_top: usize,
    entry: extern "C" fn(usize) -> !,
    arg: usize,
    exit_handler: extern "C" fn() -> !,
) -> u32 {
    let sp = (stack_top & !15) - FRAME_BYTES;
    let f = sp as *mut u32;
    // SAFETY: The frame lies inside the caller's static stack.
    unsafe {
        for i in 0..FRAME_BYTES / 4 {
            f.add(i).write_volatile(0);
        }
        f.write_volatile(exit_handler as usize as u32); // a0: return address
        f.add(1).write_volatile(0x30); // PS: UM | EXCM (rfe clears EXCM)
        f.add(2).write_volatile(entry as usize as u32); // EPC1
        f.add(4).write_volatile(arg as u32); // a2: first argument
    }
    sp as u32
}

pub fn start_first_task() -> ! {
    let _ = irq_save_disable();
    let sp = crate::kernel::sched::pick_first_task_from_svc();
    // SAFETY: `sp` points at a valid frame. Interrupts stay masked until `rfe`.
    unsafe {
        asm!("mov a2, {0}", "j _restore_frame", in(reg) sp, options(noreturn));
    }
}

/// Program CCOMPARE0 for the earliest deadline. Returns false if that deadline
/// has already passed and must be handled now.
fn arm_next(s: &State) -> bool {
    let now = ccount();
    let mut wait: Option<u32> = None;
    let mut consider = |deadline: u32| -> bool {
        let left = deadline.wrapping_sub(now) as i32;
        if left <= 0 {
            return false;
        }
        wait = Some(wait.map_or(left as u32, |w| w.min(left as u32)));
        true
    };
    if s.tick_on && !consider(s.last_tick.wrapping_add(s.reload + 1)) {
        return false;
    }
    if let Some(d) = s.timer0_deadline {
        if !consider(d) {
            return false;
        }
    }
    let target = now.wrapping_add(wait.unwrap_or(0x7FFF_FFFF));
    // SAFETY: Writing CCOMPARE0 also clears its pending interrupt.
    unsafe { asm!("wsr {0}, ccompare0", "rsync", in(reg) target, options(nostack)) };
    // Passed while we were programming it? Then the match may have been missed.
    (target.wrapping_sub(ccount()) as i32) > 0
}

fn rearm() {
    if with(|s| {
        s.timer_due = !arm_next(s);
        s.timer_due
    }) {
        soft_irq();
    }
}

/// Run overdue ticks and the one-shot timer, then program the next deadline.
fn timer_interrupt(st: *mut State) {
    // SAFETY (whole function): Runs in the interrupt handler, which cannot nest.
    // Callbacks may change the state, so it is accessed through the raw pointer.
    unsafe {
        loop {
            (*st).timer_due = false;
            // Critical sections can last several ticks, so catch up.
            while (*st).tick_on && ccount().wrapping_sub((*st).last_tick) > (*st).reload {
                (*st).last_tick = (*st).last_tick.wrapping_add((*st).reload + 1);
                if let Some(f) = (*st).tick_hook {
                    f();
                }
                crate::kernel::sched::on_systick();
            }
            super::uart::drain();
            if let Some(d) = (*st).timer0_deadline
                && d.wrapping_sub(ccount()) as i32 <= 0
            {
                (*st).timer0_deadline = None;
                if let Some(f) = (*st).timer0_cb {
                    f();
                }
            }
            if (*st).timer0_deadline.is_none() && (*st).tick_on {
                // Usual case: only the tick is active.
                let next = (*st).last_tick.wrapping_add((*st).reload + 1);
                asm!("wsr {0}, ccompare0", "rsync", in(reg) next, options(nostack));
                if next.wrapping_sub(ccount()) as i32 > 0 {
                    break;
                }
            } else if arm_next(&*st) {
                break;
            }
        }
    }
}

/// Called by `_exception_entry` on the interrupt stack. Returns the stack
/// pointer of the frame to resume.
#[unsafe(no_mangle)]
extern "C" fn lx106_exception(sp: u32, cause: u32) -> u32 {
    if cause != 4 {
        super::boot::report_fault(sp, cause);
    }
    let pending: u32;
    let st = STATE.0.get();
    // SAFETY: Interrupts cannot nest here, so the state needs no masking. The
    // software interrupt is acknowledged before looking at the flags, so a
    // request made after this point raises it again.
    unsafe {
        asm!("rsr {p}, interrupt", "wsr {s}, intclear", p = out(reg) pending,
            s = in(reg) INT_SOFT, options(nostack));
        (*st).in_isr = true;
        if pending & INT_TIMER != 0 || (*st).timer_due {
            timer_interrupt(st);
        }
        if (*st).irq0_pending {
            (*st).irq0_pending = false;
            if let Some(f) = (*st).irq0_cb {
                f();
            }
        }
        let mut next = sp;
        if (*st).switch_pending {
            (*st).switch_pending = false;
            if crate::kernel::sched::is_started() {
                next = crate::kernel::sched::context_switch(sp);
            }
        }
        (*st).in_isr = false;
        next
    }
}

pub fn init_systick(reload: u32) {
    with(|s| {
        s.reload = reload & 0x00FF_FFFF;
        s.last_tick = ccount();
        s.tick_on = true;
    });
    rearm();
}

pub fn stop_systick() {
    with(|s| s.tick_on = false);
}

pub fn systick_enabled() -> bool {
    field!(tick_on)
}

pub fn systick_rvr() -> u32 {
    field!(reload)
}

/// A tick is due but has not been processed yet.
pub fn systick_pending() -> bool {
    with(|s| s.tick_on && ccount().wrapping_sub(s.last_tick) > s.reload)
}

/// SysTick-style down-counter. It stops at 0 once two ticks are overdue, so
/// kernel time never runs backwards during a long critical section.
pub fn systick_cvr() -> u32 {
    with(|s| {
        let late = ccount().wrapping_sub(s.last_tick);
        let period = s.reload + 1;
        if late < period {
            s.reload - late
        } else {
            s.reload.saturating_sub(late - period)
        }
    })
}

pub fn set_systick_hook(hook: Option<fn()>) {
    with(|s| s.tick_hook = hook);
}

pub fn register_irq0(cb: fn()) {
    with(|s| s.irq0_cb = Some(cb));
}

pub fn pend_irq0() {
    field!(irq0_pending = true);
    soft_irq();
    if !is_masked() {
        while field!(irq0_pending) && !field!(in_isr) {}
    }
}

pub fn init_timer0(cb: fn()) {
    with(|s| s.timer0_cb = Some(cb));
}

pub fn arm_timer0_oneshot(cycles: u32) {
    with(|s| s.timer0_deadline = Some(ccount().wrapping_add(cycles.max(1))));
    rearm();
}
