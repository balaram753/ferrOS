# ferros vs FreeRTOS on QEMU

Compares ferros v0.1.2 with FreeRTOS-Kernel V11.3.3, ARM_CM3 port, on the QEMU `lm3s6965evb` machine.
`results.txt` holds a reference run (QEMU 8.2.2, GCC 13.2.1, rustc 1.100.1). Other compiler versions give slightly different numbers.

## Run it (in WSL)

    sudo apt install gcc-arm-none-eabi libnewlib-arm-none-eabi qemu-system-arm python3
    FREERTOS_SRC=/path/to/FreeRTOS-Kernel bash benchmarks/run.sh

`FREERTOS_SRC` is required and must point to a FreeRTOS-Kernel source tree. Set `FERROS`, `CARGO` or `OUT` to override the default paths (`FERROS` defaults to the repository root). No FreeRTOS source file is modified.

To redraw the chart after a new run, save the output of `run.sh` as `results.txt`, then run this from the repository root:

    python3 benchmarks/chart.py

## What is compared

- FreeRTOS: static allocation, preemption, time slicing, CLZ task selection, no extra checks.
- FreeRTOS+checks: adds configASSERT, stack overflow check method 2, 64-bit run-time stats and the trace facility.
- ferros: as shipped. Stack check, canary, MPU guard, CPU stats and misuse checks are always on.
- FreeRTOS is built with -O2 and link-time optimisation. ferros uses its own release profile (opt-level 2 with LTO after the performance patch).

Both programs use the same task layout, loops and 1,000 operations per test. The tick interrupt is kept out of the measured loops.

## Limits

- The unit is instructions executed, not time or CPU cycles. QEMU does not model flash wait states, pipeline stalls or bus delays.
- The checks in FreeRTOS+checks are similar to those in ferros, not identical. The ARM_CM3 port has no MPU guard.
- These are averages, not worst-case times, so they say nothing about hard real-time guarantees.
- ferros reaches its interrupt callback through a small registration layer. `isr_to_task` starts inside the callback, so that layer is not counted.

The ESP8266 comparison, measured on real hardware, is in [esp8266/](esp8266/README.md).
