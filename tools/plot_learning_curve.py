#!/usr/bin/env python3
"""Plot cumulative learning curves from a record_learning_curve.py ledger.

Panels (x-axis = cumulative training games for every panel except the last,
which is cumulative wall time):

- bench sole-win rate (Gate 1 vs simple, Gate 2 vs mid, calibration control)
- bench average-score differential (ML minus opponent average)
- policy validation NLL and accuracy (with random baseline)
- autoencoder held-out test total loss
- cumulative wall-clock seconds (compute cost of reaching each point)

Standard library only; output is a deterministic SVG.
"""

import argparse
import csv
import html
import sys
from pathlib import Path

WIDTH, HEIGHT = 980, 1500
LEFT, RIGHT, TOP, BOTTOM = 70, 950, 60, 130
PANEL_H = 210
PANEL_GAP = 45

SERIES = {
    "gate1": "#1f77b4",
    "gate2": "#d62728",
    "calibration": "#7f7f7f",
    "nll": "#9467bd",
    "accuracy": "#2ca02c",
    "baseline": "#aaaaaa",
    "ae": "#ff7f0e",
    "wall": "#005f73",
}


def esc(text) -> str:
    return html.escape(str(text), quote=True)


class Panel:
    def __init__(self, title, y_label, y_min=None, y_max=None):
        self.title, self.y_label = title, y_label
        self.y_min, self.y_max = y_min, y_max
        self.series = {}  # name -> (color, [(x, y, tip), ...], dashed)

    def add(self, name, color, points, dashed=False):
        self.series[name] = (color, points, dashed)


