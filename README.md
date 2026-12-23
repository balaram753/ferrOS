# ferrOS

`ferros` is a small, preemptive, `#![no_std]` `#![no_main]` real-time operating system (RTOS) kernel written from scratch in stable Rust for ARM Cortex-M3 (`thumbv7m-none-eabi`, QEMU `lm3s6965evb`). It has **zero external crates**, **zero heap allocation**, and **zero `static mut`**, with all CPU-specific code isolated behind `src/arch/mod.rs`.

Status: work in progress. We are actively working on ferrOS and will keep updating it for better performance.

## Benchmarks (QEMU only)

Instructions executed per operation. Lower is better.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="benchmarks/chart-dark.svg">
  <img alt="Bar chart of instructions per kernel operation for FreeRTOS, FreeRTOS with checks, and ferrOS, measured in QEMU. The table below has the same numbers." src="benchmarks/chart-light.svg" width="860">
</picture>

| Operation | FreeRTOS | FreeRTOS + checks | ferrOS |
|---|---|---|---|
| Task switch | 57 | 127 | 196 |
| Semaphore give + take | 78 | 131 | 72 |
| Mutex lock + unlock | 101 | 159 | 136 |
| Queue send + receive | 135 | 188 | 155 |
| Semaphore ping-pong | 574 | 937 | 625 |
| Queue to a waiting task | 556 | 859 | 650 |
| Event flag wakes a task | 396 | 595 | 603 |
| Resume + suspend | 259 | 453 | 428 |
| Mutex with a waiting task | 1225 | 1927 | 1537 |
| Interrupt to task | 173 | 282 | 315 |
| Tick interrupt | 52 | 52 | 83 |

- Measured in QEMU 8.2.2 (lm3s6965evb), not on real hardware. These are instruction counts, not time or CPU cycles, and averages, not worst cases.
- Compared with FreeRTOS-Kernel V11.3.3, built with -O2 and link-time optimisation.
- "FreeRTOS + checks" turns on asserts, stack overflow checks and run-time stats. ferrOS always has similar checks on, plus an MPU stack guard.
- ferrOS is lower in 7 of 11 tests against FreeRTOS + checks, and in 1 of 11 against plain FreeRTOS.
- We are working on task switching and interrupt handling next, and will update these numbers.
- See [benchmarks/README.md](benchmarks/README.md) for how to reproduce them.

## Features

- **Boot & Fault Handling**: Hand-written vector table, `.data`/`.bss` initialization, LM3S6965 UART0 `print!`/`println!` macros, panic handler, and `HardFault`/`MemManage` register + `CFSR`/`HFSR`/`MMFAR` dumper.
- **Tasks & Scheduler**: Static TCBs and caller-supplied `StaticStack<N>` stacks, separate `MSP`/`PSP`, 32 fixed priorities (`0` = highest, `31` = idle `WFI`), O(1) `CLZ` ready-bitmap lookup, and round-robin time slicing.
- **Context Switching**: First task launched via `SVCall` (`EXC_RETURN = 0xFFFFFFFD`), deferred switches via lowest-priority `PendSV` saving/restoring `r4-r11`.
- **Time**: 1 kHz `SysTick` with 64-bit monotonic cycle timestamps, wrap-safe tick comparisons, `sleep()`, and drift-free `sleep_until()`.
- **Synchronization**:
  - `Mutex<T>` with RAII `!Send` guard and transitive priority inheritance (including nested locks, out-of-order unlocks, waiter timeouts, `set_priority`, and deadlock cycle detection).
  - Counting `Semaphore`, 32-bit `EventFlags` (`Any`/`All`, optional clear), and bounded `Queue<T, N>` with `MaybeUninit` storage.
  - Try, wait-forever, and timeout variants; highest-priority waiter woken first; ISR-safe `*_from_isr` variants.
- **Software Timers**: Fixed pool (`MAX_TIMERS`) of one-shot and periodic timers with generation-checked handles, running callbacks in a dedicated timer service task.
- **Stack Protection**: Hardware MPU 32-byte no-access guards under both `MSP` and the running task's `PSP`, plus `0xDEAD_BEEF` stack canaries and high-water marks.
- **Diagnostics**: Per-task 64-bit CPU usage & stack stats (`print_cpu_stats()`) and idle-task `[POSSIBLE DEADLOCK]` detection.

## Windows + WSL Setup

Builds run natively on Windows with `cargo`, and binaries execute in QEMU inside WSL via [scripts/run-qemu.ps1](scripts/run-qemu.ps1):

```powershell
rustup target add thumbv7m-none-eabi
wsl -e qemu-system-arm --version
```

