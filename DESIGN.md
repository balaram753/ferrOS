# ferros — Design Document

`ferros` is a small, preemptive, `#![no_std]` real-time operating system kernel written from scratch in stable Rust for ARM Cortex-M3 (`thumbv7m-none-eabi`), targeting QEMU `lm3s6965evb`.

- **Zero external crates** in the kernel (`core` only).
- **Zero heap allocation**: all TCBs, task stacks, sync primitives, and timers live in static memory.
- **Portability**: all CPU- and board-specific code lives in `src/arch/cortex_m/` behind a small `arch` interface (`src/arch/mod.rs`).

---

## 1. Memory Map (`lm3s6965evb`)

| Region | Start Address | Size | Contents |
|---|---|---|---|
| **Flash (ROM)** | `0x0000_0000` | 256 KiB | `.vector_table` (must be at `0x0000_0000`), `.text`, `.rodata`, `.data` initial values (LMA) |
| **SRAM (RAM)** | `0x2000_0000` | 64 KiB | `.data` (VMA), `.bss` (static TCB table, scheduler, timers, caller-supplied task stacks), MSP (kernel/ISR stack) |

### RAM Layout (low to high addresses)

```
0x2000_0000  +-----------------------------------+
             | .data (initialized globals)       |
             +-----------------------------------+
             | .bss (zero-initialized globals:   |
             |   TCB pool, scheduler bitmaps,    |
             |   caller-supplied task stacks)    |
             +-----------------------------------+
             | ... unused RAM ...                |
             +-----------------------------------+
             | MSP / Kernel & ISR Stack          |
             | (grows downward from _stack_top)  |
0x2001_0000  +-----------------------------------+ _stack_top (64 KiB)
```

### Per-Task Stack Layout (with MPU Guard & Canary)

Each task uses a caller-supplied static stack (`#[repr(C, align(32))]` or aligned to the MPU guard size). Tasks run in Thread mode using **PSP** (Process Stack Pointer); exceptions and interrupts always run on **MSP** (Main Stack Pointer).

```
High Addr (stack_top) -> +-----------------------------------+
                         | Hardware frame (xPSR, PC, LR,     |
                         |   R12, R3, R2, R1, R0)            |
                         +-----------------------------------+
                         | Software frame (R11..R4)          |
       Saved PSP ------> +-----------------------------------+
                         | ... free stack space ...          |
                         |   (filled with 0xA5A5_A5A5 for    |
                         |    high-water mark measurement)   |
                         +-----------------------------------+
                         | Stack Canary (0xDEAD_BEEF)        |
                         +-----------------------------------+
                         | MPU Guard Region (32 B, No-Access)|
Low Addr (stack_base) -> +-----------------------------------+
```

- When a task is switched in, the MPU configures a 32-byte **No-Access** region (`AP = 0b000`, denying both privileged and unprivileged access) at `stack_base` (32-byte aligned) with one `RBAR` write and a `dsb`. The exception return that follows synchronizes the pipeline, so the new guard is active before the task runs.
- Software stack canary (`0xDEAD_BEEF`) and watermark (`0xA5A5_A5A5`) sit **just above** the guard region (never inside it, or checking the canary would fault).
- **Large stack frame caveat**: A single function with a stack frame larger than 32 bytes (e.g. a large local array) can jump over the 32-byte guard region without touching it. Keep task stack frames small or place larger buffers in static memory.
- **Exception frame validity (`MSTKERR`)**: On stack overflow into the MPU guard, the hardware exception entry itself may fail to push the 8-word frame (`CFSR.MMFSR.MSTKERR`). The fault handler must check `MSTKERR` before dereferencing the stacked frame pointer.

---

## 2. Task State Diagram

```
                 create()
  [Dormant] ------------------> [Ready] <-------------------+
                                 |   ^                      |
                   dispatch()    |   |  preempt /           | wake() /
                (highest prio)   v   |  time-slice          | timeout /
                               [Running]                    | resume()
                                 |   |                      |
          +----------------------+   +------------------+   |
          |                                             |   |
          | block(reason, optional timeout)             |   |
          v                                             v   |
      [Blocked]                                     [Suspended]
   (Sleep, Mutex, Sem,                           (explicit suspend;
    EventFlags, Queue)                            stays out of ready
          |                                       queue until resume)
          +-------------------------------------------------+
          |
          | exit() (from Running)
          v
     [Terminated]  (slot can be reclaimed or remains inactive)
```

