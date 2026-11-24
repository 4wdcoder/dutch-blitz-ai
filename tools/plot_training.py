#!/usr/bin/env python3
"""Render per-epoch training curves for bot-ml1 artifact runs.

Purpose
-------
Training writes one JSON object per epoch to ``<run>/metrics.jsonl``, but there is
no built-in way to see the curve or compare runs after the gitignored
``artifacts/`` directory is deleted. This tool reads those JSONL files directly,
draws a multi-panel SVG with one panel per metric family, writes a tidy CSV of
the same values, and optionally appends a durable row per run to a tracked run
index.

It uses only the Python standard library. In particular, it does **not** need
matplotlib (which is not installed in this repo), and it does not install or
import anything from pip. The SVG is written by hand: axes, polylines, ticks,
and a legend. No timestamps, UUIDs, or absolute paths are embedded, so the same
inputs always produce byte-identical output.

Flavors
-------
The metric flavor is detected from the shape of the first record:

- autoencoder: ``train.card`` is present (plus ``binary``/``numeric``/``total``)
- policy:      ``train.overall`` is present (plus ``by_action_type``)

Both flavors may be passed in one invocation. Each panel is drawn only for the
runs that have the corresponding series; panels with no data are omitted.

Usage
-----
    python3 tools/plot_training.py \
        --run artifacts/smoke-001-z16:ae-z16 \
        --run artifacts/policy-smoke-001:policy \
        --out docs/bot-ml1/training-curves.svg \
        --csv /tmp/curves.csv \
        --index docs/bot-ml1/run-index.csv

See ``tools/README.md`` for the full procedure. Like the dataset audit tool this
is deliberately not wired into ``scripts/check.sh`` because it needs run data on
disk; its unit tests live in ``tools/test_plot_training.py``.

Exit status
-----------
    0   SVG (and optional CSV/index) written
    2   bad arguments, unreadable input, malformed JSONL, or unknown flavor
"""

from __future__ import annotations

import argparse
import csv
import datetime
import html
import json
import math
import os
import sys
from typing import Any, Dict, List, Optional, Sequence, Tuple

# Artifact filenames (mirrors crates/ml/src/train/{runner,policy}.rs).
METRICS_FILE = "metrics.jsonl"
CONFIG_FILE = "config.json"
MANIFEST_FILE = "manifest.json"

AUTOENCODER = "autoencoder"
POLICY = "policy"

CSV_HEADER = ["run", "flavor", "epoch", "series", "value"]
INDEX_HEADER = [
    "date",
    "label",
    "run_dir",
    "flavor",
    "seed",
    "key_config",
    "best_epoch",
    "best_val",
    "last_val",
]

# A fixed palette; the color is chosen by a run's position in the sorted list,
# never by a hash or an id, so output stays stable.
COLORS = (
    "#1f77b4",
    "#ff7f0e",
    "#2ca02c",
    "#d62728",
    "#9467bd",
    "#8c564b",
    "#e377c2",
    "#7f7f7f",
    "#17becf",
    "#bcbd22",
)

DASH = {"solid": "", "dash": "6 4", "dot": "2 3", "dashdot": "6 3 2 3"}


class PlotError(Exception):
    """An input problem that should be reported to the user with exit code 2."""


class SeriesSpec:
    """One plottable value: a name, a path into a metric record, and a style."""

    __slots__ = ("name", "path", "style")

    def __init__(self, name: str, path: Tuple[str, ...], style: str) -> None:
        self.name = name
        self.path = path
        self.style = style


