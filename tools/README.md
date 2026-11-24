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

- Python 3 (standard library only; no pip install).
- A raw collector directory and a dataset directory produced from it.

For reference, a smoke dataset can be produced with:

```sh
rm -rf data/raw/smoke-001 data/dataset/smoke-001 data/dataset/smoke-001-rerun

cargo run --release -p dutch-blitz-bot --bin collect -- \
  --out data/raw/smoke-001 --games 20 --seed 42 --players 4 \
  --policy-mix simple,mid

cargo run --release -p dutch-blitz-ml --bin build-dataset -- \
  -i data/raw/smoke-001 -o data/dataset/smoke-001 \
  --seed 42 --dataset-id smoke-001
```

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
  --seed 42 --dataset-id smoke-001

python3 tools/audit_dataset.py \
  --raw data/raw/smoke-001 \
  --dataset data/dataset/smoke-001 \
  --rerun data/dataset/smoke-001-rerun
```

Run `python3 tools/audit_dataset.py --help` for the argument list.

## What it checks

**Raw collector records**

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
- Total shard lines equal `distinct raw states - excluded - duplicates`.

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
  are informational; review them but they do not fail the audit.
- `FAIL` with exit code `1`: each bullet is a concrete broken invariant. Fix the
  collector/encoder/builder and rebuild the dataset; do not train on it.
- Exit code `2`: bad arguments or unreadable input.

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

## Schema changes

The constants at the top of `tools/audit_dataset.py` mirror
`crates/ml/src/features/schema.rs` and the encoder modules. If feature schema
v2 is introduced, add a v2 profile (or update the constants and the
re-derivation functions) in the same change that introduces the new schema, so
the audit does not silently check the wrong layout.