### Task States
- **Dormant**: Uninitialized TCB slot.
- **Ready**: Eligible to run; present in its effective-priority ready queue and marked in the 32-bit `ready_bitmap`.
- **Running**: Currently executing on the CPU (`current_task`).
- **Blocked**: Waiting on time (`sleep` / `sleep_until`) or a synchronization primitive (`Mutex`, `Semaphore`, `EventFlags`, `Queue`), optionally with a wakeup deadline tick.
- **Suspended**: Explicitly paused via `suspend()`; not runnable until `resume()` is called.
- **Terminated**: Task function returned or called `exit()`.

### Priority Numbering & O(1) CLZ Lookup
- **32 priority levels: `0` is highest, `31` is lowest (Idle task).**
- `ready_bitmap: u32` maps priority `p` to bit `31 - p` (`1u32 << (31 - p)`).
- Finding the highest-priority ready task is a single `CLZ` instruction:
  `highest_prio = ready_bitmap.leading_zeros() as u8` (when `ready_bitmap != 0`).

### Idle Task
- Created automatically at priority `31` (`MAX_PRIORITIES - 1`, lowest).
- Never blocks; executes `wfi` (Wait For Interrupt) in a loop to save power/CPU in QEMU.

---

## 3. Exception & Interrupt Priorities

Cortex-M3 on `lm3s6965evb` implements **3 priority bits** (values `0x00`, `0x20`, `0x40`, `0x60`, `0x80`, `0xA0`, `0xC0`, `0xE0`), where **lower numerical value = higher urgency**.

| Exception / IRQ | Priority | Purpose |
|---|---|---|
| Reset / NMI / HardFault | Fixed (-3, -2, -1) | Boot, non-maskable fault, unrecoverable fault dump |
| MemManage / BusFault / UsageFault | `0x00` (Highest configurable) | Immediate MPU stack-overflow trap |
| SVCall (`SVC`) | `0x40` | Start the very first task from kernel init |
| Device IRQs (e.g., UART0, test IRQ) | `0x60` – `0xA0` | Peripheral interrupts; safe to call `*_from_isr` |
| SysTick | `0xC0` | 1 kHz system tick, wake expired sleepers, round-robin slice |
| PendSV | `0xE0` (Lowest) | Deferred context switch after all ISRs complete |

**Why PendSV is lowest (`0xE0`)**: If SysTick or a device IRQ wakes a higher-priority task, it sets `ICSR.PENDSVSET`. PendSV will not preempt any active ISR; it runs only when the CPU is about to return to Thread mode, ensuring we never switch to a task while an ISR is still in flight.

**Fault Escalation & SVC Rule**:
- When `PRIMASK = 1` (inside a critical section), `MemManage`, `BusFault`, and `UsageFault` cannot preempt and therefore **escalate to `HardFault`**.
- `HardFault_Handler` must decode `SCB.CFSR` (`MMFSR`, `BFSR`, `UFSR`), `SCB.HFSR`, and `SCB.MMFAR` (when `MMARVALID` is set) so escalated MPU stack overflows are still reported accurately.
- `SVC` must **never** be executed inside a critical section (`PRIMASK = 1`), because synchronous `SVC` at priority `0x40` cannot preempt when `PRIMASK` masks all configurable-priority exceptions and would escalate to `HardFault`.

---

## 4. Context Switch Sequence

### A. Starting the First Task (`SVC #0`)
1. Kernel creates the Idle task and user tasks, initializing each task's stack with a fake exception frame (`xPSR = 0x0100_0000` with Thumb bit set, `PC = entry_trampoline`, `LR = task_exit`, `R0 = arg`, and zeroed `R1..R3, R12, R4..R11`).
2. `arch::start_first_task(first_psp)`:
   - Configures MPU guard for the first task.
   - Executes `svc #0`.
3. `SVC_Handler` (naked asm):
   - Loads `first_psp` into `r0`.
   - `ldmia r0!, {r4-r11}` (pops software-saved registers).
   - `msr psp, r0` (sets PSP to the hardware frame).
   - Sets `lr = 0xFFFF_FFFD` (EXC_RETURN: return to Thread mode, use PSP).
   - `bx lr` — hardware automatically pops `r0-r3, r12, lr, pc, xpsr` and jumps to the first task.

