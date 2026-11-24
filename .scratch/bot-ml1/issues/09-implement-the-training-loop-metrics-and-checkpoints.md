# 09: Implement the training loop, metrics, and checkpoints

**What to build:** A `train-autoencoder` binary that trains the ticket 08 model on the ticket
07 loader with Adam, records per-epoch and per-group metrics, and writes Burn checkpoints.

**Blocked by:** 08: Implement the Burn autoencoder and composite loss.

**Status:** done

- [x] CLI accepts dataset directory, output run directory, epochs, batch size, learning rate,
      latent dimension, seed, and optional early-stopping patience.
- [x] Defaults are 50 epochs, batch size 128, Adam at 0.001, latent dimension 16, seed 42;
      all are overridable.
- [x] Each epoch shuffles training data, runs forward/backward/optimizer steps, then measures
      validation loss without updating weights or collecting gradients.
- [x] `metrics.jsonl` records epoch, train and validation total/card/binary/numeric losses,
      learning rate, duration, and sample counts.
- [x] The run directory contains the last checkpoint, the best-validation checkpoint, the
      resolved config, the dataset id, and the feature schema version.
- [x] A checkpoint can be reloaded and reproduces the same validation loss.
- [x] A two-epoch smoke test runs on a tiny dataset and leaves inspectable artifacts; a full
      50-epoch run over at least 10,000 samples completes on CPU.
- [x] Formatting, lint, and workspace tests pass.

## Comments

### Implementation notes

- Added `src/bin/train-autoencoder.rs` (clap) and registered it in `crates/ml/Cargo.toml`.
  Flags: `--dataset`, `--out/-o`, `--epochs` (50), `--batch-size` (128),
  `--learning-rate` (0.001), `--latent-dim` (16), `--seed` (42), `--patience` (optional).
- Library implementation lives in `src/train/{runner.rs,eval.rs}` and is re-exported from
  `src/train/mod.rs`. Public API: `TrainingConfig`, `TrainReport`, `RunManifest`, `EpochMetric`,
  `LossAccumulator`, `LossMetrics`, `LossValues`, `train_autoencoder`, `evaluate`,
  `batch_input`, `hidden_sizes_for`, `model_config`, `save_checkpoint`, `load_checkpoint`,
  `load_model_from_checkpoint`, and the artifact filename constants. No simulator, ticket-07
  loader, or ticket-08 model changes were needed.
- Architecture is `AutoencoderConfig::new(3745, latent_dim, [256, 64, latent_dim, 64, 256])`.
  `device.seed(seed)` is called before initialization (Burn 0.22 Flex seed) so weight init and
  `Batcher`'s per-epoch shuffle are both reproducible from `--seed`.
- Each epoch iterates `Batcher::batches(epoch)` for the training split, expands dense inputs
  with `batch_input`, calls `composite_loss`, snapshots the four scalar losses *before*
  `backward`, builds `GradientsParams`, and applies one Adam step. Losses are accumulated as
  sample-weighted means, so the final batch's weight matches its row count.
- Validation runs `model.valid()` (Burn 0.22 `Module` API), so parameters are detached, no
  backward pass is issued, and no optimizer step is taken; the training model is unaffected.
- `metrics.jsonl` writes one JSON object per epoch, flushed immediately. The line is the
  serialized public `EpochMetric` (built by `EpochMetric::new`), containing nested `train`/`val`
  metric objects plus a `#[serde(flatten)] MetricAliases` helper that derives the flat keys
  (`train_total`, `val_card`, `duration`, `sample_count`, ...) from the same values, so the
  typed API and the on-disk format cannot drift. Other fields include `epoch`, `learning_rate`,
  `duration_secs`, `train_samples`/`val_samples`, batch counts, and `feature_schema_version`.
