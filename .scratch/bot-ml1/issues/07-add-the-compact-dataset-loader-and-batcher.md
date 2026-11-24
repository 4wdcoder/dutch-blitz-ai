# 07: Add the compact dataset loader and batcher

**What to build:** A Burn-independent loader and batcher for the compact dataset shards. It
expands card classes and feature vectors into dense batch buffers and yields the targets the
autoencoder and policy trainer need.

**Blocked by:** 06: Build the training dataset and game-level splits.

**Status:** done

- [x] A typed `Sample` deserializes shard records and can expand to the dense schema vector
      without recomputing game logic.
- [x] `Batcher` accepts a split, batch size, and seed, reshuffles once per epoch, and yields
      fixed-layout batches.
- [x] A batch exposes dense inputs, 160 card-location target indices, numeric targets, and
      binary targets, with dimensions derived from `FeatureSchema`.
- [x] The last partial batch is preserved, and every sample appears exactly once per epoch.
- [x] Deterministic shuffling: same seed and epoch produce the same order; different epochs
      reshuffle.
- [x] A test verifies that batched dense rows equal `EncodedState::to_dense()` for the same
      sample and that no sample is dropped or duplicated.
- [x] Loader code has no Burn dependency and works for train, validation, and test splits.

## Comments

### Implementation notes

- Implemented `crates/ml/src/dataset/loader.rs` as a Burn-free module (no `burn` import). Public
  API: `Sample`, `Split` (+ aliases `DatasetSplit`, constants `Train`/`Val`/`Test`/`ALL`,
  `as_str`/`file_name`/`from_name`), `Batch`, `Batcher`, `BatchIter`, `Epochs`, `Shards`,
  `load_shard`/`load_shards`/`load_split`, and dimension helpers `INPUT_DIM`/`CARD_DIM`/
  `input_dim()`/`card_target_len()`/`numeric_target_len()`/`binary_target_len()`.
- **Alias reconciliation:** moved the canonical compact record struct into `loader::Sample`
  (serde `Deserialize`/`Serialize`, fields unchanged: `game_id`, `state_version`, `round`,
  `card_classes`, `numeric`, `binary`) and repointed `store::CompactRecord` plus the ticket-06
  aliases (`DatasetRecord`, `DatasetSample`, `TrainingSample`, `ShardRecord`) at it. Removed
  store's duplicate `Sample` alias. `dataset::Sample`, `dataset::CompactRecord`, and
  `crate::Sample` are now all exactly `loader::Sample`, so ticket-06 code/tests are unchanged.
  The dense expansion logic (`to_dense`) now has a single home in the loader.
- `Sample::to_dense()` reconstructs the 3745-dim vector with no game logic: card one-hots in
  slots `[0, CARD_DIM)`, then numeric/binary interleaved into the remaining slots using
  `features::state_encoder::noncard_is_binary()`. Verified equal to `EncodedState::to_dense()`.
- `Batcher::new(samples, split, batch_size, seed)` accepts `Vec<Sample>`, `&[Sample]`, or
  `&Vec<Sample>`; also `for_split`, `from_shards`/`from_split_vectors`, and `from_dir`/`load`
  (reads `train.jsonl`/`val.jsonl`/`test.jsonl`). The per-epoch permutation is a pure function
  of `(seed, epoch)` via `StdRng::seed_from_u64(seed ^ epoch * golden_ratio)`, so
  `epoch_order(n)`/`epoch(n)`/`batches(n)` are reproducible and successive epochs reshuffle.
  An `AtomicU64` cursor backs `iter()`/`next_epoch()`/`reset()`; `epochs()` is an infinite
  iterator for training loops (pair with `.take(n)`). Zero batch size is rejected.
- `Batch` exposes row-major `dense_inputs` `[B, input_dim()]`, `card_targets` `[B, 160]`,
  `numeric_targets` `[B, numeric_target_len()]`, `binary_targets` `[B, binary_target_len()]`,
  plus `indices`, `samples`, `batch_size`, `input_dim`, row accessors, and short aliases
  (`inputs`, `dense`, `cards`, `card_indices`, `numeric`, `binary`). Dimensions come from
  `FeatureSchema::v1()` and the existing encoder constants — no literal 3745 in logic.
  The final partial batch is yielded with its own row count; each sample appears once/epoch.
- Tests: 10 unit tests in `loader.rs` and 4 new integration tests in `crates/ml/tests/loader.rs`
  cover dense equality with `EncodedState::to_dense()`, no dropped/duplicated samples, partial
  batch, determinism/reshuffle, `epochs()`/`reset()`/`next_epoch()`, type-identity of all
  aliases, and train/val/test shard loading.
- Verification: `cargo fmt --all --check`, `cargo clippy -p dutch-blitz-ml --all-targets --
  -D warnings`, and `cargo test -p dutch-blitz-ml` all pass (37 tests + doc tests). Simulator
  untouched; Cargo.toml untouched (Burn remains only where other modules use it).
- `graphify update .` was run; it reported a pre-existing refusal about a stale semantic node
  (`docs_agents_issue_tracker_spec_md`) and left `graphify-out/` unchanged.

### Example usage

```rust
use dutch_blitz_ml::dataset::loader::{load_shards, Batch, Batcher, Split};

let shards = load_shards(std::path::Path::new("data/dataset"))?;
let batcher = Batcher::from_shards(&shards, Split::Train, 128, 42);

for batches in batcher.epochs().take(50) {
    for batch: Batch in batches {
        // batch.dense_inputs.len() == batch.batch_size * batch.input_dim
        // batch.card_targets.len() == batch.batch_size * 160
        let _ = (batch.dense(), batch.cards(), batch.numeric(), batch.binary());
    }
}

// Stateless one-off epochs / stateful cursor
let first = batcher.epoch(0).next().unwrap();
batcher.reset();
let again: Vec<_> = batcher.next_epoch().flat_map(|b| b.indices).collect();
assert_eq!(again, batcher.epoch_order(0));
```

### Rusty-reviewer cleanups

- `input_dim()` now returns the `INPUT_DIM` constant (derived from
  `FeatureSchema::V1_INPUT_DIM`) instead of building a `FeatureSchema::v1()` on
  every sample; other schema-derived helpers are unchanged.
- `Batcher::batches()` builds rows directly from `epoch_order().chunks(batch_size)`;
  the `expect("batch index is within num_batches")` is gone.
- `Batch::new` now forces every row to exactly `card_target_len()`,
  `numeric_target_len()`, and `binary_target_len()` values (surplus ignored,
  missing zero-filled, with debug length assertions), and `load_shard` validates
  every record via `Sample::validate()` so a malformed shard fails with
  `InvalidData` before it can affect the fixed layout. `Sample::to_dense()`
  is unchanged.
- Added doc comments to the three public `Shards` fields.
- Removed `From<&str>`/`From<String>` for `Split` (which silently mapped unknown
  names to `Train`). Unknown names are now explicit errors via `from_name` /
  `FromStr` / the new `TryFrom` impls.
- Added unit tests for malformed-shard rejection, fixed target widths on short
  in-memory samples, and unknown split names. Re-ran fmt/clippy/tests: all pass
  (40 tests + doc tests).