### B. Task-to-Task Switch (`PendSV`)
1. Any reschedule point (tick preemption, time-slice expiry, `yield`, blocking, ISR wakeup) sets `SCB.ICSR.PENDSVSET`.
2. When no higher-priority exception is active, `PendSV_Handler` (naked asm) runs on **MSP**:
   - `mrs r0, psp` — read outgoing task's PSP.
   - `stmdb r0!, {r4-r11}` — push outgoing task's callee-saved registers onto its own stack.
   - Call `kernel_context_switch(outgoing_psp: u32) -> u32`:
     - Stores `outgoing_psp` in `current_task.sp`.
     - Selects highest-priority `Ready` task (`ready_bitmap.leading_zeros() as u8` via `CLZ`, where `0` is highest).
     - Rotates round-robin head if time slice expired.
     - Updates MPU guard region for the incoming task's stack (`dsb`, then exception return).
     - Updates per-task CPU cycle/tick accounting.
     - Returns `incoming_task.sp`.
   - `ldmia r0!, {r4-r11}` — pop incoming task's callee-saved registers.
   - `msr psp, r0` — update PSP.
   - `bx lr` (`EXC_RETURN = 0xFFFF_FFFD`) — hardware unstacks `r0-r3, r12, lr, pc, xpsr` and resumes incoming task.

---

## 5. Locking Rules & Concurrency Invariants

1. **No `static mut` references**:
   - All shared kernel state lives in `SyncCell<T>` (a thin `#[repr(transparent)]` wrapper around `core::cell::UnsafeCell<T>`).
   - `SyncCell<T>` implements `Sync` only with a documented invariant: mutable access is permitted **only** while inside a kernel critical section.

2. **Critical Sections (`PRIMASK` save/restore)**:
   - Entering a critical section reads `PRIMASK`, executes `cpsid i`, and returns an RAII `CritSec { prev_primask: u32 }` guard.
   - Dropping `CritSec` restores `PRIMASK` only if interrupts were previously enabled (`prev_primask & 1 == 0`).
   - This makes critical sections **naturally nestable** without a global nesting counter bug, and guarantees interrupts are re-enabled even on early return.
   - Critical sections are bounded by small fixed configuration constants (`O(MAX_TASKS)` / `O(MAX_TIMERS)` for queue/list/stats/deadlock scans, `O(1)` for ready-bitmap lookup) and are never held across `wfi`, blocking waits, or UART printing.

3. **Blocking, Timeouts & Wait Queues**:
   - `Mutex<T>`, `Semaphore`, `EventFlags`, and `Queue<T, N>` maintain waiter lists ordered by **effective priority** (highest priority = lowest number woken first, FIFO within equal priority).
   - Every blocking operation has a `*_timeout(ticks)` variant.
   - **Timeout vs. Wakeup Race**: Both the wait queue and the delay list are modified only inside a `PRIMASK` critical section. When a wakeup and a tick timeout happen around the same time, whichever enters the critical section first wins, sets the task's wakeup result, and atomically removes the task from **both** the wait queue and the delay list.
   - **Priority Inheritance (`Mutex<T>`)**:
     - Each `Mutex` tracks `owner: Option<TaskId>` and `waiters`.
     - When high-priority task `H` blocks on a `Mutex` owned by `L`, `L`'s effective priority is raised to `min(L.effective_prio, H.effective_prio)` (since `0` is highest).
     - If `L` is itself blocked on another `Mutex` owned by `M`, the boost propagates up the ownership chain (bounded by `MAX_TASKS` to prevent cycles).
     - **Waiter timeout**: If a waiter times out, it is removed from the mutex's waiter list, and the owner's effective priority is recalculated and propagated down any remaining lock chain.
     - **Priority change while blocked**: If a blocked task's base or inherited priority changes, it is repositioned in its current wait queue to maintain priority order.
     - **Out-of-order release**: Mutexes may be released in any order; on `unlock()`, the owner's effective priority is recalculated from its `base_priority` and the highest-priority waiter across all remaining mutexes it still holds.
     - **Exit / Suspend while holding a mutex**: Exiting a task while it still holds a mutex is a bug (panics in `task_exit()`). Suspending a task while it holds a mutex is permitted; it retains ownership and priority inheritance continues to update its effective priority so it runs at the boosted priority once resumed.
   - **Suspended while blocked / mutex**:
     - If a task is `Suspended` while waiting on a `WaitQueue` or `DelayList`, `suspended` and `blocked` are tracked independently: it remains in those lists, and when signaled or timed out while suspended, `wake_task_locked` removes it from both lists and records its `WakeReason` while leaving it `Suspended`; `resume()` later moves it to `Ready`.
     - If a **mutex owner** is suspended, it keeps ownership and priority inheritance continues to update its effective priority while suspended, so it runs at the inherited priority once resumed.
     - If a **mutex waiter** is suspended, it stays in the mutex's `WaitQueue` (and `DelayList` if timed); if unlocked while suspended, ownership is handed to it and it runs once resumed; if it times out while suspended, it is removed and the owner's priority is recalculated.