SERIES_BY_NAME: Dict[str, SeriesSpec] = {
    # Autoencoder loss family.
    "total_train": SeriesSpec("total_train", ("train", "total"), "solid"),
    "total_val": SeriesSpec("total_val", ("val", "total"), "dash"),
    "card_train": SeriesSpec("card_train", ("train", "card"), "solid"),
    "card_val": SeriesSpec("card_val", ("val", "card"), "dash"),
    "binary_train": SeriesSpec("binary_train", ("train", "binary"), "solid"),
    "binary_val": SeriesSpec("binary_val", ("val", "binary"), "dash"),
    "numeric_train": SeriesSpec("numeric_train", ("train", "numeric"), "solid"),
    "numeric_val": SeriesSpec("numeric_val", ("val", "numeric"), "dash"),
    # Policy listwise metrics.
    "nll_train": SeriesSpec("nll_train", ("train", "overall", "nll"), "solid"),
    "nll_val": SeriesSpec("nll_val", ("val", "overall", "nll"), "dash"),
    "acc_train": SeriesSpec("acc_train", ("train", "overall", "accuracy"), "solid"),
    "acc_val": SeriesSpec("acc_val", ("val", "overall", "accuracy"), "dash"),
    "baseline_train": SeriesSpec(
        "baseline_train", ("train", "overall", "random_baseline"), "dot"
    ),
    "baseline_val": SeriesSpec(
        "baseline_val", ("val", "overall", "random_baseline"), "dashdot"
    ),
    # Shared.
    "lr": SeriesSpec("lr", ("learning_rate",), "solid"),
}

FLAVOR_SERIES: Dict[str, Tuple[str, ...]] = {
    AUTOENCODER: (
        "total_train",
        "total_val",
        "card_train",
        "card_val",
        "binary_train",
        "binary_val",
        "numeric_train",
        "numeric_val",
        "lr",
    ),
    POLICY: (
        "nll_train",
        "nll_val",
        "acc_train",
        "acc_val",
        "baseline_train",
        "baseline_val",
        "lr",
    ),
}


class Panel:
    """A chart panel: title, allowed flavors, and the series it contains."""

    __slots__ = ("title", "flavors", "series_names")

    def __init__(
        self,
        title: str,
        flavors: Optional[Tuple[str, ...]],
        series_names: Tuple[str, ...],
    ) -> None:
        self.title = title
        self.flavors = flavors  # None means every flavor.
        self.series_names = series_names


PANELS: Tuple[Panel, ...] = (
    Panel("Total loss (train/val)", (AUTOENCODER,), ("total_train", "total_val")),
    Panel("Card loss", (AUTOENCODER,), ("card_train", "card_val")),
    Panel("Binary loss", (AUTOENCODER,), ("binary_train", "binary_val")),
    Panel("Numeric loss", (AUTOENCODER,), ("numeric_train", "numeric_val")),
    Panel("Policy NLL", (POLICY,), ("nll_train", "nll_val")),
    Panel(
        "Policy accuracy vs random baseline",
        (POLICY,),
        ("acc_train", "acc_val", "baseline_train", "baseline_val"),
    ),
    Panel("Learning rate", None, ("lr",)),
)


# ---------------------------------------------------------------------------
# Small helpers.
# ---------------------------------------------------------------------------


def fmt(value: Any) -> str:
    """Compact, platform-stable number formatting for CSV and axis labels."""
    if isinstance(value, bool) or value is None:
        return ""
    try:
        number = float(value)
    except (TypeError, ValueError):
        return ""
    if not math.isfinite(number):
        return ""
    return format(number, ".6g")


def numeric(value: Any) -> Optional[float]:
    """Return a finite float, or None for missing/non-numeric values."""
    if isinstance(value, bool) or value is None:
        return None
    try:
        number = float(value)
    except (TypeError, ValueError):
        return None
    return number if math.isfinite(number) else None


def get_path(record: Dict[str, Any], path: Tuple[str, ...]) -> Any:
    """Walk a nested dict, returning None if any step is missing or not a dict."""
    current: Any = record
    for key in path:
        if not isinstance(current, dict) or key not in current:
            return None
        current = current[key]
    return current


def load_json_file(path: str) -> Dict[str, Any]:
    """Read a JSON object; treat missing or unreadable optional files as empty."""
    try:
        with open(path, encoding="utf-8") as handle:
            value = json.load(handle)
    except (OSError, ValueError):
        return {}
    return value if isinstance(value, dict) else {}


