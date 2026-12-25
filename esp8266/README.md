# ferrOS on the ESP8266 (NodeMCU)

Bare-metal port for the Xtensa LX106. It does not use the Espressif SDK, so there
is no Wi-Fi. The boot ROM loads the whole image into RAM.

## Build

Needs Linux or WSL with:

- nightly Rust and its `rust-src` component (Rust 1.100 or newer)
- `gcc-xtensa-lx106` (used as the linker)
- `esptool`

```bash
esp8266/build.sh                 # builds examples/esp8266_demo.rs
```

Built with Rust 1.100.1, GCC 13.2 and esptool 4.7.

## Flash and view the output

```bash
python -m esptool --port PORT write_flash 0x0 target/esp8266_demo-0x00000.bin
python -m serial.tools.miniterm PORT 115200
```

This replaces the firmware on the board. Upload any Arduino sketch to go back.

## Limits

- No MPU: a stack overflow is found at the next context switch, not at once.
- One interrupt level: interrupts do not nest.
- Printing goes through a 1 KiB buffer that the tick interrupt empties. Once it
  is full, or before the tick starts, printing waits with interrupts masked.
- Atomics are implemented by masking interrupts.
- Code must fit in 32 KiB of IRAM. The linker stops the build if it does not.
- The CPU runs at the 52 MHz boot clock, which assumes a 26 MHz crystal. The
  `esp8266-160mhz` feature switches to 160 MHz.

## Tests

Build with `--features qemu-lx106,test-stageN` and run in
`qemu-system-xtensa -M sim -cpu lx106 -semihosting -icount shift=5,sleep=off`.
QEMU resets to ROM, so also pass `-device loader,addr=ENTRY,cpu-num=0` with the
ELF entry address. Some test builds exceed 32 KiB, so also link
with `-Wl,--defsym=__iram_size=0x10000`. Stages 1 to 6 and 8 pass, apart from Stage 8 test 2b, which
needs nested interrupts and is skipped. Stage 7 tests the MPU and does not apply.
