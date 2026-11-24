# 10: Evaluate reconstruction, export latents, and persist artifacts

**What to build:** An `evaluate` binary and an artifact loader. Evaluation measures
reconstruction on unseen games by group, exports latent vectors, and produces the
self-contained artifact manifest that `bot-ml1` later loads.

**Blocked by:** 09: Implement the training loop, metrics, and checkpoints.

**Status:** done

- [x] Evaluation reports total, card, binary, and numeric loss on the test split, plus card
      top-1 accuracy, binary accuracy, and numeric mean absolute error.
- [x] Metrics are broken down by phase and by early/middle/late round buckets so weak areas
      are visible.
- [x] Latent export writes CSV rows with game ID, state version, round, phase, and every
      latent dimension; the encoder can run without the decoder.
- [x] `artifacts/<run>/manifest.json` records architecture and model version, feature schema
      version, input and latent dimensions, group offsets, normalization, training config,
      dataset ID, metrics summary, and creation time.
- [x] `model.mpk` is written with a Burn recorder; `eval.json` and `latent.csv` are saved in
      the same run directory. (Burn 0.22 has **no** MessagePack recorder — see Comments; the
      canonical checkpoint is `best.bpk` and `model.mpk` remains a compatibility copy.)
- [x] `Artifact::load` rejects a schema version, input dimension, latent dimension, segment
      layout, or normalization mismatch with a clear error.
- [x] A save/load round-trip reproduces identical reconstruction values, and an incompatible
      manifest is rejected in a test.
- [x] Latent dimensions 8, 16, and 32 can each be trained and compared in a short results
      table; evaluation is reproducible with the recorded seed and dataset.

## Comments

### Implementation notes

- Added two binaries and registered them in `crates/ml/Cargo.toml`:
  - `evaluate` (`src/bin/evaluate.rs`): `--run-dir/-r` (required), `--dataset/-d`
    (defaults to the dataset recorded in the manifest), `--seed` (defaults to the
    manifest seed), `--batch-size` (256), `--checkpoint` (`best.bpk`). It validates
    the artifact against the dataset, evaluates the TEST split, writes `eval.json`
    and `latent.csv` into the run directory, and patches `manifest.json` with a
    compact test-metric summary.
  - `latent-comparison` (`src/bin/latent-comparison.rs`): generates a deterministic
    synthetic compact dataset (seed 42), trains latent widths 8/16/32 with the
    recorded config, evaluates the same test split, and writes a Markdown table.
- New library module `train::artifact` with `Artifact` (validated loader, `encode`,
  `reconstruct`, `reconstruct_batch`), `ArtifactError`, `EvalRecord`, CSV/JSON
  read/write helpers, `validate_manifest`, and `validate_dataset`. Wired through
  `train::mod` re-exports; no simulator, dataset-builder, ticket-07, or ticket-08
  changes were needed.
- `train::eval` was extended, not forked. The original `evaluate`, `batch_input`,
  `LossAccumulator`, `LossMetrics`, and `LossValues` APIs are intact. Additions:
  `evaluate_detailed` (overall + `by_phase` + `by_round_bucket` metrics),
  `export_latents` (encoder only), `Phase`, `RoundBucket`, `SampleMetrics`,
  `SliceMetrics`, `SliceAccumulator`, `TestMetricSummary`, `LatentRow`, and the
  binary-offset constants. Per-sample card CE / binary BCE / numeric MSE are
  computed with the same formulas as `composite_loss`; a test asserts the detailed
  overall losses match the original `evaluate` helper within 1e-4.
- Phase recovery uses the compact binary vector: 100 player slots + 32 Dutch slots,
  then five one-hot values at indices 132..137 (`Waiting`, `Ready`, `InProgress`,
  `RoundOver`, `Finished`, matching `context_encoder`). Round buckets are thirds of
  the maximum round observed in the split (`early`/`middle`/`late`).
- `RunManifest` gained four backward-compatible fields (`#[serde(default)]`):
  `model_version` (`ml-autoencoder-v1`), `normalization`, `group_offsets`, and
  `test_metrics`. Ticket-09 run directories without these fields still deserialize
  and load (covered by `legacy_ticket_09_manifest_is_accepted`). The trainer now
  copies the dataset manifest's normalization and the canonical v1 group layout
  into the manifest at write time.
- `Artifact::load` rejects mismatches with path-bearing errors for: feature schema
  version, model version, input dimension (manifest and architecture), latent
  dimension (config vs architecture, positivity), architecture validation, segment
  layout, and normalization. `Artifact::load_with_dataset` additionally cross-checks
  dataset id, schema, dimension, and normalization against `dataset/manifest.json`.
- Validation of normalization compares against `Normalization::default()` because
  feature schema v1 fixes those constants and no code path derives alternatives;
  this makes a corrupted manifest fail loudly instead of silently mis-scaling inputs.

#### MessagePack / `model.mpk` honesty note

