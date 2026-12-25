#!/usr/bin/env bash
# Build the FreeRTOS side. usage: build.sh OUTDIR [extra gcc flags]
set -euo pipefail
: "${FREERTOS_SRC:?set FREERTOS_SRC to a FreeRTOS-Kernel V11.3.3 tree}"
here="$(cd "$(dirname "$0")" && pwd)/freertos"; out="$1"; shift; mkdir -p "$out"
fr() {
  local name="$1"; shift
  xtensa-lx106-elf-gcc -O2 -flto -g -ffreestanding -fno-builtin-memcpy -fno-builtin-memset -fno-tree-loop-distribute-patterns \
    -mtext-section-literals -ffunction-sections -fdata-sections -Wl,--gc-sections -nostdlib -T "$here/link.ld" "$@" \
    -I"$here" -I"$here/libc" -I"$FREERTOS_SRC/include" "$here/start.S" "$here/port.c" "$here/bench.c" \
    "$FREERTOS_SRC"/{tasks,queue,list,event_groups,timers}.c -lgcc -o "$out/$name.elf"
}
fr FreeRTOS "$@"
fr FreeRTOS+checks -DCHECKED "$@"