def first_value(mapping: Any, keys: Sequence[str]) -> Any:
    """First non-None value among ``keys`` in ``mapping`` (flexible discovery)."""
    if not isinstance(mapping, dict):
        return None
    for key in keys:
        if key in mapping and mapping[key] is not None:
            return mapping[key]
    return None


def run_key(run: "Run") -> Tuple[str, str]:
    return (run.label, run.directory)


# ---------------------------------------------------------------------------
# Run loading and flavor detection.
# ---------------------------------------------------------------------------


class Run:
    """One artifact run: its label, flavor, and extracted series points."""

    def __init__(self, directory: str, label: str) -> None:
        self.directory = directory
        self.label = label
        self.flavor: str = ""
        self.values: Dict[str, List[Tuple[float, float]]] = {}

    def epochs(self) -> List[float]:
        seen = {epoch for points in self.values.values() for epoch, _ in points}
        return sorted(seen)


def detect_flavor(record: Dict[str, Any], path: str, lineno: int) -> str:
    """Classify a metric record by the shape of its ``train`` object."""
    train = record.get("train")
    if isinstance(train, dict):
        if "card" in train:
            return AUTOENCODER
        if "overall" in train:
            return POLICY
    raise PlotError(
        f"{path}:{lineno}: unknown metric shape; expected train.card "
        "(autoencoder) or train.overall (policy)"
    )


def load_run(run: Run) -> None:
    """Read metrics.jsonl into per-series (epoch, value) points."""
    path = os.path.join(run.directory, METRICS_FILE)
    records: List[Tuple[int, Dict[str, Any]]] = []
    try:
        with open(path, encoding="utf-8") as handle:
            for lineno, line in enumerate(handle, 1):
                if not line.strip():
                    continue
                try:
                    parsed = json.loads(line)
                except json.JSONDecodeError as error:
                    raise PlotError(
                        f"{path}:{lineno}: malformed JSON: {error.msg}"
                    ) from error
                if not isinstance(parsed, dict):
                    raise PlotError(f"{path}:{lineno}: expected a JSON object")
                records.append((lineno, parsed))
    except OSError as error:
        raise PlotError(
            f"{path}:1: cannot read {METRICS_FILE} "
            f"({error.strerror or 'missing or unreadable'})"
        ) from error

    if not records:
        raise PlotError(f"{path}:1: {METRICS_FILE} has no metric records")

    first_lineno, first_record = records[0]
    run.flavor = detect_flavor(first_record, path, first_lineno)

    values: Dict[str, List[Tuple[float, float]]] = {
        name: [] for name in FLAVOR_SERIES[run.flavor]
    }
    for index, (_lineno, record) in enumerate(records):
        epoch = numeric(record.get("epoch"))
        if epoch is None:
            epoch = float(index)
        for name in FLAVOR_SERIES[run.flavor]:
            value = numeric(get_path(record, SERIES_BY_NAME[name].path))
            if value is not None:
                values[name].append((epoch, value))
    for points in values.values():
        points.sort(key=lambda pair: pair[0])
    run.values = values


def parse_run_spec(spec: str) -> Tuple[str, str]:
    """Split ``DIR[:LABEL]``; the default label is the directory's basename."""
    directory, separator, label = spec.partition(":")
    if not directory:
        raise PlotError(f"empty --run specification: {spec!r}")
    if not separator or not label:
        label = os.path.basename(os.path.normpath(directory)) or directory
    return directory, label


# ---------------------------------------------------------------------------
# SVG generation.
# ---------------------------------------------------------------------------


def svg_text(
    x: float,
    y: float,
    text: str,
    size: int = 11,
    fill: str = "#222222",
    anchor: str = "start",
    weight: Optional[str] = None,
) -> str:
    bold = f' font-weight="{weight}"' if weight else ""
    return (
        f'<text x="{x:.2f}" y="{y:.2f}" font-family="monospace" '
        f'font-size="{size}" fill="{fill}" text-anchor="{anchor}"{bold}>'
        f"{html.escape(text)}</text>"
    )


