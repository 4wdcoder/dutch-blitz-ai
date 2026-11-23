# 06: Build the training dataset and game-level splits

**What to build:** A `build-dataset` binary in `crates/ml` that reads collector output,
validates and encodes it, removes duplicate states, and writes deterministic 70/15/15
train/validation/test dataset shards split by complete game ID.

**Blocked by:** 03: Ingest and validate game snapshots; 05: Encode player, Dutch, and context
features.

**Status:** done

- [x] The binary accepts raw input files/directories, an output directory, a split seed, and
      an optional dataset id; it writes `train.jsonl`, `val.jsonl`, `test.jsonl`, and
      `manifest.json`.
- [x] Every raw record is validated and encoded through the ticket 03/05 APIs; invalid
      records are counted, reported by reason, and excluded, never silently repaired.
- [x] Duplicate observations are removed per `(game_id, state_version)` for the autoencoder
      dataset; a game with no valid states is skipped and counted.
- [x] Compact shard records contain the game ID, state version, round, card classes, numeric
      values, and binary values needed by the loader; the raw JSON remains the debugging
      source of truth.
- [x] Splits assign whole games, are disjoint, and produce a deterministic 70/15/15
      allocation with the supplied seed; each partition must be non-empty.
- [x] The manifest records dataset ID, feature schema version, dimension, normalization,
      split seed, source files, game IDs per split, sample counts, and excluded-record
      counts.
- [x] Integrity checks fail the build when vector lengths differ, a class index is out of
      range, a value is not finite, a game appears in two splits, or a split is empty.
- [x] A run over at least 10,000 collected records succeeds, and repeating it with the same
      input and seed produces the same counts and game assignment.

## Comments

### Implementation notes

- Added `crates/ml/src/bin/build-dataset.rs` plus `dataset::{builder,split,integrity,store}` modules.
- `build_dataset(BuildDatasetConfig)` reads collector JSONL (files/directories), validates each
  transition's `observation_before` via `features::validation::validate`, encodes via
  `StateEncoder::encode`, dedupes by `(game_id, state_version)`, splits whole games with a
  seeded shuffle, and writes compact `train.jsonl`/`val.jsonl`/`test.jsonl` + `manifest.json`.
- Compact record type `CompactRecord` (aliases `Sample`, `DatasetRecord`, ...) has fields
  `game_id`, `state_version`, `round`, `card_classes`, `numeric`, `binary`.
- `GameSplit`/`split_game_ids` provide deterministic 70/15/15 allocation with non-empty
  partitions; `IntegrityError`/`check_*` helpers validate records and splits.
- Manifest includes dataset id, schema version, dimension, normalization, split seed, source
  files, game ids per split, sample counts, excluded-record counts by reason, skipped games,
  and duplicate count.
- Verified on 10,801 collected records (65 games): build succeeds; repeated runs with the same
  seed produce identical counts and game assignment.
- Burn-free: only serde/std/rand/clap/thiserror used in new code.
## Review notes

- Rusty-reviewer must-fixes applied: `&Path` in test helper; non-vacuous `check_dataset` assertion;
  real build determinism test comparing reports and manifest game IDs across two runs.
- Cleanup: removed dead `TOTAL_DIM` line, unused `DuplicateKey` variant, leftover comments,
  `unreachable!()` and needless clones in the builder match.