4. **Rust Type Safety & Misuse Guards**:
   - `Mutex<T>` and `Queue<T, N>` require `T: Send` (data crosses task boundaries); `MutexGuard<'a, T>` is `!Send` (must be unlocked by the locking task).
   - Each task stack wrapper (`StaticStack<N>`) hands out at most one `&'static mut TaskStack<N>` via an atomic `swap(true)` so two tasks cannot alias the same stack.
   - Calling any blocking function (`sleep`, `sleep_until`, `Semaphore::take`, `Queue::send`/`recv`, `EventFlags::wait`, `Mutex::lock`, and their `_timeout` variants) from an ISR (`IPSR != 0`), inside a critical section (`PRIMASK != 0`), from the idle task, or from a software timer callback panics immediately — even when the resource is already available.
   - `Mutex::lock()` panics on self-lock, deadlock cycles, or if a task exits while holding a mutex.
   - `sleep(n)` panics if `n > 2^31 - 2`; `timer::create` / `change_period` reject `period == 0 || period > 2^30` (`TimerError::InvalidPeriod`).
   - `try_*` and `*_from_isr` functions return `SyncError` (`WouldBlock`, `Timeout`, `Full`) or `TimerError` without blocking.

5. **ISR-Safe Primitives**:
   - `Semaphore::give_from_isr()`, `Queue::send_from_isr()`, `EventFlags::set_from_isr()`, `sched::resume_from_isr()`, and `timer::start_from_isr()` / `stop_from_isr()` / `reset_from_isr()` never block.
   - They take a short critical section, update state, wake the highest-priority waiter if any (removing it from the delay list too), and request `PendSV` if the woken task outranks the currently running task.

6. **Software Timers (`timer.rs`)**:
   - Fixed pool of `config::MAX_TIMERS` slots with generation numbers so stale handles cannot affect reused slots.
   - `timer::init()` spawns the timer service task (`config::TIMER_TASK_PRIO`, `config::TIMER_TASK_STACK_SIZE`) and is safe/idempotent before or after `sched::start()`.
   - Checking the next expiry and blocking happen in one critical section so a `start()` in between is not lost. Periodic timers advance on `exp + period` in O(1) using division for missed expiries.
   - Callbacks run in the timer task, never in an ISR or critical section. `stop()` / `reset()` clear `pending_run` so an expired-but-not-yet-started callback is cancelled.

7. **MPU Stack Protection (`mpu.rs`)**:
   - `sched::start()` calls `arch::init_mpu()` (also safe if called earlier at boot). Verifies `MPU_TYPE.DREGION >= 2`, enables MPU with `PRIVDEFENA = 1` and `HFNMIENA = 0`, and enables `MemManage` in `SCB.SHCSR`.
   - Region 0 is a fixed 32-byte no-access guard (`AP = 0b000`) at `_msp_guard_start` below `_msp_stack_bottom` in `link.ld` (with an `ASSERT` that `.bss` does not reach it).
   - Region 1 moves on `SVCall` and every `PendSV` (`context_switch`) to the incoming task's 32-byte-aligned `stack_base`, followed by `dsb` (the exception return is the context synchronization event).
   - `context_switch` also verifies outgoing `SP` is in `[canary_addr + 4 .. stack_top]` and `STACK_CANARY` (`0xDEAD_BEEF`) is intact, catching large frames that jump over the 32-byte guard.

8. **CPU Stats & Deadlock Detection (`sched.rs`)**:
   - Each task tracks a 64-bit `run_cycles` counter updated on every switch from a 64-bit `tick_count_64` + `SYST_CVR`, latching `SYST_CSR.COUNTFLAG`, `SCB.ICSR.PENDSTSET`, and wrap-around so time is strictly monotonic even when interrupts are masked or a higher-priority IRQ preempts `SysTick`. Interrupt handler time is charged to the interrupted task.
   - `stats_snapshot()` copies task counters inside one short critical section and computes stack high-water marks and largest-remainder integer CPU% (summing to 100%) outside it.
   - `idle_task` runs `check_possible_deadlock()` before `wfi`. It reports `[POSSIBLE DEADLOCK]` once until another task runs when: only idle is runnable, `DelayList` is empty, no software timer is active, and at least one non-idle task is blocked/suspended without `set_waiting_for_irq(id, true)`. With feature `deadlock-panic` (`config::DEADLOCK_PANIC`), it panics instead.

