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
- `print!` masks interrupts. At 115200 baud a long line holds them off for
  several ticks once the 128-byte UART FIFO is full. The tick handler catches up,
  so time is not lost, but tasks can run late.
- Atomics are implemented by masking interrupts.
- The CPU runs at 52 MHz, which assumes a 26 MHz crystal.

## Tests

Build with `--features qemu-lx106,test-stageN` and run in
`qemu-system-xtensa -M sim -cpu lx106 -semihosting -icount shift=7,sleep=off`.
QEMU resets to ROM, so also pass `-device loader,addr=ENTRY,cpu-num=0` with the
ELF entry address. Stages 1 to 6 and 8 pass, apart from Stage 8 test 2b, which
needs nested interrupts and is skipped. Stage 7 tests the MPU and does not apply.
