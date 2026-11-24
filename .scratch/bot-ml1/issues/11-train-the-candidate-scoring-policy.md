# 11: Train the candidate-scoring policy

**What to build:** A supervised candidate-scoring policy. Each decision becomes a state
encoding plus one encoding per legal candidate action; the model scores every candidate and
is trained with listwise cross-entropy toward the action recorded from a mid-bot seat.

**Blocked by:** 06: Build the training dataset and game-level splits; 10: Evaluate
reconstruction, export latents, and persist artifacts.

**Status:** done

- [x] A fixed-dimension candidate encoder covers action type, source type and index, card
      colour, card number, and target colour or target post, with explicit fields for
      card-less actions such as deal and recycle.
- [x] Training samples come from raw collector records whose acting policy is `mid` (or the
      simple fallback when mid returned `None`), and only decisions whose chosen action is in
      the recorded candidate list are kept.
- [x] The policy reuses the ticket 10 state encoder, optionally frozen, concatenates the
      latent representation with candidate features, and emits one logit per candidate.
- [x] Loss is softmax cross-entropy over the candidate list; padding or empty candidate
      lists are rejected rather than scored.
- [x] Splits are by game and match the autoencoder dataset splits; the same game never
      appears in train and validation.
- [x] Metrics include top-1 accuracy, negative log-likelihood, per-action-type accuracy, and
      a random-choice baseline.
- [x] A `train-policy` binary writes a policy artifact with its base-encoder reference,
      schema version, training config, and metrics.
- [x] Tests cover deterministic candidate encoding, candidate-count variation, a short
      training smoke test, and artifact save/load.

## Comments

### Implementation notes

- New modules: `features::candidate_encoder` (40-float layout: action type 4, source type 4,
  source index 5, card colour 5, card number 11, target colour 5, target post 5, explicit
  `card_present` flag 1), `dataset::policy` (raw JSONL → filtered, game-split
  `PolicySample`s), `model::policy` (Burn `CandidateScoringPolicy`), and `train::policy`
  (training loop, metrics, artifact, inference API). Each is re-exported from its parent
  module and the crate root.
- Card colours/numbers are read deterministically from the trailing `colour:number` of
  `GameAction::card_id`; absent groups use an explicit `none` one-hot category. Deal-wood and
  recycle-hand rows have all card/source/target groups at `none` and `card_present = 0`.
- Filtering: `policy == "mid"` (collector's simple fallback is included because the recorded
  `policy` is the seat's configured policy), `accepted`, non-empty candidates, and
  `chosen` equal to one of the recorded candidates. Train/val membership comes from
  `dataset/manifest.json` `game_ids`; train/val overlap is rejected, and test-split games
  are excluded. No game crosses splits.
- The encoder is initialised from the ticket-10 artifact via `Artifact::load`; with
  `--freeze-encoder` the optimizer receives gradients only for the scoring head (verified
  by a training test). Latent is repeated per candidate, concatenated with candidate
  features, and reduced to one logit per row by the head MLP. Listwise loss uses Burn's
  `CrossEntropyLoss`; empty lists and partial rows are errors, never padded.
- Metrics per epoch for train and val: top-1 accuracy, NLL, per-action-type accuracy, and
  `1 / candidate_count` random baseline. Best checkpoint is selected by lowest val NLL.
- **Public API additions only** (no changes to simulator, dataset builder, or ticket
  07/08/09/10 public APIs): a `MANIFEST_FILENAME` constant in `dataset::store`; new modules
  and re-exports in `features`, `dataset`, `model`, `train`, and `lib.rs`. Existing
  `Artifact`, `Batcher`, autoencoder, and training APIs are untouched except for being
  reused as-is.
- **Ticket-12 inference entry point (Burn-free):** `dutch_blitz_ml::PolicyArtifact::load(dir)`
  then `score_candidates(&PublicGameView, &[GameAction]) -> Result<Vec<f32>, _>` or
  `choose_action(&PublicGameView, &[GameAction]) -> Result<Option<GameAction>, _>`. State and
  candidate encoding (including the artifact's normalization) happen internally; the bot
  crate needs no Burn dependency. `score_candidates` rejects empty lists; `choose_action`
  returns `Ok(None)`. Documented in `train::policy`'s module docs and in the crate root.
- CLI: `cargo run -p dutch-blitz-ml --bin train-policy -- --raw <RAW_DIR> --dataset <DATASET_DIR>
  --base-encoder <AE_ARTIFACT_DIR> --out <RUN_DIR> [--epochs 10] [--batch-size 32]
  [--learning-rate 0.001] [--seed 42] [--head-hidden 64] [--freeze-encoder] [--patience N]`.
  `--base-encoder` also accepts `--base`/`--base-artifact`; `--out` accepts the same aliases
  as `train-autoencoder`.
- Artifact layout in `<RUN_DIR>/`: `manifest.json` (artifact/model/feature/candidate schema
  versions, normalization, dataset id and paths, `base_encoder` reference, resolved config,
  model config, filter counts, train/val sizes, epoch/best-epoch, full best and last metrics),
  `config.json`, `metrics.jsonl`, `best.bpk` (canonical), `last.bpk`, `model.bpk`, `model.mpk`,
  `best_optimizer.bpk`, `last_optimizer.bpk`. `PolicyArtifact::load` validates every
  version/dim/normalization/freeze contract; `load_with_dataset` also cross-checks the
  source dataset. `model.mpk` is a byte copy of `best.bpk` (same Burn 0.22 note as ticket 10).
- Verification: `cargo fmt --all --check`, `cargo clippy -p dutch-blitz-ml --all-targets --
  -D warnings`, and `cargo test -p dutch-blitz-ml` all pass. Real-data run:
  `--raw data/raw/smoke-001 --dataset data/dataset/smoke-001 --base-encoder
  artifacts/smoke-001-z16 --out artifacts/policy-smoke-001 --epochs 2 --batch-size 64
  --head-hidden 32 --seed 42` produced 8,741 train / 1,906 val decisions, best val NLL
  0.0725, top-1 accuracy 0.976 vs random baseline 0.717.

### Rusty-reviewer follow-up

- `BaseEncoderRef` now records the base artifact's normalization. `train_policy` rejects a
  base/dataset normalization mismatch with `PolicyTrainError::BaseEncoderNormalizationMismatch`;
  `PolicyArtifact::load` and `load_with_dataset` reject the corresponding manifest/dataset
  mismatches with `PolicyArtifactError::BaseEncoderNormalizationMismatch`. The field defaults
  on deserialize so earlier policy manifests stay loadable.
- `dataset::policy` moves the encoded state vectors into `Sample` instead of cloning them;
  the NLL unit test now checks a numeric expectation (0.407606) instead of itself; and
  `frozen_encoder_trains_and_loads` compares encoder tensors before/after training, with an
  unfrozen control run proving the comparison is meaningful.
