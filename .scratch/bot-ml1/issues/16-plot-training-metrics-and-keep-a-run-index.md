# 16: Plot training metrics and keep a run index

**What to build:** A dependency-free Python tool that renders per-epoch training
curves for one or more artifact runs and records each run in a tracked index, so
learning progress can be compared over epochs and across experiments after the
gitignored `artifacts/` directory is deleted.

**Blocked by:** 09, 11, 13 (metrics + evaluation + bench report formats).

**Status:** done

- [x] `tools/plot_training.py` accepts one or more `--run DIR[:LABEL]` values and
      an `--out PATH.svg`, using only the Python standard library (no pip).
- [x] The metric flavor is auto-detected from field shape (autoencoder: `train.card`;
      policy: `train.overall`); mixed autoencoder and policy runs may be plotted
      together, and panels that do not apply to a run are skipped.
- [x] Panels: total loss (train/val), card/binary/numeric losses, policy NLL
      (train/val), policy accuracy vs `random_baseline`, and learning rate.
      X axis is the per-epoch index; runs are overlaid with a legend.
- [x] Output SVG is deterministic: no timestamps, ids, or absolute paths, so the
      same inputs produce byte-identical files. `--csv PATH` also writes a tidy
      `run,flavor,epoch,series,value` table.
- [x] `--index docs/bot-ml1/run-index.csv` appends one row per run with date,
      label, run directory, flavor, seed, key config values, best epoch, best
      validation metrics, and final validation metrics read from `config.json`
      or `manifest.json`. The header is created if missing; an identical row is
      not duplicated, and `--force` allows re-appending.
- [x] Malformed or missing `metrics.jsonl` exits non-zero with a message naming
      the file and line; a one-epoch or empty series renders without dividing by
      zero.
- [x] `tools/test_plot_training.py` covers flavor detection, multi-run overlay,
      deterministic bytes, CSV shape, index append/dedupe, single-epoch series,
      and malformed input, using temporary directories.
- [x] `tools/README.md` documents the tool, the commands, and when to run it;
      it is explicitly not part of `scripts/check.sh`.
- [x] Verified against the existing smoke runs under `artifacts/`, and the
      resulting `docs/bot-ml1/run-index.csv` rows are committed.

## Comments

### Implementation

- Added `tools/plot_training.py`: stdlib-only (`argparse`, `csv`, `datetime`,
  `html`, `json`, `math`, `os`, `sys`, `typing`). No matplotlib, no pip, no
  third-party imports. The SVG is hand-written: a white background, one bordered
  panel per metric family, axis lines, fixed tick counts, polylines, and a
  legend. Panel titles are `Total loss (train/val)`, `Card loss`, `Binary loss`,
  `Numeric loss`, `Policy NLL`, `Policy accuracy vs random baseline`, and
  `Learning rate`; the x axis is always the zero-based epoch index.
- Flavor detection reads the first non-blank `metrics.jsonl` record:
  `train.card` → autoencoder, `train.overall` → policy, anything else → a
  `PlotError` naming the file and line. Both flavors can be passed in one
  invocation; each panel draws only runs carrying that series, and a panel with
  no qualifying data is omitted entirely. Autoencoder runs supply the four loss
  families; policy runs supply NLL and accuracy/baseline; both supply LR.
- Runs are sorted by `(label, directory)` before drawing, and colors come from a
  fixed palette indexed by that ordering. Numbers use a `.6g` formatter and
  coordinates are fixed to two decimals, so the SVG has no timestamps, UUIDs,
  ids, or absolute paths and is byte-identical even if `--run` arguments are
  reordered. Solid = train, dashed = validation, dotted/dash-dot = baseline.
- Single-point series are drawn as circles, and degenerate x/y domains are
  expanded before scaling, so one-epoch or empty series cannot divide by zero.
  Missing/non-finite metric values are skipped rather than crashing.
- `--csv` writes a tidy `run,flavor,epoch,series,value` table via `csv.writer`
  with `\n` line endings; `run` is the legend label (default: directory name).
- `--index` derives each row from `config.json`/`manifest.json` with `.get()`-style
  flexible discovery: it falls back from the standalone config to
  `manifest.config`, from `manifest.model`/`manifest.base_encoder` for
  `latent_dim`, and summarizes either flavor's validation block (`total/card/...`
  vs `overall.nll/accuracy/random_baseline`). Missing optional fields yield
  empty cells rather than an exception. The date comes from the manifest's
  `created_at_unix_secs` (UTC), not the wall clock, which keeps dedupe stable.
  It writes the header when needed, skips identical rows, and `--force`
  re-appends them.

### CLI

- Mixed plot + CSV + index:
  `python3 tools/plot_training.py --run artifacts/smoke-001-z16:ae-z16 --run artifacts/policy-smoke-001:policy --out docs/bot-ml1/training-curves.svg --csv /tmp/curves.csv --index docs/bot-ml1/run-index.csv`
- Single run:
  `python3 tools/plot_training.py --run artifacts/smoke-001-z16 --out /tmp/a.svg`
- Tests: `python3 tools/test_plot_training.py` (7 stdlib `unittest` cases over
  temporary directories).
- Not wired into `scripts/check.sh` (needs artifact data on disk), matching the
  `audit_dataset.py` policy.

### Outputs and verification

- Committed `docs/bot-ml1/run-index.csv` with the two smoke runs (one
  autoencoder, one policy) and `docs/bot-ml1/training-curves.svg` (~20 KB,
  stable across re-runs).
- `python3 tools/test_plot_training.py`: 7 tests, all pass.
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and
  `cargo test --workspace`: pass (no Rust changes; sanity checks only).

## Notes

Adopted from the plan-mode discussion on 2026-11-24. Option A only: no feature
schema changes, no value head, no RL. Round-score features are already in
schema v1 (`player_encoder.rs`: `score/target` and `round_score/target`).
Plan: `/Users/john/.opencode/plan/2026-11-24_bot-ml1-training-telemetry-plan.md`.