def svg_line(
    x1: float,
    y1: float,
    x2: float,
    y2: float,
    stroke: str = "#999999",
    width: float = 1.0,
) -> str:
    return (
        f'<line x1="{x1:.2f}" y1="{y1:.2f}" x2="{x2:.2f}" y2="{y2:.2f}" '
        f'stroke="{stroke}" stroke-width="{width}"/>'
    )


def axis_ticks(low: float, high: float, count: int = 4) -> List[float]:
    return [low + (high - low) * step / count for step in range(count + 1)]


def build_svg(runs: Sequence[Run]) -> str:
    """Render all applicable panels plus a legend as a single deterministic SVG."""
    ordered = sorted(runs, key=run_key)
    colors = {run_key(run): COLORS[index % len(COLORS)] for index, run in enumerate(ordered)}

    active: List[Tuple[Panel, List[Tuple[Run, SeriesSpec, List[Tuple[float, float]]]]]] = []
    for panel in PANELS:
        series_data: List[Tuple[Run, SeriesSpec, List[Tuple[float, float]]]] = []
        for run in ordered:
            if panel.flavors is not None and run.flavor not in panel.flavors:
                continue
            for name in panel.series_names:
                points = run.values.get(name, [])
                if points:
                    series_data.append((run, SERIES_BY_NAME[name], points))
        if series_data:
            active.append((panel, series_data))

    cols = 2
    panel_w, panel_h, gap = 390, 230, 14
    margin, header_h = 22, 52
    rows = max(1, math.ceil(len(active) / cols))
    legend_h = 70 + len(ordered) * 16
    width = margin * 2 + cols * panel_w + (cols - 1) * gap
    height = header_h + rows * (panel_h + gap) + legend_h

    out: List[str] = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" '
        f'height="{height}" viewBox="0 0 {width} {height}">',
        f'<rect x="0" y="0" width="{width}" height="{height}" fill="#ffffff"/>',
        svg_text(margin, 28, "Training curves", 18, weight="bold"),
        svg_text(
            margin,
            44,
            f"{len(ordered)} run(s); x-axis = epoch index",
            11,
            "#666666",
        ),
    ]

    for index, (panel, series_data) in enumerate(active):
        col, row = index % cols, index // cols
        px = margin + col * (panel_w + gap)
        py = header_h + row * (panel_h + gap)
        out.append(
            f'<rect x="{px}" y="{py}" width="{panel_w}" height="{panel_h}" '
            'rx="4" fill="#fafafa" stroke="#cccccc"/>'
        )
        out.append(svg_text(px + 10, py + 18, panel.title, 12, weight="bold"))

        left, right = px + 46, px + panel_w - 12
        top, bottom = py + 30, py + panel_h - 30

        xs = [epoch for _run, _spec, points in series_data for epoch, _ in points]
        ys = [value for _run, _spec, points in series_data for _, value in points]
        xmin, xmax = min(xs), max(xs)
        if xmax <= xmin:
            xmax = xmin + 1.0
        else:
            pad = (xmax - xmin) * 0.04
            xmin, xmax = xmin - pad, xmax + pad
        ymin, ymax = min(ys), max(ys)
        if ymax <= ymin:
            pad = abs(ymin) * 0.1 if ymin else 1.0
            ymin, ymax = ymin - pad, ymax + pad
        else:
            pad = (ymax - ymin) * 0.06
            ymin, ymax = ymin - pad, ymax + pad

        def to_x(epoch: float) -> float:
            return left + (epoch - xmin) / (xmax - xmin) * (right - left)

        def to_y(value: float) -> float:
            return bottom - (value - ymin) / (ymax - ymin) * (bottom - top)

        out.append(svg_line(left, bottom, right, bottom))
        out.append(svg_line(left, top, left, bottom))

        for tick in axis_ticks(xmin, xmax):
            tick_x = to_x(tick)
            out.append(svg_line(tick_x, bottom, tick_x, bottom + 3))
            out.append(
                svg_text(tick_x, bottom + 14, fmt(tick), 9, "#666666", anchor="middle")
            )
        for tick in axis_ticks(ymin, ymax):
            tick_y = to_y(tick)
            out.append(svg_line(left - 3, tick_y, left, tick_y))
            out.append(
                svg_text(left - 5, tick_y + 3, fmt(tick), 9, "#666666", anchor="end")
            )

        for run, spec, points in series_data:
            color = colors[run_key(run)]
            dash = DASH[spec.style]
            coords = [f"{to_x(epoch):.2f},{to_y(value):.2f}" for epoch, value in points]
            if len(coords) == 1:
                center_x, center_y = coords[0].split(",")
                out.append(
                    f'<circle cx="{center_x}" cy="{center_y}" r="2.6" fill="{color}"/>'
                )
            else:
                dash_attr = f' stroke-dasharray="{dash}"' if dash else ""
                out.append(
                    f'<polyline points="{" ".join(coords)}" fill="none" '
                    f'stroke="{color}" stroke-width="1.7"{dash_attr}/>'
                )

    legend_y = header_h + rows * (panel_h + gap)
    out.append(svg_text(margin, legend_y + 16, "Legend", 12, weight="bold"))
    out.append(
        svg_text(
            margin,
            legend_y + 32,
            "solid = train, dashed = validation, dotted = random baseline",
            10,
            "#666666",
        )
    )
    for index, run in enumerate(ordered):
        line_y = legend_y + 50 + index * 16
        out.append(svg_line(margin, line_y - 3, margin + 22, line_y - 3, colors[run_key(run)], 2))
        out.append(svg_text(margin + 28, line_y, run.label, 11))

    out.append("</svg>")
    return "\n".join(out) + "\n"