- Run directory: `last.bpk` + `last_optimizer.bpk` (most recent epoch), `best.bpk` +
  `best_optimizer.bpk` (lowest validation total), `model.bpk` and `model.mpk` (copies of the
  best weights, for the spec's artifact name), `config.json` (resolved CLI config),
  `manifest.json` (dataset id, schema version, model architecture, config, sample counts,
  best/last validation metrics, best epoch, creation time), and `metrics.jsonl`.
- Checkpoints use Burn 0.22's `burn::store::{BurnpackStore, ModuleSnapshot}` API:
  `model.save_into(&mut store)` with `.overwrite(true)` and schema metadata; loads call
  `model.load_from(&mut store)` and reject missing, unused, or mismatched tensors. Optimizer
  state uses `ModuleOptimizer::save`. A dataset manifest with a mismatched schema version or
  input dimension is rejected with a clear error.
- `dataset_identity` reads `dataset/manifest.json` via `DatasetManifest`; when the file is
  absent it falls back to the directory name plus `FeatureSchema::VERSION`.
- Early stopping counts non-improving epochs; `patience = Some(0)` means disabled (a positive
  patience must be exceeded to stop). Epoch 0 is always promoted as best, so `best.bpk`,
  `model.bpk`, `model.mpk`, `best_optimizer.bpk`, and `manifest.best_validation` always exist.
  Later non-finite validation losses are recorded as non-improvements instead of replacing a
  finite best; a first finite loss after a non-finite epoch 0 is promoted.

### Tests and verification

- `train::eval` tests cover sample-weighted aggregation and gradient-free evaluation.
- `train::runner` tests cover: defaults/validation and hidden-size derivation; a two-epoch
  smoke on a tiny constructed dataset asserting every artifact (including both checkpoints,
  model aliases, optimizer records, config, manifest, metrics fields and counts, including
  typed/flat alias agreement); best-checkpoint reload reproducing all four validation losses
  within 1e-5 (last checkpoint also loads); `patience = 0` disabling early stopping; a positive
  patience stopping early; a **default-on** 50-epoch run on a small dataset asserting all 50
  metric lines and artifacts; incompatible-schema rejection; a composite-loss shape guard;
  and an ignored 10,000+ sample stress test (`cargo test -p dutch-blitz-ml -- --ignored`).
- `cargo fmt --all --check`, `cargo clippy -p dutch-blitz-ml --all-targets -- -D warnings`, and
  `cargo test -p dutch-blitz-ml` all pass (54 passed, 1 ignored).
- CLI smoke on the real dataset completed:
  `cargo run -q -p dutch-blitz-ml --bin train-autoencoder -- --dataset data/dataset/smoke-001
  --out <run> --epochs 2 --batch-size 512` (17,526 train + 3,824 val samples; metrics and all
  artifacts inspected). A second 1-epoch run with `--batch-size 2048` confirmed the final
  artifact layout including `model.mpk` and the flat metric aliases.
- The ignored 10k-sample stress test is additionally verified manually via the CLI command
  recorded under `### Rusty-reviewer follow-ups` below (full 50 epochs on the real dataset).

### Rusty-reviewer follow-ups

- `metrics.jsonl` is now written by serializing the typed `EpochMetric` value itself. The flat
  keys live in `#[serde(flatten)] MetricAliases`, derived from `train`/`val`/duration in
  `EpochMetric::new`; the old ad-hoc `serde_json::json!` writer (and the risk of API/on-disk
  drift) is gone. `MetricAliases` is re-exported from `train::mod`.
- I/O sites now carry target paths: new `TrainError::IoPath { path, source }` and
  `TrainError::JsonPath { path, source }` variants with `TrainError::io`/`::json` helpers are
  used for dataset shard reads, run-directory creation, metrics writes/flushes, and JSON
  artifacts. `copy_file` reports the destination path; checkpoint and optimizer saves already
  used the path-bearing `TrainError::Checkpoint` variant. A 50-epoch run therefore reports
  exactly which checkpoint/manifest failed.
- Non-finite validation loss is handled explicitly: epoch 0 is always best, ensuring
  `best.bpk`, `model.bpk`, `model.mpk`, `best_optimizer.bpk`, and `manifest.best_validation`
  are written; later NaN/infinite losses cannot overwrite a finite best, and a finite loss
  after a non-finite epoch 0 is promoted.
- `patience = Some(0)` now disables early stopping instead of stopping after the first stale
  epoch. CLI help, `TrainingConfig` docs, and tests (`zero_patience_disables_early_stopping`,
  `positive_patience_stops_after_non_improving_epochs`) are aligned.
- Added a default-on `fifty_epochs_on_small_dataset_completes_with_artifacts` test. The 10k
  stress test stays `#[ignore]`; it was verified manually with:
  `cargo run -q --release -p dutch-blitz-ml --bin train-autoencoder -- --dataset
  data/dataset/smoke-001 --out <run> --epochs 50 --batch-size 2048`.
  Result: 50 metric lines, all nine artifacts present, best epoch 40, val total 1.267043,
  completed in 61.92s on CPU (17,526 train + 3,824 val samples).