`qemu-system-arm` (10.2.1) is invoked with:
`qemu-system-arm -M lm3s6965evb -cpu cortex-m3 -nographic -semihosting-config enable=on,target=native -icount shift=5,sleep=off -kernel <elf>`
wrapped in a 10-second `timeout`.

## Running Examples and Tests

Run the default kernel demo:
```powershell
cargo run
```

Run the examples:
```powershell
cargo run --example blinky
cargo run --example producer_consumer
cargo run --example priority_inversion
cargo run --example stats
cargo run --example readme_minimal
```

Run host unit tests (pure scheduler/list/tick logic):
```powershell
cargo test --lib --target x86_64-pc-windows-msvc
```

Run the full regression suite (host + all Stage 1–8 QEMU builds + examples in `dev` and `--release`):
```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-all.ps1
```

## Debugging with GDB

1. Build the binary on Windows:
   ```powershell
   cargo build
   ```
2. Start QEMU halted and listening on GDB port `1234` inside WSL (from the repository root):
   ```powershell
   wsl -e qemu-system-arm -M lm3s6965evb -cpu cortex-m3 -nographic -semihosting-config enable=on,target=native -s -S -kernel target/thumbv7m-none-eabi/debug/ferros
   ```
3. Connect from a second terminal with `gdb-multiarch`:
   ```powershell
   wsl -e gdb-multiarch target/thumbv7m-none-eabi/debug/ferros -ex "target remote :1234" -ex "b ferros_main" -ex "c"
   ```

## API Overview

Configuration constants live in [src/config.rs](src/config.rs) (`MAX_PRIORITIES`, `MAX_TASKS`, `CPU_CLOCK_HZ`, `TICK_RATE_HZ`, `TIME_SLICE_TICKS`, `MAX_TIMERS`, `MPU_GUARD_SIZE`, `DEADLOCK_PANIC`).

- **Tasks & Time** (`ferros::kernel::sched`): `create_task`, `create_suspended`, `start`, `yield_now`, `exit`, `suspend`, `resume`, `resume_from_isr`, `set_priority`, `sleep`, `sleep_until`, `tick_count`, `now_cycles`, `print_cpu_stats`, `set_waiting_for_irq`.
- **Sync** (`ferros::kernel::sync`): `Mutex::new`, `Semaphore::new`, `Queue::new`, `EventFlags::new`.
- **Timers** (`ferros::kernel::timer`): `init`, `create`, `start`, `stop`, `reset`, `change_period`, `delete`, `*_from_isr`.

Minimal example:

```rust
#![no_std]
#![no_main]

use core::panic::PanicInfo;
use ferros::{arch, config, kernel::{sched, task::StaticStack}, println};

static STACK: StaticStack<1024> = StaticStack::new();

extern "C" fn worker(_arg: usize) -> ! {
    arch::init_systick((config::CPU_CLOCK_HZ / config::TICK_RATE_HZ) - 1);
    let mut wake = sched::tick_count();
    for i in 0..3 {
        println!("tick {}: hello {}", sched::tick_count(), i);
        let _ = sched::sleep_until(&mut wake, 10);
    }
    arch::exit_qemu(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn ferros_main() -> ! {
    arch::init_uart();
    let _ = sched::create_task(STACK.take(), worker, 0, 5);
    sched::start();
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\n[KERNEL PANIC] {}", info);
    arch::exit_qemu(false);
}
```

## Known Limitations

- **QEMU-only testing**: Tested only in QEMU (`lm3s6965evb`), never on real Cortex-M3 silicon. Real hardware requires configuring the PLL/clock tree in `Reset_Handler` to match `config::CPU_CLOCK_HZ` and replacing semihosting exit.
- **Not real hardware cycle counts**: QEMU runs with `-icount shift=5` (`32 ns`/instruction, `12.5 MHz` SysTick), so timing and switch-cost figures reflect QEMU instruction counts, not real hardware cycle counts.
- **No task isolation**: All tasks run in privileged Thread mode (`CONTROL.nPRIV = 0`); the MPU protects stack guard regions only, so there is no memory isolation between tasks.
- **Guard-jump hazard**: A single large stack frame (`sub sp, #N` > 32 bytes) can skip over the 32-byte MPU guard without touching it; `context_switch` catches this on the next switch via SP-range and canary checks, not at the instant of the jump.
- **Whole-system deadlock detection**: A possible deadlock is reported only when the entire system is stuck (only the idle task is runnable, no task has a deadline, and no software timer is active). Partial deadlocks among a subset of tasks while another task keeps running are not reported.