def render_panel(panel: Panel, top: int, x_min: float, x_max: float) -> str:
    ys = [y for _, pts, _ in panel.series.values() for _, y, _ in pts]
    if not ys:
        return ""
    lo = panel.y_min if panel.y_min is not None else min(ys)
    hi = panel.y_max if panel.y_max is not None else max(ys)
    if hi == lo:
        hi = lo + 1.0
    pad = (hi - lo) * 0.12
    if panel.y_min is None:
        lo -= pad
    if panel.y_max is None:
        hi += pad

    def X(x):
        return LEFT + (x - x_min) / (x_max - x_min) * (RIGHT - LEFT)

    def Y(y):
        return top + PANEL_H - (y - lo) / (hi - lo) * PANEL_H

    out = [f'<text x="{LEFT}" y="{top - 12}" font-size="15" font-weight="bold">'
           f'{esc(panel.title)}</text>']
    for frac in (0.0, 0.5, 1.0):
        yv = lo + frac * (hi - lo)
        y = Y(yv)
        out.append(f'<line x1="{LEFT}" y1="{y:.1f}" x2="{RIGHT}" y2="{y:.1f}" '
                   f'stroke="#dddddd"/>')
        out.append(f'<text x="{LEFT - 8}" y="{y + 4:.1f}" font-size="11" '
                   f'text-anchor="end">{yv:.3g}</text>')
    for name, (color, points, dashed) in panel.series.items():
        pts = " ".join(f"{X(x):.1f},{Y(y):.1f}" for x, y, _ in points)
        dash = ' stroke-dasharray="5 4"' if dashed else ""
        out.append(f'<polyline points="{pts}" fill="none" stroke="{color}" '
                   f'stroke-width="2.5"{dash}/>')
        for x, y, tip in points:
            out.append(f'<circle cx="{X(x):.1f}" cy="{Y(y):.1f}" r="4" '
                       f'fill="{color}"><title>{esc(tip)}</title></circle>')
        # legend entry (first point's height reused as row offset)
        idx = list(panel.series).index(name)
        out.append(f'<line x1="{RIGHT - 230}" y1="{top + 6 + idx * 16}" '
                   f'x2="{RIGHT - 206}" y2="{top + 6 + idx * 16}" '
                   f'stroke="{color}" stroke-width="2.5"{dash}/>')
        out.append(f'<text x="{RIGHT - 200}" y="{top + 10 + idx * 16}" '
                   f'font-size="11">{esc(name)}</text>')
    out.append(f'<text x="{LEFT}" y="{top + PANEL_H + 18}" font-size="11">'
               f'{esc(panel.y_label)}</text>')
    return "\n".join(out)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--csv", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()

    try:
        with args.csv.open(newline="") as fh:
            rows = list(csv.DictReader(fh))
    except OSError as err:
        print(f"error: cannot read {args.csv}: {err}", file=sys.stderr)
        return 2
    if not rows:
        print(f"error: no data rows in {args.csv}", file=sys.stderr)
        return 2
    rows.sort(key=lambda r: int(r["cumulative_games"]))

    def f(row, key):
        return float(row[key])

    games = [int(r["cumulative_games"]) for r in rows]
    x_min, x_max = 0, max(games) * 1.05

    def pts(key, fmt="{:.4g}"):
        return [(g, f(r, key),
                 f"{g} games iter {r['iteration']}: {fmt.format(f(r, key))} "
                 f"(bench base {r['bench_base_seed']})")
                for g, r in zip(games, rows)]

    win = Panel("Bench sole-win rate (100 vs simple / 200 vs mid)", "win rate")
    win.add("gate1 vs simple (needs ≥0.50)", SERIES["gate1"], pts("gate1_win_rate"))
    win.add("gate2 vs mid (needs >0.25)", SERIES["gate2"], pts("gate2_win_rate"))
    win.add("calibration mid control", SERIES["calibration"],
            pts("gate1_cal_win_rate"), dashed=True)

    diff = Panel("Bench score differential (ML avg − opponent avg)", "points")
    diff.add("gate1", SERIES["gate1"],
             [(g, f(r, "gate1_avg_ml") - f(r, "gate1_avg_opp"),
               f"{g} games: {f(r, 'gate1_avg_ml') - f(r, 'gate1_avg_opp'):.2f}") for g, r in zip(games, rows)])
    diff.add("gate2", SERIES["gate2"],
             [(g, f(r, "gate2_avg_ml") - f(r, "gate2_avg_opp"),
               f"{g} games: {f(r, 'gate2_avg_ml') - f(r, 'gate2_avg_opp'):.2f}") for g, r in zip(games, rows)])

    nll = Panel("Policy validation NLL (lower is better)", "NLL")
    nll.add("val NLL", SERIES["nll"], pts("policy_val_nll", "{:.4f}"))

    acc = Panel("Policy validation accuracy", "accuracy")
    acc.add("accuracy", SERIES["accuracy"], pts("policy_val_accuracy", "{:.4f}"))
    acc.add("random baseline", SERIES["baseline"],
            pts("policy_random_baseline", "{:.4f}"), dashed=True)

    ae = Panel("Autoencoder test total loss (lower is better)", "test total loss")
    ae.add("test total", SERIES["ae"], pts("ae_test_total", "{:.4f}"))

    wall = Panel("Cumulative wall time to reach this iteration", "seconds")
    wall.add("cumulative seconds", SERIES["wall"], pts("wall_seconds", "{:.0f}"))

    panels = [win, diff, nll, acc, ae, wall]
    body = ['<rect width="100%" height="100%" fill="white"/>',
            f'<text x="{LEFT}" y="32" font-size="19" font-weight="bold">'
            f'bot-ml1 learning curve — cumulative training games</text>',
            f'<text x="{LEFT}" y="50" font-size="11">'
            f'{len(rows)} iteration(s); hover points for values; '
            f'x-axis = cumulative games (last panel: seconds)</text>']
    top = TOP
    for panel in panels:
        body.append(render_panel(panel, top, x_min, x_max))
        top += PANEL_H + PANEL_GAP
    body.append(f'<text x="{LEFT}" y="{top - 15}" font-size="11">'
                f'x = cumulative games {games[0]}..{games[-1]}; '
                f'bench base seed shown in point tooltips</text>')

    svg = (f'<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" '
           f'height="{HEIGHT}" font-family="sans-serif">\n'
           + "\n".join(body) + "\n</svg>\n")
    args.out.write_text(svg)
    print(f"wrote {args.out} ({len(rows)} iterations)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
