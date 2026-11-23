# 06: Build the training dataset and game-level splits

**What to build:** A `build-dataset` binary in `crates/ml` that reads collector output,
validates and encodes it, removes duplicate states, and writes deterministic 70/15/15
train/validation/test dataset shards split by complete game ID.

**Blocked by:** 03: Ingest and validate game snapshots; 05: Encode player, Dutch, and context
features.

**Status:** ready-for-agent

- [ ] The binary accepts raw input files/directories, an output directory, a split seed, and
      an optional dataset id; it writes `train.jsonl`, `val.jsonl`, `test.jsonl`, and
      `manifest.json`.
- [ ] Every raw record is validated and encoded through the ticket 03/05 APIs; invalid
      records are counted, reported by reason, and excluded, never silently repaired.
- [ ] Duplicate observations are removed per `(game_id, state_version)` for the autoencoder
      dataset; a game with no valid states is skipped and counted.
- [ ] Compact shard records contain the game ID, state version, round, card classes, numeric
      values, and binary values needed by the loader; the raw JSON remains the debugging
      source of truth.
- [ ] Splits assign whole games, are disjoint, and produce a deterministic 70/15/15
      allocation with the supplied seed; each partition must be non-empty.
- [ ] The manifest records dataset ID, feature schema version, dimension, normalization,
      split seed, source files, game IDs per split, sample counts, and excluded-record
      counts.
- [ ] Integrity checks fail the build when vector lengths differ, a class index is out of
      range, a value is not finite, a game appears in two splits, or a split is empty.
- [ ] A run over at least 10,000 collected records succeeds, and repeating it with the same
      input and seed produces the same counts and game assignment.
