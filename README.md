# ferros

A small, preemptive, `#![no_std]` RTOS kernel written from scratch in stable Rust for ARM Cortex-M3 (`thumbv7m-none-eabi`), running in QEMU (`lm3s6965evb`).

## Windows + WSL Setup

Build with `cargo` on Windows and run `qemu-system-arm` inside WSL:

1. Install the Rust target on Windows:
   ```powershell
   rustup target add thumbv7m-none-eabi
   ```

2. Ensure QEMU (`qemu-system-arm`) is installed inside WSL:
   ```powershell
   wsl -e qemu-system-arm --version
   ```

## Build & Run

`cargo run` uses `scripts/run-qemu.ps1`, which converts the Windows ELF path with `wslpath`, runs `qemu-system-arm` inside WSL with `-icount shift=5` and a 10-second timeout, and returns QEMU's exit code unchanged:

```powershell
cargo run
```

Run the deliberate HardFault test (triggers `udf #0`):
```powershell
cargo run --features test-hardfault
```

Run host unit tests:
```powershell
cargo test --target x86_64-pc-windows-msvc
```
