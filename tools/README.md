# Dataset audit tool

`audit_dataset.py` verifies that raw `collect` output and the dataset produced by
`build-dataset` agree with each other and with feature schema v1. It is an
**independent, data-driven check**: instead of trusting the Rust encoders, it
re-derives every feature vector from the raw public game views in Python and
compares the result with the stored compact records.

Use it to answer the question *"can I trust this dataset before I train on it?"*

## When to run it

- After collecting data and building a dataset, before starting autoencoder
  training (M4).
- Whenever `collect`, validation, the feature encoders, the schema, or the
  dataset builder changes.
- When a training run produces suspicious results, to rule out bad input data.

It is intentionally not part of `./scripts/check.sh`, because it needs collected
data on disk. Run the Rust checks separately:

```sh
./scripts/check.sh
```

## Prerequisites

- Python 3 (standard library only; no pip install). **Accepted risk
  (ticket 18 round 1):** auditing `.jsonl.zst` raw runs requires CPython
  3.14+ *and* the optional stdlib `compression.zstd` module (some builds omit
  it). If `.zst` files are present but the module is unavailable, the audit
  preflights and exits 2 with one clear message instead of cascading per-file
  failures. Plain `.jsonl` runs audit on any Python 3.
- A raw collector directory and a dataset directory produced from it.

For reference, a smoke dataset can be produced with:

```sh
# DESTROYS THE ARCHIVAL LAYER — `data/raw/` is never edited; archive first
# (convention: data/raw/_archive/<id>-<desc>-<date>, `_` = no tool reads it):
#   mkdir -p data/raw/_archive && cp -R data/raw/smoke-001 \
#     data/raw/_archive/smoke-001-$(date +%Y%m%d)
rm -rf data/raw/smoke-001 data/dataset/smoke-001 data/dataset/smoke-001-rerun

cargo run --release -p dutch-blitz-bot --bin collect -- \
  --out data/raw/smoke-001 --games 20 --seed 428 --players 4 \
  --policy-mix simple,mid

cargo run --release -p dutch-blitz-ml --bin build-dataset -- \
  -i data/raw/smoke-001 -o data/dataset/smoke-001 \
  --seed 428 --dataset-id smoke-001
```

Note that this re-collects a *fresh* corpus (new UUIDs); it does not reproduce the
tracked `data/raw/smoke-001/SHA256SUMS` pin or the current dataset (20 distinct
seed-428 games, 25,618 records). The seed-42 damage described below is historical
and superseded.

Use four players for the smoke run: the v1 schema encodes only the first three
post piles per player, so two-player games silently drop their fourth and fifth
post piles.

## Usage

```sh
python3 tools/audit_dataset.py \
  --raw data/raw/smoke-001 \
  --dataset data/dataset/smoke-001
```

To also verify that rebuilding from the same raw input with the same seed gives
the same result:

```sh
cargo run --release -p dutch-blitz-ml --bin build-dataset -- \
  -i data/raw/smoke-001 -o data/dataset/smoke-001-rerun \
  --seed 428 --dataset-id smoke-001

python3 tools/audit_dataset.py \
  --raw data/raw/smoke-001 \
  --dataset data/dataset/smoke-001 \
  --rerun data/dataset/smoke-001-rerun
```

`--known-damage <check-id>` (repeatable) declares a check whose failure is
**deliberate and accepted** — it is reported as a `note:` line and does not
fail the run, so the tool can exit 0 on a corpus with known damage while every
other invariant is still enforced. Naming an id that does not fail is an error
(exit 2), so a typo cannot silently disable a real check. It is a generic
mechanism and is **not** expected for the current seed-428 smoke-001 corpus —
the plain audit above should `PASS`. Available ids include:

- `raw.manifest.records` — collector manifest record count vs the files on
  disk (the historical seed-42 smoke-001 damage marker, see below).
- `raw.manifest.games` — collector manifest game count vs the files on disk.

Run `python3 tools/audit_dataset.py --help` for the argument list.

## What it checks

**Raw collector records**

- Raw files may be v0 or v1 record format (ticket 19): the audit decodes v1
  files first (header seat map consumed, `[seat, color, number]` card tuples
  and seat references restored to UUID card objects, omitted
  `observation_after` backfilled from the next same-game+round transition),
  so every check below — including the manifest `game_summaries`
  cross-check against the decoded terminal record — runs on identical
  decoded records for both formats.
