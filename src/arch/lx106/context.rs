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
    in_isr: bool,
    switch_pending: bool,
    irq0_pending: bool,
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
// SAFETY: Single core. Only touched with interrupts masked or from the
// (non-nesting) interrupt handler; see `with`.
unsafe impl Sync for Shared {}

static STATE: Shared = Shared(UnsafeCell::new(State {
    in_isr: false,
    switch_pending: false,
    irq0_pending: false,
    tick_on: false,
    last_tick: 0,
    reload: 0,
    timer0_deadline: None,
    irq0_cb: None,
    timer0_cb: None,
    tick_hook: None,
}));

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

/// Mask interrupts. Bit 0 of the result is set if they were already masked;
/// the rest holds the previous PS. An interrupt handler runs at level 1, which
/// does not count as masked (matching PRIMASK on Cortex-M).
#[inline]
pub fn irq_save_disable() -> u32 {
    let ps: u32;
    // SAFETY: Raises INTLEVEL to 15. `nomem` is omitted so memory accesses are
    // not moved across the start of the critical section.
    unsafe { asm!("rsil {0}, 15", out(reg) ps, options(nostack)) };
    (ps << 1) | ((ps & 0xF) > 1) as u32
}

#[inline]
pub fn irq_restore(prev: u32) {
    // SAFETY: Restores the PS value saved by the matching `irq_save_disable`.
    unsafe { asm!("wsr {0}, ps", "rsync", in(reg) prev >> 1, options(nostack)) };
}

pub fn is_masked() -> bool {
    let ps: u32;
    // SAFETY: Reading PS has no side effects.
    unsafe { asm!("rsr {0}, ps", out(reg) ps, options(nomem, nostack)) };
    ps & 0xF > 1
}

pub fn in_isr() -> bool {
    with(|s| s.in_isr)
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

pub fn pend_context_switch() {
    with(|s| s.switch_pending = true);
    soft_irq();
}

/// Wait until a requested switch has happened. The interrupt can arrive a few
/// instructions late, so poll the flag. Returns at once if it cannot run yet.
#[inline]
pub fn sync_barrier() {
    if is_masked() {
        return;
    }
    while with(|s| s.switch_pending && !s.in_isr) {}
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
    if with(|s| !arm_next(s)) {
        soft_irq();
    }
}

/// Called by `_exception_entry` on the interrupt stack. Returns the stack
/// pointer of the frame to resume.
#[unsafe(no_mangle)]
extern "C" fn lx106_exception(sp: u32, cause: u32) -> u32 {
    if cause != 4 {
        super::boot::report_fault(sp, cause);
    }
    with(|s| s.in_isr = true);
    loop {
        // SAFETY: Acknowledge the software interrupt before looking for work,
        // so a request made after this point raises it again.
        unsafe { asm!("wsr {0}, intclear", "rsync", in(reg) INT_SOFT, options(nostack)) };

        // Printing masks interrupts and can last several ticks, so catch up.
        while with(|s| {
            let due = s.tick_on && ccount().wrapping_sub(s.last_tick) > s.reload;
            if due {
                s.last_tick = s.last_tick.wrapping_add(s.reload + 1);
            }
            due
        }) {
            if let Some(f) = with(|s| s.tick_hook) {
                f();
            }
            crate::kernel::sched::on_systick();
        }
        let timer = with(|s| match s.timer0_deadline {
            Some(d) if (d.wrapping_sub(ccount()) as i32) <= 0 => {
                s.timer0_deadline = None;
                s.timer0_cb
            }
            _ => None,
        });
        if let Some(f) = timer {
            f();
        }
        let irq0 = with(|s| if core::mem::take(&mut s.irq0_pending) { s.irq0_cb } else { None });
        if let Some(f) = irq0 {
            f();
        }
        if with(|s| !s.irq0_pending && arm_next(s)) {
            break;
        }
    }
    let switch = with(|s| core::mem::take(&mut s.switch_pending));
    let next = if switch && crate::kernel::sched::is_started() {
        crate::kernel::sched::context_switch(sp)
    } else {
        sp
    };
    with(|s| s.in_isr = false);
    next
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
    with(|s| s.tick_on)
}

pub fn systick_rvr() -> u32 {
    with(|s| s.reload)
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
    with(|s| s.irq0_pending = true);
    soft_irq();
    if !is_masked() {
        while with(|s| s.irq0_pending && !s.in_isr) {}
    }
}

pub fn init_timer0(cb: fn()) {
    with(|s| s.timer0_cb = Some(cb));
}

pub fn arm_timer0_oneshot(cycles: u32) {
    with(|s| s.timer0_deadline = Some(ccount().wrapping_add(cycles.max(1))));
    rearm();
}