# ---------------------------------------------------------------------------
# Tidy CSV and run index.
# ---------------------------------------------------------------------------


def write_csv(runs: Sequence[Run], path: str) -> None:
    """Write one row per (run, epoch, series) observation."""
    with open(path, "w", encoding="utf-8", newline="\n") as handle:
        writer = csv.writer(handle, lineterminator="\n")
        writer.writerow(CSV_HEADER)
        for run in sorted(runs, key=run_key):
            by_epoch: Dict[float, Dict[str, float]] = {}
            for name in FLAVOR_SERIES[run.flavor]:
                for epoch, value in run.values[name]:
                    by_epoch.setdefault(epoch, {})[name] = value
            for epoch in sorted(by_epoch):
                for name in FLAVOR_SERIES[run.flavor]:
                    if name in by_epoch[epoch]:
                        writer.writerow(
                            [
                                run.label,
                                run.flavor,
                                fmt(epoch),
                                name,
                                fmt(by_epoch[epoch][name]),
                            ]
                        )


def config_value(value: Any) -> str:
    """Render one config value for the index (stable, comma-free where possible)."""
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (list, tuple)):
        return "[" + ",".join(fmt(item) for item in value) + "]"
    number = numeric(value)
    if number is not None:
        return fmt(number)
    return str(value).replace("\r", " ").replace("\n", " ")


CONFIG_KEYS = (
    "epochs",
    "batch_size",
    "learning_rate",
    "latent_dim",
    "head_hidden",
    "freeze_encoder",
)


def describe_validation(metrics: Any) -> str:
    """Summarize a validation block from either flavor without assuming a shape."""
    if not isinstance(metrics, dict):
        return ""
    overall = metrics.get("overall")
    if isinstance(overall, dict):
        return ";".join(
            f"{key}={fmt(overall[key])}"
            for key in ("nll", "accuracy", "random_baseline")
            if numeric(overall.get(key)) is not None
        )
    return ";".join(
        f"{key}={fmt(metrics[key])}"
        for key in ("total", "card", "binary", "numeric")
        if numeric(metrics.get(key)) is not None
    )


