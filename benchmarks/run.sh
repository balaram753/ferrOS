#!/bin/bash
# Benchmark ferros against FreeRTOS in QEMU. Run inside WSL:
#   sudo apt install gcc-arm-none-eabi libnewlib-arm-none-eabi qemu-system-arm python3
#   FREERTOS_SRC=/path/to/FreeRTOS-Kernel bash run.sh
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
FERROS=${FERROS:-$(cd "$HERE/.." && pwd)}
if [ -z "${FREERTOS_SRC:-}" ]; then
  echo "error: FREERTOS_SRC must be set to your FreeRTOS-Kernel source directory" >&2
  exit 1
fi
SRC="$FREERTOS_SRC"
if [ ! -d "$SRC" ]; then
  echo "error: FREERTOS_SRC directory does not exist: $SRC" >&2
  exit 1
fi
CARGO=${CARGO:-cargo.exe}
OUT=${OUT:-$HERE/out}; mkdir -p "$OUT"

fr() { # name, main file, flags...
  local n=$1 m=$2; shift 2
  arm-none-eabi-gcc -mcpu=cortex-m3 -mthumb -g -ffunction-sections -fdata-sections -Wl,--gc-sections \
    -nostartfiles -specs=nano.specs -T "$HERE/freertos/link.ld" "$@" -I"$HERE/freertos" -I"$SRC/include" \
    -I"$SRC/portable/GCC/ARM_CM3" "$HERE/freertos/$m" "$SRC"/{tasks,queue,list,event_groups,timers}.c \
    "$SRC/portable/GCC/ARM_CM3/port.c" -o "$OUT/$n.elf"
}
fe() { # name (built with the release profile in Cargo.toml)
  (cd "$FERROS" && $CARGO build --release --example bench)
  cp "$FERROS/target/thumbv7m-none-eabi/release/examples/bench" "$OUT/$1.elf"
}
run() {
  timeout 60 qemu-system-arm -M lm3s6965evb -cpu cortex-m3 -nographic \
    -semihosting-config enable=on,target=native -icount shift=5,sleep=off -kernel "$OUT/$1.elf" 2>/dev/null
}
fr FreeRTOS bench.c -O2 -flto
fr FreeRTOS+checks bench.c -O2 -flto -DCHECKED
fr pi pi.c -Os -DINCLUDE_uxTaskPriorityGet=1
fe ferros
V="FreeRTOS FreeRTOS+checks ferros"
for v in $V; do run "$v" > "$OUT/$v.txt"; grep -q '^DONE' "$OUT/$v.txt" || { echo "FAILED: $v"; cat "$OUT/$v.txt"; exit 1; }; done
python3 - "$OUT" $V <<'PY'
import re, sys
out, names = sys.argv[1], sys.argv[2:]
txt = {n: open(f"{out}/{n}.txt").read() for n in names}
assert not any("BAD_COUNT" in t for t in txt.values()), "work count mismatch"
# One 12.5 MHz timer cycle = 80 ns; -icount shift=5 = 32 ns per instruction -> 2.5 instructions.
d = {n: {m[1]: int(m[2]) * 2.5 / int(m[3]) for m in re.finditer(r"^R (\w+) (\d+) (\d+)", t, re.M)} for n, t in txt.items()}
print("Instructions executed per operation (lower is better)")
print(f"{'':20}" + "".join(f"{n:>20}" for n in names))
for r in d["FreeRTOS"]:
    print(f"{r:20}" + "".join(f"{d[n][r]:20.0f}" if r in d[n] else f"{'-':>20}" for n in names))
PY
echo; echo "Program size in bytes"; (cd "$OUT" && arm-none-eabi-size $(for v in $V; do echo $v.elf; done))
echo; echo "FreeRTOS priority inheritance check"; run pi