- Every game file contains exactly one `game_end` record, as its last line, with
  `finished: true`, winners/blitzer present in the scores, and a score that
  reached `target_score`.
- Record counts in the collector manifest match the files on disk.
- `step` increments by one, rounds and state versions never regress, and every
  transition is observed in `in_progress` phase.
- Accepted actions advance `state_version` by one; rejected actions do not.
- Each `(game_id, state_version)` always carries the same public view.
- Notes (not failures) for high rejection rates or chosen actions missing from
  the candidate list.

**Dataset structure and accounting**

- Manifest schema version `ml-feature-schema-v1`, input dimension `3745`, and
  the expected normalization values.
- No excluded records and no skipped games; sample counts in the nested and
  flat manifest fields match the actual shard line counts.
- Train/val/test game IDs are non-empty, disjoint, and exactly cover the games
  found in the raw directory.
- Record vectors are `160` card classes and `225` non-card values; classes are
  in `0..21`, numeric values are finite, binary values are exactly `0.0`/`1.0`.
- No duplicate `(game_id, state_version)` keys within or across shards; every
  dataset state exists in the raw records.
- Total shard lines equal `distinct raw states - excluded states`. Duplicates
  are already collapsed by `distinct`; records excluded as `invalid_json` were
  never indexed and are not subtracted.

**Independent feature re-derivation**

- Re-encodes the 160 card-location classes from each raw `observation_before`
  using the documented formula (`seat * 40 + color * 10 + (number - 1)`), with
  per-seat slot classes 1–5 and central Dutch class 21.
- Re-encodes all 225 player, central Dutch, and context values, including group
  offsets, presence masks, color one-hots, and normalization.
- Compares both against every compact record, with a small tolerance for Rust
  `f32` to JSON to Python `f64` rounding.

**Determinism** (`--rerun` only)

- Compares split assignments, sample counts, seed, schema metadata, and the
  bytes of all three shards between two builds.

## Interpreting the result

- `PASS` with exit code `0`: the pipeline and schema v1 encodings agree. Notes
  are informational; review them but they do not fail the audit. Failures
  declared with `--known-damage` appear here as `known damage (expected)`
  notes.
- `FAIL` with exit code `1`: each bullet is a concrete broken invariant. Fix the
  collector/encoder/builder and rebuild the dataset; do not train on it.
  Bullets with a `(check id: ...)` suffix tell you the id to pass to
  `--known-damage` if — and only if — the failure is a deliberate one.
- Exit code `2`: bad arguments, unreadable input, or a `--known-damage` id that
  did not match any failing check.

A deliberately corrupted record should fail the audit. For example, setting a
card class to `99` produces both a range failure and a re-derivation mismatch.

## Expected non-failures

These are by design and should not be treated as audit bugs:

- `duplicate_records > 0`: the collector records rejected action attempts and
  the builder dedupes by `(game_id, state_version)`. They collapse into one
  sample. The accounting equation above still balances.
- Numeric features outside `[0, 1]`: score ratios (`score / target_score`,
  `round_score / target_score`) are not clamped. Only counts and progress
  values are clamped.
- Fresh collector runs produce different game/player UUIDs even with the same
  seed. Determinism must be checked by rebuilding from the **same raw input**.
- The default dataset id is `dataset-<seed>`, not a content hash. Pass
  `--dataset-id` to avoid collisions.

## Historical corpus damage (superseded seed-42 smoke-001)

The previous seed-42 smoke-001 corpus had known damage:
`data/raw/smoke-001/42-0.jsonl` was overwritten on 2026-11-24 with a copy of
`42-19.jsonl`, losing one game (1,356 transitions) and leaving 19 distinct
games. Its collector manifest still recorded the original collection
(`records: 25324`, 20 distinct games), so the audit's *"raw manifest
records ... but found ..."* check (`raw.manifest.records`) failed for that
corpus **on purpose** — that failure was the damage marker, declared with
`--known-damage raw.manifest.records` to get a clean `PASS`/exit 0 while
everything else was still enforced. The previous 20-game dataset is preserved
under `data/dataset/_archive/smoke-001-20games-20261212/`.

