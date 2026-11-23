# 07: Add the compact dataset loader and batcher

**What to build:** A Burn-independent loader and batcher for the compact dataset shards. It
expands card classes and feature vectors into dense batch buffers and yields the targets the
autoencoder and policy trainer need.

**Blocked by:** 06: Build the training dataset and game-level splits.

**Status:** ready-for-agent

- [ ] A typed `Sample` deserializes shard records and can expand to the dense schema vector
      without recomputing game logic.
- [ ] `Batcher` accepts a split, batch size, and seed, reshuffles once per epoch, and yields
      fixed-layout batches.
- [ ] A batch exposes dense inputs, 160 card-location target indices, numeric targets, and
      binary targets, with dimensions derived from `FeatureSchema`.
- [ ] The last partial batch is preserved, and every sample appears exactly once per epoch.
- [ ] Deterministic shuffling: same seed and epoch produce the same order; different epochs
      reshuffle.
- [ ] A test verifies that batched dense rows equal `EncodedState::to_dense()` for the same
      sample and that no sample is dropped or duplicated.
- [ ] Loader code has no Burn dependency and works for train, validation, and test splits.