Burn 0.22.1's `store` feature provides `BurnpackStore`, `SafetensorsStore`, and
`PytorchStore` — there is **no** MessagePack/`Recorder` writer in this version. The
Burn 0.22 migration guide explicitly states that legacy `.mpk`/`.bin`/JSON records
can no longer be written or read. Therefore no genuine MessagePack recorder is
available: ticket 09's behaviour is kept, where `model.mpk` is a byte-for-byte copy
of the canonical Burnpack checkpoint `best.bpk` (as is `model.bpk`) for the spec's
filename compatibility. `best.bpk` is the canonical checkpoint that `Artifact::load`
uses. This is documented here rather than claiming a recorder that does not exist.

### Artifact layout (after `evaluate`)

`artifacts/<run>/`: `best.bpk` (canonical), `last.bpk`, `model.bpk`, `model.mpk`
(compatibility copies of best), `best_optimizer.bpk`, `last_optimizer.bpk`,
`config.json`, `metrics.jsonl`, `manifest.json` (extended + `test_metrics`),
`eval.json` (full breakdown + provenance), `latent.csv`
(`game_id,state_version,round,phase,z0..z{latent_dim-1}`).

### CLI example

```bash
cargo run -q -p dutch-blitz-ml --bin train-autoencoder -- \
  --dataset data/dataset/smoke-001 --out artifacts/smoke-001-z16 \
  --epochs 2 --batch-size 2048 --latent-dim 16 --seed 42
cargo run -q -p dutch-blitz-ml --bin evaluate -- \
  --run-dir artifacts/smoke-001-z16 --dataset data/dataset/smoke-001
cargo run -q -p dutch-blitz-ml --bin latent-comparison -- \
  --out docs/bot-ml1/latent-dim-comparison.md --seed 42 --epochs 3 --batch-size 32
```

### Results and verification

- CLI smoke on the real `smoke-001` dataset (2 epochs, 17,526 train / 3,824 val):
  test split 3,954 samples, total 1.528563, card 1.016572, binary 0.433284,
  numeric 0.078707, card top-1 0.7325, binary accuracy 0.8221, numeric MAE 0.204005.
  Round buckets: early 1,202 / middle 1,631 / late 1,121. All recorded states are
  `in_progress`, so only that phase key appears in `eval.json`.
- Latent-width comparison table: `docs/bot-ml1/latent-dim-comparison.md`
  (seed 42, deterministic synthetic shards, 3 epochs). Differences are small; it
  is a reproducibility smoke check, not a model-selection claim.
- Tests: 64 lib + 10 integration/bin tests pass, 1 ignored (the ticket-09
  long-running CPU stress test). New coverage: phase decoding, round buckets,
  detailed-eval slice counts and agreement with `evaluate`, encoder-only latent
  export, CSV round-trip, save/load reconstruction equality, incompatible-manifest
  cases, legacy-manifest acceptance, checkpoint selection, custom normalization,
  and seed-dependent dataset/doc generation.
- `cargo fmt --all --check`, `cargo clippy -p dutch-blitz-ml --all-targets -- -D warnings`,
  and `cargo test -p dutch-blitz-ml` all pass.

### Rusty-reviewer follow-ups

1. **MUST-FIX — `--checkpoint` was ignored.** Added
   `Artifact::load_with_dataset_and_checkpoint(run_dir, dataset_dir, checkpoint)`
   (and `Artifact.checkpoint`, recording the filename actually loaded);
   `load_with_dataset` now delegates to it with `best.bpk`. The `evaluate` binary
   uses `cli.checkpoint` for both loading and `eval.json` provenance. Verified with
   `best.bpk` and `last.bpk` via the CLI plus a test that injects a third,
   genuinely different checkpoint (`alt.bpk`, copied from a run with seed 99) and
   asserts its reconstructions differ from `best.bpk` — proving the filename is
   honored rather than just recorded.
2. **MUST-FIX — `--seed` was hardcoded to 42.** Threaded `cli.seed` through
   `sample()`'s LCG, `write_dataset()`, and `DatasetManifest::new`. The generated
   Markdown now includes the full reproduction command with all three flags and
   no hardcoded "seed 42" text. Added a binary test asserting seeds 42 and 43
   produce different shards and different `split_seed` values, and that the doc
   header matches. Manually confirmed `--seed 7` yields a different results table.
3. **NICE-TO-HAVE — no more `expect()` on tensor reads.** Added typed
   `TensorDataError` plus `tensor_f32_data()` in `train::eval` (uses
   `try_into_data()` and maps dtype/readback failures to an error). `ArtifactError`
   gained a `TensorData(#[from] TensorDataError)` variant. `evaluate_detailed`,
   `export_latents`, `Artifact::{encode,reconstruct,reconstruct_batch}` now return
   `Result`, and all callers/tests were updated (small, documented signature
   extensions). A test covers an intentional `Int` → `f32` mismatch.
4. **NICE-TO-HAVE — normalization over-strict.** Dropped the
   `Normalization::default()`-only check from `validate_manifest`. Custom
   normalization is dataset metadata: the trainer copies it from the dataset
   manifest and `load_with_dataset*` compares artifact vs dataset. A new test
   trains on a custom-normalized dataset and confirms it loads, then poisons the
   dataset copy and confirms a clear "normalization" rejection.
