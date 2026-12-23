#!/usr/bin/env python3
"""Draw chart-light.svg and chart-dark.svg from results.txt. Standard library only.

    python3 benchmarks/chart.py
"""
from pathlib import Path

HERE = Path(__file__).resolve().parent
PANELS = [
    ("Shorter operations", 400, 100, [
        ("yield_switch", "Task switch"),
        ("sem_uncontended", "Semaphore give + take"),
        ("mutex_uncontended", "Mutex lock + unlock"),
        ("queue_uncontended", "Queue send + receive"),
        ("isr_to_task", "Interrupt to task"),
        ("tick_isr", "Tick interrupt"),
    ]),
    ("Longer operations", 2000, 500, [
        ("resume_suspend", "Resume + suspend"),
        ("event_wake", "Event flag wakes a task"),
        ("sem_pingpong", "Semaphore ping-pong"),
        ("queue_handoff", "Queue to a waiting task"),
        ("mutex_contended_pi", "Mutex with a waiting task"),
    ]),
]
SERIES = ["FreeRTOS", "FreeRTOS + checks", "ferrOS"]
THEMES = {
    "light": dict(bg="#ffffff", ink="#191919", muted="#666666", grid="#e4e4e4", axis="#b5b5b5",
                  fill=["#f47230", "#00b894", "#257de0"]),
    "dark": dict(bg="#0d1117", ink="#efefef", muted="#9c9c9c", grid="#262c36", axis="#4a515c",
                 fill=["#e76624", "#00a888", "#338ced"]),
}
W, LEFT, RIGHT = 860, 210, 50
BAR, GAP, AIR = 11, 2, 17
FONT = "-apple-system,'Segoe UI',Helvetica,Arial,sans-serif"


def load():
    rows = {}
    for line in (HERE / "results.txt").read_text().splitlines():
        p = line.split()
        if len(p) == 4 and all(x.isdigit() for x in p[1:]):
            rows[p[0]] = [int(x) for x in p[1:]]
    return rows


def draw(rows, t):
    out, plot = [], W - LEFT - RIGHT

    def text(x, y, s, size=13, fill=t["ink"], anchor="start", weight=400):
        out.append(f'<text x="{x:g}" y="{y:g}" font-size="{size}" fill="{fill}" '
                   f'text-anchor="{anchor}" font-weight="{weight}">{s}</text>')

    text(24, 36, "ferrOS and FreeRTOS: instructions per kernel operation", 18, weight=600)
    text(24, 58, "Lower is better. Measured in QEMU, not on real hardware.", 13, t["muted"])
    x = 24
    for name, fill in zip(SERIES, t["fill"]):
        out.append(f'<rect x="{x}" y="76" width="12" height="12" rx="3" fill="{fill}"/>')
        text(x + 18, 86.5, name, 13)
        x += 44 + 6.6 * len(name)

    y, group = 124, 3 * BAR + 2 * GAP
    for title, top, step, ops in PANELS:
        text(24, y, title, 14, weight=600)
        y += 14
        h = len(ops) * (group + AIR)
        for v in range(0, top + 1, step):
            gx = LEFT + plot * v / top
            out.append(f'<line x1="{gx:g}" x2="{gx:g}" y1="{y}" y2="{y + h}" '
                       f'stroke="{t["axis"] if v == 0 else t["grid"]}"/>')
            text(gx, y + h + 17, f"{v:,}", 12, t["muted"], "middle")
        for i, (key, label) in enumerate(ops):
            by = y + AIR / 2 + i * (group + AIR)
            text(LEFT - 12, by + group / 2 + 4.5, label, 13, anchor="end")
            for j, v in enumerate(rows[key]):
                yy, w = by + j * (BAR + GAP), plot * v / top
                r = min(4, w)
                out.append(f'<path d="M{LEFT} {yy:g}h{w - r:.1f}a{r:g} {r:g} 0 0 1 {r:g} {r:g}'
                           f'v{BAR - 2 * r:g}a{r:g} {r:g} 0 0 1 -{r:g} {r:g}h-{w - r:.1f}z" '
                           f'fill="{t["fill"][j]}"/>')
            text(LEFT + plot * rows[key][2] / top + 7, by + 2 * (BAR + GAP) + BAR - 1,
                 f"{rows[key][2]:,}", 12, weight=600)
        y += h + 58
    height = y - 26
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {height}" width="{W}" '
            f'height="{height}" font-family="{FONT}" role="img">\n<title>ferrOS and FreeRTOS: '
            f'instructions per kernel operation in QEMU</title>\n'
            f'<rect width="{W}" height="{height}" rx="8" fill="{t["bg"]}"/>\n' + "\n".join(out) + "\n</svg>\n")


if __name__ == "__main__":
    data = load()
    for name, theme in THEMES.items():
        (HERE / f"chart-{name}.svg").write_text(draw(data, theme), encoding="utf-8", newline="\n")
