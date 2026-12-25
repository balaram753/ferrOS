# ferrOS vs FreeRTOS on the ESP8266

The same tests as `benchmarks/`, measured with the CPU cycle counter, plus a
simulated network scan.

- FreeRTOS-Kernel V11.3.3, built with GCC -O2 and link-time optimisation.
- `FreeRTOS+checks` adds asserts, stack overflow checks and run-time stats.
  ferrOS always has similar checks on, so this is the closer comparison.
- FreeRTOS has no official LX106 port for this version. The one here was written
  for the benchmark and uses the same vectors, register frame and software
  interrupt as the ferrOS port.
- Both run from RAM at 52 MHz with the same tasks, loops and data.

## Simulated scan

An interrupt delivers 1,300 generated 802.11 beacon frames from 24 access points.
A task parses each frame and updates a table behind a mutex. `scan_frame` is the
time from the interrupt until the frame is processed and the first task runs
again. `scan_wake` is the delay until the parser task starts.

This does not use the radio. ferrOS has no Wi-Fi driver: Espressif's is a closed
library made for its own SDKs.

## Run

    FREERTOS_SRC=/path/to/FreeRTOS-Kernel benchmarks/esp8266/build.sh OUTDIR
    esp8266/build.sh esp8266_bench

Turn each ELF file into an image with `esptool elf2image`, as `esp8266/build.sh`
does. `compare.py` flashes the images to a NodeMCU and prints the table. It looks
for these files next to it and skips missing ones:

- `bench-freertos.bin` and `bench-freertos-checks.bin`
- `bench-ferros.bin`
- `bench-ferros-before.bin`: ferrOS before the speed work, for comparison

`results.txt` holds the reference run.