---

## 6. Testing Strategy

- **Host unit tests (`cargo test --target x86_64-pc-windows-msvc`)**: Pure logic modules (`ReadyLists`, `WaitQueue`, `DelayList`, `TimerList`, wrap-safe tick math) are tested on the host.
- **QEMU integration tests**:
  - Built with `cargo` on Windows and executed via `qemu-system-arm` inside WSL (`scripts/run-qemu.ps1`) using `-icount shift=5,sleep=off` for deterministic, repeatable timing and a 10-second `timeout` guard.
  - QEMU `lm3s6965evb` boots with `SYSCTL.RCC` at its reset state (`0x078e_3ac0`, PLL bypassed) and drives SysTick at **12.5 MHz** (`80 ns` per SysTick cycle). On real hardware, the reset/clock init must configure the PLL / `SYSCTL.RCC` to match `config::CPU_CLOCK_HZ` before starting SysTick.
  - Test interrupts are triggered via NVIC `IRQ 0` (`NVIC_ISPR0`) and hardware `Timer0A` (`IRQ 19`).
  - Pass/fail is reported over ARM semihosting (`SYS_EXIT`).
  - `scripts/test-all.ps1` runs host unit tests, all Stage 1–8 QEMU test builds, the default demo, and all 4 examples in both `dev` and `--release`.

---

## 7. File Structure

```
e:\R-RTOS\
├── Cargo.toml
├── .cargo/config.toml        # Default target thumbv7m-none-eabi + runner
├── link.ld                   # Linker script for lm3s6965evb (256K Flash, 64K RAM, MSP guard)
├── DESIGN.md                 # This document
├── README.md                 # Build, run, debug, API overview, limitations
├── scripts/
│   ├── run-qemu.ps1          # WSL qemu-system-arm runner with 10s timeout
│   └── test-all.ps1          # Full regression suite (host + dev + release)
├── examples/
│   ├── blinky.rs             # Two periodic tasks using sleep_until
│   ├── producer_consumer.rs  # Bounded Queue<T, N> example
│   ├── priority_inversion.rs # Mutex (PI) vs Semaphore (no PI) comparison
│   └── stats.rs              # CPU load table + possible-deadlock report
└── src/
    ├── main.rs               # Default demo & feature-gated stage test dispatcher
    ├── lib.rs                # Library root (kernel + arch + config)
    ├── config.rs             # Priorities, stack sizes, tick rate, max tasks/timers
    ├── tests/                # Per-stage QEMU integration tests (stage1.rs .. stage8.rs)
    ├── arch/
    │   ├── mod.rs            # Portable Arch port interface
    │   └── cortex_m/
    │       ├── mod.rs        # Cortex-M3 port implementation
    │       ├── boot.rs       # Vector table, Reset_Handler, fault dumpers, Timer0A/IRQ0
    │       ├── context.rs    # Naked SVC & PendSV handlers, SysTick, initial frame
    │       ├── mpu.rs        # MPU stack guard configuration
    │       ├── semihosting.rs# QEMU semihosting exit (SYS_EXIT)
    │       └── uart.rs       # LM3S6965 UART0 driver
    └── kernel/
        ├── mod.rs
        ├── bitmap.rs         # O(1) 32-level ReadyLists (CLZ) + host unit tests
        ├── crit.rs           # SyncCell & nestable PRIMASK critical section
        ├── print.rs          # print! / println! macros over UART0
        ├── task.rs           # StaticStack<N>, TaskStack<N>, canary/watermark constants
        ├── wait.rs           # Priority-ordered WaitQueue + host unit tests
        ├── time.rs           # Wrap-safe tick math & DelayList + host unit tests
        ├── sched.rs          # Scheduler, TCBs, CPU stats, deadlock detector
        ├── sync.rs           # Mutex<T> (PI), Semaphore, EventFlags, Queue<T, N>
        └── timer.rs          # Software timers (one-shot & periodic) + timer task
```
