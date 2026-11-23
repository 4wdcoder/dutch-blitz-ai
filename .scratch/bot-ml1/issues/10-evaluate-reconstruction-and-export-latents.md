# 10: Evaluate reconstruction, export latents, and persist artifacts

**What to build:** An `evaluate` binary and an artifact loader. Evaluation measures
reconstruction on unseen games by group, exports latent vectors, and produces the
self-contained artifact manifest that `bot-ml1` later loads.

**Blocked by:** 09: Implement the training loop, metrics, and checkpoints.

**Status:** ready-for-agent

- [ ] Evaluation reports total, card, binary, and numeric loss on the test split, plus card
      top-1 accuracy, binary accuracy, and numeric mean absolute error.
- [ ] Metrics are broken down by phase and by early/middle/late round buckets so weak areas
      are visible.
- [ ] Latent export writes CSV rows with game ID, state version, round, phase, and every
      latent dimension; the encoder can run without the decoder.
- [ ] `artifacts/<run>/manifest.json` records architecture and model version, feature schema
      version, input and latent dimensions, group offsets, normalization, training config,
      dataset ID, metrics summary, and creation time.
- [ ] `model.mpk` is written with a Burn recorder; `eval.json` and `latent.csv` are saved in
      the same run directory.
- [ ] `Artifact::load` rejects a schema version, input dimension, latent dimension, segment
      layout, or normalization mismatch with a clear error.
- [ ] A save/load round-trip reproduces identical reconstruction values, and an incompatible
      manifest is rejected in a test.
- [ ] Latent dimensions 8, 16, and 32 can each be trained and compared in a short results
      table; evaluation is reproducible with the recorded seed and dataset.
