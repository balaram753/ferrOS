# ferrOS

A small, preemptive real-time operating system kernel, written from scratch in Rust. It runs on ARM Cortex-M3 (in QEMU) and on real ESP8266 hardware.

**On an ESP8266, ferrOS beats FreeRTOS with comparable safety checks enabled in 8 of 13 benchmarks.** Its checks are always on, and it uses no external crates, no heap, and no `static mut`.

| | ferrOS | FreeRTOS + checks | |
|---|---|---|---|
| Semaphore give + take | **140** | 216 | 35% faster |
| Semaphore ping-pong | **1352** | 1817 | 26% faster |
| Simulated network scan, per frame | **2373** | 2870 | 17% faster |
| Queue to a waiting task | **1422** | 1672 | 15% faster |
| Event wakes a task | **1298** | 1477 | 12% faster |

CPU cycles on a NodeMCU, lower is better. [Full results](#benchmarks), including the tests FreeRTOS wins.

**Stress tested on hardware:** 1 hour 50 minutes on an ESP8266 with 243 million task switches and 9.3 million interrupts, and no errors detected. [Details](#stress-test)

Status: work in progress. The longest test so far is under two hours, so do not use it in products yet.

## Why ferrOS

- **Safety checks are always on.** Stack overflow detection, misuse checks, deadlock reports and CPU statistics are part of the kernel. In FreeRTOS, similar checks are optional and slow it down.
- **Rust prevents common mistakes at compile time.** Data behind a `Mutex<T>` cannot be reached without locking it, the lock is released automatically, and queues are typed.
- **Everything is static.** No heap means no fragmentation and no allocation failures while running.
- **Small and readable.** There are no dependencies, and all CPU-specific code sits behind `src/arch/mod.rs`.

FreeRTOS is still the better choice for proven reliability, wide hardware support, Wi-Fi and networking, and the lowest task-switch and interrupt cost.

## Benchmarks

### ESP8266, real hardware

CPU cycles per operation on a NodeMCU at 52 MHz. Lower is better. **Bold** marks the lower of ferrOS and FreeRTOS + checks.

| Operation | FreeRTOS | FreeRTOS + checks | ferrOS |
|---|---|---|---|
| Task switch | 267 | **401** | 464 |
| Semaphore give + take | 158 | 216 | **140** |
| Mutex lock + unlock | 213 | 287 | **268** |
| Queue send + receive | 228 | **278** | 283 |
| Semaphore ping-pong | 1389 | 1817 | **1352** |
| Queue to waiting task | 1307 | 1672 | **1422** |
| Event wakes a task | 1122 | 1477 | **1298** |
| Resume + suspend | 745 | 1037 | **992** |
| Contended mutex | 2868 | 3718 | **3321** |
| Interrupt to task | 339 | **507** | 560 |
| Tick interrupt | 344 | **347** | 472 |
| Scan: one frame | 2439 | 2870 | **2373** |
| Scan: wake-up delay | 438 | **591** | 613 |

- "FreeRTOS + checks" turns on asserts, stack overflow checks and run-time stats. ferrOS always has similar checks on, so this is the closer comparison.
- ferrOS is lower in 8 of 13 tests against FreeRTOS + checks, and in 3 of 13 against plain FreeRTOS.
- FreeRTOS-Kernel V11.3.3 has no official port for this chip, so the one used here was written for this benchmark. It shares its design with the ferrOS port.
- The scan is simulated: both kernels process the same 1,300 generated Wi-Fi beacon frames. Both found all 24 networks and dropped no frames. ferrOS has no Wi-Fi driver.
- Median of 3 runs. FreeRTOS has 2, because one of its runs did not complete.
- See [benchmarks/esp8266/README.md](benchmarks/esp8266/README.md) for how to reproduce them.

### Cortex-M3, QEMU

Instructions executed per operation. Lower is better.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="benchmarks/chart-dark.svg">
  <img alt="Bar chart of instructions per kernel operation for FreeRTOS, FreeRTOS with checks, and ferrOS, measured in QEMU. The table below has the same numbers." src="benchmarks/chart-light.svg" width="860">
</picture>

| Operation | FreeRTOS | FreeRTOS + checks | ferrOS |
|---|---|---|---|
| Task switch | 57 | **127** | 193 |
| Semaphore give + take | 78 | 131 | **65** |
| Mutex lock + unlock | 101 | 159 | **127** |
| Queue send + receive | 135 | 188 | **137** |
| Semaphore ping-pong | 574 | 937 | **596** |
| Queue to a waiting task | 556 | 859 | **624** |
| Event flag wakes a task | 396 | 595 | **586** |
| Resume + suspend | 259 | 453 | **423** |
| Mutex with a waiting task | 1225 | 1927 | **1495** |
| Interrupt to task | 173 | **282** | 310 |
| Tick interrupt | 52 | **52** | 69 |

- Measured in QEMU 8.2.2 (lm3s6965evb), not on real hardware. These are instruction counts, not time or CPU cycles, and averages, not worst cases.
- ferrOS is lower in 8 of 11 tests against FreeRTOS + checks, and in 1 of 11 against plain FreeRTOS. It also has an MPU stack guard here.
- See [benchmarks/README.md](benchmarks/README.md) for how to reproduce them.

## Stress test

On 2026-12-26, ferrOS ran for 1 hour 50 minutes on a NodeMCU (ESP8266, 52 MHz) with every part of the kernel busy at once. Each part checked its own results.

| Activity | Count | What was checked |
|---|---|---|
| Task switches | 243.8 million | CPU registers keep their values |
| Interrupts at random moments | 9.3 million | None lost |
| Queue messages | 96.1 million | None lost, repeated or damaged |
| Mutex rounds, three priorities | 7.0 million | One task inside at a time, priority restored afterwards |
| Software timer runs | 942,856 | None missed |

No errors were detected. Stack use did not grow, no ticks were lost, and the run crossed the point where the 32-bit tick counter wraps around.

This was one run on one board. Longer runs are planned.

## Run it on an ESP8266

`examples/esp8266_demo.rs` runs a self-test, then blinks the LED and prints statistics over USB. See [esp8266/README.md](esp8266/README.md) to build and flash it on a NodeMCU.

## Features

- **Boot & Fault Handling (Cortex-M3)**: Hand-written vector table, `.data`/`.bss` initialization, LM3S6965 UART0 `print!`/`println!` macros, panic handler, and `HardFault`/`MemManage` register + `CFSR`/`HFSR`/`MMFAR` dumper.
- **Tasks & Scheduler**: Static TCBs and caller-supplied `StaticStack<N>` stacks, separate `MSP`/`PSP`, 32 fixed priorities (`0` = highest, `31` = idle `WFI`), O(1) `CLZ` ready-bitmap lookup, and round-robin time slicing.
- **Context Switching (Cortex-M3)**: First task launched via `SVCall` (`EXC_RETURN = 0xFFFFFFFD`), deferred switches via lowest-priority `PendSV` saving/restoring `r4-r11`.
- **Time**: 1 kHz `SysTick` with 64-bit monotonic cycle timestamps, wrap-safe tick comparisons, `sleep()`, and drift-free `sleep_until()`.
- **Synchronization**:
  - `Mutex<T>` with RAII `!Send` guard and transitive priority inheritance (including nested locks, out-of-order unlocks, waiter timeouts, `set_priority`, and deadlock cycle detection).
  - Counting `Semaphore`, 32-bit `EventFlags` (`Any`/`All`, optional clear), and bounded `Queue<T, N>` with `MaybeUninit` storage.
  - Try, wait-forever, and timeout variants; highest-priority waiter woken first; ISR-safe `*_from_isr` variants.
- **Software Timers**: Fixed pool (`MAX_TIMERS`) of one-shot and periodic timers with generation-checked handles, running callbacks in a dedicated timer service task.
- **Stack Protection (Cortex-M3)**: Hardware MPU 32-byte no-access guards under both `MSP` and the running task's `PSP`, plus `0xDEAD_BEEF` stack canaries and high-water marks.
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

- **Limited hardware testing**: The ESP8266 port has run on one NodeMCU, for up to 1 hour 50 minutes. On two occasions the program did not appear to start after a reset; a second reset worked in the one case where it was tried. The cause is not known yet. The Cortex-M3 port has been tested only in QEMU (`lm3s6965evb`), never on real Cortex-M silicon, which needs its own clock setup in `Reset_Handler` and a replacement for semihosting exit.
- **No Wi-Fi or networking**: The ESP8266 radio needs Espressif's closed driver, which ferrOS does not support.
- **No MPU on the ESP8266**: There, a stack overflow is found at the next task switch rather than immediately.
- **Failing test**: Stage 8 on Cortex-M3 fails its false deadlock report check with Rust 1.100.1.
- **QEMU numbers are not cycle counts**: QEMU runs with `-icount shift=5` (`32 ns`/instruction, `12.5 MHz` SysTick), so timing and switch-cost figures reflect QEMU instruction counts, not real hardware cycle counts.
- **No task isolation**: All tasks run in privileged Thread mode (`CONTROL.nPRIV = 0`); the MPU protects stack guard regions only, so there is no memory isolation between tasks.
- **Guard-jump hazard**: A single large stack frame (`sub sp, #N` > 32 bytes) can skip over the 32-byte MPU guard without touching it; `context_switch` catches this on the next switch via SP-range and canary checks, not at the instant of the jump.
- **Whole-system deadlock detection**: A possible deadlock is reported only when the entire system is stuck (only the idle task is runnable, no task has a deadline, and no software timer is active). Partial deadlocks among a subset of tasks while another task keeps running are not reported.