That corpus is **superseded**: by explicit user decision after the accepted
demo, smoke-001 was replaced with the current seed-428 baseline (20 distinct
games, 25,618 records; dataset split seed 428, duplicates 0). No
`--known-damage` declaration is expected for the current corpus — the plain
audit should `PASS`/exit 0. The corpus bytes themselves are pinned by the
tracked `data/raw/smoke-001/SHA256SUMS` (verified by
`cargo test -p dutch-blitz-ml --test rebuild_smoke`), so any edit to raw shows
up as a checksum failure. Re-collecting the run invalidates the pin —
regenerate `SHA256SUMS` per its header.

## Schema changes

The constants at the top of `tools/audit_dataset.py` mirror
`crates/ml/src/features/schema.rs` and the encoder modules. If feature schema
v2 is introduced, add a v2 profile (or update the constants and the
re-derivation functions) in the same change that introduces the new schema, so
the audit does not silently check the wrong layout.

# Training curves

`plot_training.py` renders per-epoch training curves for one or more artifact
runs and keeps a tracked index of runs. Training writes telemetry to the
gitignored `artifacts/<run>/metrics.jsonl`; the SVG and the committed index are
what survive an `artifacts/` cleanup.

The tool is **standard library only** — matplotlib is not installed and this
repo's Python tooling is deliberately pip-free. The SVG (axes, polylines, ticks,
legend) is emitted directly, so any browser or GitHub can render it. It also
writes a tidy CSV for gnuplot/Excel.

Like the dataset audit tool, it is intentionally **not part of `./scripts/check.sh`**:
it needs run data on disk. Run the Rust checks separately, and run its own tests
with `python3 tools/test_plot_training.py`.

## When to run it

- After a training run finishes, to see whether loss/NLL actually went down.
- When comparing runs (latent widths, seeds, policies) before deleting
  `artifacts/`, so the result is recorded in the tracked index.
- Whenever metrics, manifests, or config fields change, to confirm the tool
  still reads them (its tests cover both flavors).

## Usage

Autoencoder and policy runs can be overlaid in one image. The flavor is detected
from the metric shape (`train.card` vs `train.overall`), and panels that do not
apply to a run are skipped. The part after `:` is the legend label; without it
the directory name is used.

```sh
python3 tools/plot_training.py \
  --run artifacts/smoke-001-z16:ae-z16 \
  --run artifacts/policy-smoke-001:policy \
  --out docs/bot-ml1/training-curves.svg \
  --csv /tmp/curves.csv \
  --index docs/bot-ml1/run-index.csv
```

One run, no CSV or index:

```sh
python3 tools/plot_training.py --run artifacts/smoke-001-z16 --out /tmp/curves.svg
```

Re-running with the same inputs is byte-identical:

```sh
python3 tools/plot_training.py --run artifacts/smoke-001-z16 --out /tmp/a.svg
python3 tools/plot_training.py --run artifacts/smoke-001-z16 --out /tmp/b.svg
cmp /tmp/a.svg /tmp/b.svg
```

`--run DIR[:LABEL]` is repeatable. `--out PATH.svg` is required. Optional
`--csv PATH` writes `run,flavor,epoch,series,value` rows. Optional
`--index PATH` appends one row per run (date, label, run directory, flavor,
seed, key config values, best epoch, best and final validation metrics) — it
creates the header if needed and skips identical rows; `--force` re-appends them.

## Panels and determinism

Panels: total loss (train/val), card/binary/numeric losses (autoencoder), policy
NLL (train/val), policy accuracy against `random_baseline`, and learning rate.
The x axis is the zero-based epoch index. Solid lines are train, dashed are
validation, dotted/dash-dot are the random baseline; the legend lists run labels.
For a panel-by-panel explanation of what each curve measures, its units, positive and
negative trends, and a plain-language reading, see the
[graph interpretation guide](../docs/ml.md#7-graph-interpretation-guide).

The SVG contains no timestamps, UUIDs, or absolute paths, and runs are ordered
by label, so identical inputs always produce byte-identical files. An empty or
single-epoch series is rendered safely (no divide-by-zero), and malformed or
missing `metrics.jsonl` exits non-zero with the file name and line number.

Run `python3 tools/plot_training.py --help` for the argument list and
`python3 tools/test_plot_training.py` for the seven unit tests (they use
temporary directories and need no artifacts).
