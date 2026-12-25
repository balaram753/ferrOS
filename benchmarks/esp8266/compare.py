"""Run the ferrOS and FreeRTOS benchmarks on a NodeMCU and compare them.

usage: python compare.py [PORT]        (default COM14)
Needs esptool. Close other programs that use the port first.
"""
import pathlib
import re
import statistics
import subprocess
import sys
import time

import serial

HERE = pathlib.Path(__file__).resolve().parent
PORT = sys.argv[1] if len(sys.argv) > 1 else "COM14"
RUNS = 3
IMAGES = [
    ("FreeRTOS", "bench-freertos.bin"),
    ("FreeRTOS+checks", "bench-freertos-checks.bin"),
    ("ferrOS before", "bench-ferros-before.bin"),
    ("ferrOS now", "bench-ferros.bin"),
]
LABELS = {
    "yield_switch": "Task switch",
    "sem_uncontended": "Semaphore give + take",
    "mutex_uncontended": "Mutex lock + unlock",
    "queue_uncontended": "Queue send + receive",
    "sem_pingpong": "Semaphore ping-pong",
    "queue_handoff": "Queue to waiting task",
    "event_wake": "Event wakes a task",
    "resume_suspend": "Resume + suspend",
    "mutex_contended_pi": "Contended mutex",
    "isr_to_task": "Interrupt to task",
    "tick_isr": "Tick interrupt",
    "scan_frame": "Scan: one frame",
    "scan_wake": "Scan: wake-up delay",
}


def flash(name):
    cmd = [sys.executable, "-m", "esptool", "--chip", "esp8266", "--port", PORT,
           "write_flash", "0x0", str(HERE / name)]
    done = subprocess.run(cmd, capture_output=True, text=True)
    if done.returncode:
        sys.exit(f"\nFlashing {name} failed:\n{done.stdout[-1500:]}{done.stderr[-1500:]}")


def capture():
    """Open the port, reset the board, and read until the benchmark finishes."""
    with serial.Serial() as port:
        port.port, port.baudrate, port.timeout = PORT, 115200, 0.2
        port.dtr = False
        port.rts = False
        port.open()
        port.rts = True  # hold RST low
        time.sleep(0.1)
        port.reset_input_buffer()
        port.rts = False
        data, end = b"", time.time() + 25
        while time.time() < end:
            data += port.read(4096)
            if b"DONE\n" in data:
                break
    text = data.decode("ascii", "replace")
    return text[text.find("BENCH"):] if "BENCH" in text else text


def parse(text):
    if "DONE" not in text or "BAD_COUNT" in text or "FAULT" in text:
        return None
    rows = {m[1]: int(m[2]) / int(m[3]) for m in re.finditer(r"^R (\w+) (\d+) (\d+)", text, re.M)}
    m = re.search(r"SCAN aps (\d+) dropped (\d+) wake_max (\d+)", text)
    return rows, tuple(map(int, m.groups()))


def main():
    logs, results = [], {}
    for name, file in IMAGES:
        if not (HERE / file).exists():
            print(f"{name}: skipped, {file} not found")
            continue
        print(f"{name}: flashing...", end=" ", flush=True)
        flash(file)
        print("measuring...", end=" ", flush=True)
        good = []
        for run in range(RUNS):
            text = capture()
            logs.append(f"##### {name}, run {run + 1}\n{text}\n")
            parsed = parse(text)
            if parsed:
                good.append(parsed)
        print(f"{len(good)}/{RUNS} runs OK")
        if good:
            rows = {k: statistics.median(g[0][k] for g in good) for k in good[0][0]}
            results[name] = (rows, good[0][1][0], max(g[1][1] for g in good), max(g[1][2] for g in good))

    out = []
    if results:
        names = list(results)
        out.append("CPU cycles per operation on the ESP8266 (lower is better)\n")
        out.append(f"{'':24}" + "".join(f"{n:>17}" for n in names))
        for key, label in LABELS.items():
            out.append(f"{label:24}" + "".join(f"{results[n][0][key]:17.0f}" for n in names))
        out.append("")
        out.append(f"{'Scan: worst wake-up':24}" + "".join(f"{results[n][3]:17d}" for n in names))
        out.append(f"{'Scan: networks found':24}" + "".join(f"{results[n][1]:17d}" for n in names))
        out.append(f"{'Scan: frames dropped':24}" + "".join(f"{results[n][2]:17d}" for n in names))
        out.append("\nThe scan uses generated frames, not the radio.")
    table = "\n".join(out)
    print("\n" + table)
    log = HERE / "results.txt"
    log.write_text(table + "\n\n" + "\n".join(logs), encoding="utf-8")
    print(f"\nSaved to {log}")


if __name__ == "__main__":
    main()