def index_row(run: Run) -> List[str]:
    """Derive one run-index row from config.json/manifest.json (never crash)."""
    manifest = load_json_file(os.path.join(run.directory, MANIFEST_FILE))
    config = load_json_file(os.path.join(run.directory, CONFIG_FILE))
    resolved_config = config if config else first_value(manifest, ("config",))

    date = ""
    created = numeric(first_value(manifest, ("created_at_unix_secs",)))
    if created is not None:
        try:
            date = datetime.datetime.fromtimestamp(
                created, datetime.timezone.utc
            ).strftime("%Y-%m-%d")
        except (OverflowError, OSError, ValueError):
            date = ""

    seed = first_value(resolved_config, ("seed",))
    if seed is None:
        seed = first_value(first_value(manifest, ("config",)), ("seed",))

    key_config = []
    for key in CONFIG_KEYS:
        value = first_value(resolved_config, (key,))
        if value is None and key == "latent_dim":
            value = first_value(first_value(manifest, ("model",)), ("latent_dim",))
        if value is None and key == "latent_dim":
            value = first_value(first_value(manifest, ("base_encoder",)), ("latent_dim",))
        if value is not None:
            key_config.append(f"{key}={config_value(value)}")

    best_epoch = first_value(manifest, ("best_epoch",))
    return [
        date,
        run.label,
        run.directory,
        run.flavor,
        "" if seed is None else str(seed),
        ";".join(key_config),
        "" if best_epoch is None else str(best_epoch),
        describe_validation(first_value(manifest, ("best_validation",))),
        describe_validation(first_value(manifest, ("last_validation",))),
    ]


def append_index(path: str, rows: Sequence[Sequence[str]], force: bool) -> None:
    """Append rows, creating the header and skipping identical duplicates."""
    existing: List[List[str]] = []
    if os.path.exists(path) and os.path.getsize(path):
        with open(path, encoding="utf-8", newline="") as handle:
            existing = [row for row in csv.reader(handle) if row]
    if existing and existing[0] == INDEX_HEADER:
        existing = existing[1:]

    seen = {tuple(row) for row in existing}
    additions: List[List[str]] = []
    for row in rows:
        row = list(row)
        key = tuple(row)
        if key in seen and not force:
            continue
        additions.append(row)
        seen.add(key)

    final = [INDEX_HEADER] + existing + additions
    with open(path, "w", encoding="utf-8", newline="\n") as handle:
        writer = csv.writer(handle, lineterminator="\n")
        writer.writerows(final)


def write_text(path: str, text: str) -> None:
    with open(path, "w", encoding="utf-8", newline="\n") as handle:
        handle.write(text)


# ---------------------------------------------------------------------------
# CLI.
# ---------------------------------------------------------------------------


def main(argv: Optional[List[str]] = None) -> int:
    parser = argparse.ArgumentParser(
        description="Plot bot-ml1 training curves and maintain a run index (stdlib only).",
        epilog="See tools/README.md for the full procedure.",
    )
    parser.add_argument(
        "--run",
        action="append",
        required=True,
        metavar="DIR[:LABEL]",
        help="artifact run directory, optionally with a legend label (repeatable)",
    )
    parser.add_argument("--out", required=True, metavar="PATH.svg", help="SVG output path")
    parser.add_argument("--csv", dest="csv_path", metavar="PATH", help="also write a tidy CSV")
    parser.add_argument("--index", metavar="PATH", help="append one row per run to this CSV")
    parser.add_argument(
        "--force",
        action="store_true",
        help="allow appending rows that already exist in the index",
    )
    args = parser.parse_args(argv)

    try:
        runs: List[Run] = []
        for spec in args.run:
            directory, label = parse_run_spec(spec)
            run = Run(directory, label)
            load_run(run)
            runs.append(run)

        write_text(args.out, build_svg(runs))
        if args.csv_path:
            write_csv(runs, args.csv_path)
        if args.index:
            append_index(
                args.index,
                [index_row(run) for run in sorted(runs, key=run_key)],
                args.force,
            )
    except (PlotError, OSError) as error:
        print(f"plot_training: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
