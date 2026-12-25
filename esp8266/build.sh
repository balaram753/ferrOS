#!/usr/bin/env bash
# Build an example for the ESP8266 and make a file the boot ROM can load.
# usage: esp8266/build.sh [example]     (default: esp8266_demo)
# Set FEATURES=esp8266-160mhz to run at 160 MHz.
set -euo pipefail
cd "$(dirname "$0")/.."
example="${1:-esp8266_demo}"
target_dir="${CARGO_TARGET_DIR:-target}"

CARGO_ENCODED_RUSTFLAGS=$'-Clink-arg=-Tesp8266/link.ld\x1f-Clink-arg=-nostdlib\x1f-Clink-arg=-nostartfiles\x1f-Clink-arg=-Wl,--gc-sections' \
cargo +nightly build --release --example "$example" --features "esp8266,${FEATURES:-}" \
    --target esp8266/xtensa-lx106-none-elf.json -Zjson-target-spec \
    -Zbuild-std=core -Zbuild-std-features=compiler-builtins-mem

elf="$target_dir/xtensa-lx106-none-elf/release/examples/$example"
esptool --chip esp8266 elf2image --flash_mode dio --flash_freq 40m --flash_size 4MB \
    -o "$target_dir/$example-" "$elf"
echo "Flash with: python -m esptool --port PORT write_flash 0x0 $target_dir/$example-0x00000.bin"
