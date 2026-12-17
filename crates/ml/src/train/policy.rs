//! Supervised candidate-scoring policy training, artifacts, and inference (ticket 11).
//!
//! # Training
//!
//! [`train_policy`] reads the raw collector JSONL, keeps only accepted
//! decisions from the selected teacher policies (`PolicyTrainConfig::teacher`;
//! default mixed `mid`+`pointy`) whose chosen action is in the candidate
//! list, and splits them by
//! the game ids of the ticket-10 autoencoder dataset. The ticket-10 artifact
//! supplies the base encoder; the scoring head is trained with listwise
//! softmax cross-entropy. Metrics, config, the base-encoder reference, and the
//! checkpoint are written to the run directory.
//!
//! # Inference (ticket 12 entry point)
//!
//! **Burn is entirely hidden behind this API.** A caller only needs protocol
//! types and plain values:
//!
//! ```no_run
//! use dutch_blitz_ml::PolicyArtifact;
//! use dutch_blitz_protocol::{GameAction, PublicGameView};
//! use std::path::Path;
//!
//! # fn use_it(view: &PublicGameView, candidates: &[GameAction]) -> Result<(), Box<dyn std::error::Error>> {
//! let artifact = PolicyArtifact::load(Path::new("artifacts/policy-run"))?;
//! let logits: Vec<f32> = artifact.score_candidates(view, candidates)?;
//! let choice: Option<GameAction> = artifact.choose_action(view, candidates)?;
//! # let _ = (logits, choice);
//! # Ok(())
//! # }
//! ```
//!
//! [`PolicyArtifact::score_candidates`] encodes the state and the candidates
//! internally with the normalization recorded in the artifact, so the bot crate
//! needs no Burn dependency and no feature-encoding code. An empty candidate
//! list is rejected by `score_candidates` and yields `None` from `choose_action`.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use burn::module::Module;
use burn::optim::{AdamConfig, GradientsParams, ModuleOptimizer};
use burn::store::{BurnpackStore, ModuleSnapshot};
use burn::tensor::{Device, Tensor, TensorData};
use dutch_blitz_protocol::{GameAction, PublicGameView};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::SeedableRng;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::dataset::loader::INPUT_DIM;
use crate::dataset::policy::{
    load_policy_dataset, PolicyFilterCounts, PolicySample, TeacherSelection,
};
use crate::dataset::store::DatasetManifest;
use crate::dataset::store::MANIFEST_FILENAME;
use crate::features::candidate_encoder::{
    encode_candidates, CANDIDATE_DIM, CANDIDATE_SCHEMA_VERSION,
};
use crate::features::schema::FeatureSchema;
use crate::features::state_encoder::{Normalization, StateEncoder};
use crate::model::autoencoder::{cpu_device, Autoencoder, AutoencoderConfig};
pub use crate::model::policy::PolicyConfig;
use crate::model::policy::{
    argmax, nll_from_logits, policy_nll, CandidateScoringPolicy, PolicyModelError,
};
use crate::train::artifact::{Artifact, ArtifactError};
use crate::train::runner::{hidden_sizes_for, MANIFEST_FILE};

/// Artifact layout marker for policy runs.
pub const POLICY_ARTIFACT_VERSION: &str = "ml-policy-artifact-v1";
/// Architecture version recorded in every policy manifest.
pub const POLICY_MODEL_VERSION: &str = "ml-candidate-policy-v1";
/// Burnpack checkpoint with the best validation weights.
pub const POLICY_BEST_CHECKPOINT: &str = "best.bpk";
/// Burnpack checkpoint with the last epoch's weights.
pub const POLICY_LAST_CHECKPOINT: &str = "last.bpk";
/// `best.bpk` copy using the canonical model filename.
pub const POLICY_MODEL_CHECKPOINT: &str = "model.bpk";
/// `best.bpk` copy using the artifact name from the original spec.
pub const POLICY_LEGACY_MODEL_CHECKPOINT: &str = "model.mpk";
/// Adam state for the best weights.
pub const POLICY_BEST_OPTIMIZER: &str = "best_optimizer.bpk";
/// Adam state for the last weights.
pub const POLICY_LAST_OPTIMIZER: &str = "last_optimizer.bpk";
/// One JSON line per epoch.
pub const POLICY_METRICS_FILE: &str = "metrics.jsonl";
/// Resolved CLI configuration.
pub const POLICY_CONFIG_FILE: &str = "config.json";
/// Policy manifest (this artifact's contract).
pub const POLICY_MANIFEST_FILE: &str = "manifest.json";

/// Mixer deriving a distinct shuffle seed per epoch (golden ratio).
const EPOCH_MIX: u64 = 0x9E37_79B9_7F4A_7C15;

// ---------------------------------------------------------------------------
// Errors.
// ---------------------------------------------------------------------------

/// Errors from configuring or running policy training.
#[derive(Debug, Error)]
pub enum PolicyTrainError {
    /// A resolved CLI value was invalid.
    #[error("invalid policy training configuration: {0}")]
    InvalidConfig(String),
    /// Building policy samples from raw data failed.
    #[error(transparent)]
    Data(#[from] crate::dataset::policy::PolicyDataError),
    /// The base autoencoder artifact could not be loaded.
    #[error(transparent)]
    Artifact(#[from] ArtifactError),
    /// The base encoder and the source dataset disagree on normalization.
    #[error("base encoder normalization {base:?} != dataset normalization {dataset:?}")]
    BaseEncoderNormalizationMismatch {
        /// Normalization recorded in the base autoencoder artifact.
        base: Normalization,
        /// Normalization recorded in the policy's source dataset.
        dataset: Normalization,
    },
    /// The model configuration or forward pass was invalid.
    #[error(transparent)]
    Model(#[from] PolicyModelError),
    /// A filesystem operation failed.
    #[error("policy training I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// JSON (de)serialization failed.
    #[error("policy training JSON failed: {0}")]
    Json(#[from] serde_json::Error),
    /// A checkpoint could not be written or applied.
    #[error("policy checkpoint {path}: {message}")]
    Checkpoint {
        /// Path involved.
        path: String,
        /// Reason for failure.
        message: String,
    },
}

/// Errors from loading or using a policy artifact.
#[derive(Debug, Error)]
pub enum PolicyArtifactError {
    /// A filesystem operation failed.
    #[error("policy artifact I/O at {path}: {source}")]
    Io {
        /// Path involved.
        path: String,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
    /// JSON (de)serialization failed.
    #[error("policy artifact JSON at {path}: {source}")]
    Json {
        /// Path involved.
        path: String,
        /// Underlying error.
        #[source]
        source: serde_json::Error,
    },
    /// A required artifact file was absent.
    #[error("missing policy artifact file: {path}")]
    Missing {
        /// Path that was expected.
        path: String,
    },
    /// The manifest is incompatible with this build.
    #[error("incompatible policy artifact at {path}: {message}")]
    Incompatible {
        /// Path involved.
        path: String,
        /// Reason for rejection.
        message: String,
    },
    /// The base encoder normalization disagrees with a consumer of the artifact.
    #[error("base encoder normalization {base:?} != {context} normalization {expected:?}")]
    BaseEncoderNormalizationMismatch {
        /// Normalization recorded for the base encoder in the manifest.
        base: Normalization,
        /// Normalization required by the policy or dataset.
        expected: Normalization,
        /// Which side disagreed (`policy` or `dataset`).
        context: &'static str,
    },
    /// A candidate list was empty.
    #[error("candidate list is empty")]
    EmptyCandidates,
    /// Candidate encoding, model execution, or tensor conversion failed.
    #[error(transparent)]
    Model(#[from] PolicyModelError),
    /// Candidate encoding failed.
    #[error(transparent)]
    Encoding(#[from] crate::features::candidate_encoder::CandidateEncodingError),
}

impl PolicyArtifactError {
    fn io(path: &Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.display().to_string(),
            source,
        }
    }

    fn json(path: &Path, source: serde_json::Error) -> Self {
        Self::Json {
            path: path.display().to_string(),
            source,
        }
    }

    fn missing(path: &Path) -> Self {
        Self::Missing {
            path: path.display().to_string(),
        }
    }

    fn incompatible(path: &Path, message: impl Into<String>) -> Self {
        Self::Incompatible {
            path: path.display().to_string(),
            message: message.into(),
        }
    }
}

impl From<PolicyTrainError> for PolicyArtifactError {
    fn from(err: PolicyTrainError) -> Self {
        Self::Incompatible {
            path: "policy training".to_owned(),
            message: err.to_string(),
        }
    }
}

// ---------------------------------------------------------------------------
// Configuration and metrics types.
// ---------------------------------------------------------------------------

/// Fully resolved `train-policy` configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PolicyTrainConfig {
    /// Directory of raw collector `*.jsonl` files.
    pub raw: PathBuf,
    /// Autoencoder dataset directory (source of the game-level splits).
    pub dataset: PathBuf,
    /// Ticket-10 autoencoder artifact used as the base encoder.
    pub base_encoder: PathBuf,
    /// Output run directory.
    pub out: PathBuf,
    /// Number of epochs.
    pub epochs: usize,
    /// Number of decisions per optimizer step.
    pub batch_size: usize,
    /// Adam learning rate.
    pub learning_rate: f32,
    /// Seed for weight-init-independent shuffling.
    pub seed: u64,
    /// Hidden widths of the scoring head.
    pub head_hidden: Vec<usize>,
    /// Freeze the base encoder (train only the scoring head).
    pub freeze_encoder: bool,
    /// Stop after this many non-improving epochs; `Some(0)` disables it.
    pub patience: Option<usize>,
    /// Teacher policies whose recorded decisions become training samples.
    /// Defaults to mixed (`mid`+`pointy`) for manifests written before the
    /// field existed.
    #[serde(default)]
    pub teacher: TeacherSelection,
}

impl Default for PolicyTrainConfig {
    fn default() -> Self {
        Self {
            raw: PathBuf::new(),
            dataset: PathBuf::new(),
            base_encoder: PathBuf::new(),
            out: PathBuf::new(),
            epochs: 10,
            batch_size: 32,
            learning_rate: 0.001,
            seed: 42,
            head_hidden: vec![64],
            freeze_encoder: false,
            patience: None,
            teacher: TeacherSelection::Mixed,
        }
    }
}

impl PolicyTrainConfig {
    /// Validate every resolved field.
    pub fn validate(&self) -> Result<(), PolicyTrainError> {
        let mut problems = Vec::new();
        if self.raw.as_os_str().is_empty() {
            problems.push("a raw collector directory is required");
        }
        if self.dataset.as_os_str().is_empty() {
            problems.push("an autoencoder dataset directory is required");
        }
        if self.base_encoder.as_os_str().is_empty() {
            problems.push("a base encoder artifact directory is required");
        }
        if self.out.as_os_str().is_empty() {
            problems.push("an output run directory is required");
        }
        if self.epochs == 0 {
            problems.push("epochs must be greater than zero");
        }
        if self.batch_size == 0 {
            problems.push("batch_size must be greater than zero");
        }
        if !self.learning_rate.is_finite() || self.learning_rate <= 0.0 {
            problems.push("learning_rate must be a positive finite number");
        }
        if self.head_hidden.is_empty() || self.head_hidden.contains(&0) {
            problems.push("head_hidden must contain positive widths");
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(PolicyTrainError::InvalidConfig(problems.join("; ")))
        }
    }
}

/// Provenance of the base encoder reused by the policy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseEncoderRef {
    /// Directory (canonicalized at training time) of the autoencoder artifact.
    pub artifact_dir: PathBuf,
    /// Artifact layout marker copied from the autoencoder manifest.
    pub artifact_version: String,
    /// Architecture version copied from the autoencoder manifest.
    pub model_version: String,
    /// Feature schema used by the base encoder.
    pub feature_schema_version: String,
    /// Input width of the base encoder.
    pub input_dim: usize,
    /// Latent width copied by the policy.
    pub latent_dim: usize,
    /// Normalization the base encoder was trained with. Must agree with the
    /// policy's state-encoding normalization. Defaults for legacy manifests.
    #[serde(default)]
    pub normalization: Normalization,
    /// Whether the encoder was frozen during policy training.
    pub frozen: bool,
}

/// Overall listwise metrics for one split.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct PolicyMetrics {
    /// Number of decisions scored.
    pub samples: usize,
    /// Number of times the top logit was the recorded choice.
    pub top1_correct: usize,
    /// Top-1 accuracy.
    pub accuracy: f32,
    /// Mean negative log-likelihood of the recorded choice.
    pub nll: f32,
    /// Mean random-choice baseline (`1 / candidate_count`).
    pub random_baseline: f32,
}

/// Accuracy for one action family.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ActionTypeMetric {
    /// Decisions whose chosen action had this type.
    pub samples: usize,
    /// Correct decisions among them.
    pub correct: usize,
    /// Accuracy restricted to this action type.
    pub accuracy: f32,
}

/// Per-action-type accuracy breakdown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActionTypeBreakdown {
    /// Play-to-Dutch decisions.
    pub play_to_dutch: ActionTypeMetric,
    /// Move-to-post decisions.
    pub move_to_post: ActionTypeMetric,
    /// Deal-wood decisions.
    pub deal_wood: ActionTypeMetric,
    /// Recycle-hand decisions.
    pub recycle_hand: ActionTypeMetric,
}

impl ActionTypeBreakdown {
    /// Finalize every accuracy ratio.
    fn finish(&mut self) {
        for bucket in [
            &mut self.play_to_dutch,
            &mut self.move_to_post,
            &mut self.deal_wood,
            &mut self.recycle_hand,
        ] {
            bucket.accuracy = if bucket.samples == 0 {
                0.0
            } else {
                bucket.correct as f32 / bucket.samples as f32
            };
        }
    }

    /// Look up one bucket by action type.
    pub fn get(
        &self,
        action_type: crate::features::candidate_encoder::ActionType,
    ) -> ActionTypeMetric {
        use crate::features::candidate_encoder::ActionType as A;
        match action_type {
            A::PlayToDutch => self.play_to_dutch,
            A::MoveToPost => self.move_to_post,
            A::DealWood => self.deal_wood,
            A::RecycleHand => self.recycle_hand,
        }
    }
}

/// Full evaluation of one policy split.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PolicyEvalMetrics {
    /// Overall metrics.
    pub overall: PolicyMetrics,
    /// Accuracy broken down by the chosen action's type.
    pub by_action_type: ActionTypeBreakdown,
}

/// Per-epoch line written to `metrics.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PolicyEpochMetric {
    /// Zero-based epoch index.
    pub epoch: usize,
    /// Metrics on the training split.
    pub train: PolicyEvalMetrics,
    /// Metrics on the validation split.
    pub val: PolicyEvalMetrics,
    /// Adam learning rate used this epoch.
    pub learning_rate: f32,
    /// Wall-clock seconds for the epoch.
    pub duration_secs: f64,
    /// Decisions in the training split.
    pub train_samples: usize,
    /// Decisions in the validation split.
    pub val_samples: usize,
    /// Optimizer steps taken this epoch.
    pub train_batches: usize,
    /// Feature schema version.
    pub feature_schema_version: String,
    /// Candidate schema version.
    pub candidate_schema_version: String,
}

/// Metadata written to the policy `manifest.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PolicyManifest {
    /// Artifact layout marker.
    pub artifact_version: String,
    /// Architecture version.
    pub model_version: String,
    /// Feature schema version of the state encoder.
    pub feature_schema_version: String,
    /// Version of the fixed candidate layout.
    pub candidate_schema_version: String,
    /// Normalization used for state encoding at train and inference time.
    pub normalization: Normalization,
    /// Dataset id from the autoencoder dataset manifest.
    pub dataset_id: String,
    /// Raw collector directory (as passed on the CLI).
    pub raw_dir: PathBuf,
    /// Autoencoder dataset directory (as passed on the CLI).
    pub dataset_dir: PathBuf,
    /// Provenance of the reused base encoder.
    pub base_encoder: BaseEncoderRef,
    /// Resolved training configuration.
    pub config: PolicyTrainConfig,
    /// Model architecture actually trained.
    pub model: PolicyConfig,
    /// Decisions in the training split.
    pub train_samples: usize,
    /// Decisions in the validation split.
    pub val_samples: usize,
    /// Raw decision filtering counts.
    pub filter_counts: PolicyFilterCounts,
    /// Number of epochs completed.
    pub epochs_completed: usize,
    /// Zero-based epoch with the lowest validation NLL.
    pub best_epoch: usize,
    /// Best validation metrics.
    pub best_validation: PolicyEvalMetrics,
    /// Last epoch's validation metrics.
    pub last_validation: PolicyEvalMetrics,
    /// Checkpoint holding the best weights.
    pub best_checkpoint: String,
    /// Checkpoint holding the last weights.
    pub last_checkpoint: String,
    /// Creation time as seconds since the Unix epoch.
    pub created_at_unix_secs: u64,
    /// Present only for self-play fine-tuned artifacts (ticket 14). Supervised
    /// manifests omit it and deserialize with `None`, so the field is additive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rl: Option<crate::train::selfplay::RlManifest>,
}

/// Result returned by [`train_policy`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PolicyTrainReport {
    /// Run directory holding the artifacts.
    pub run_dir: PathBuf,
    /// Dataset id recorded in the manifest.
    pub dataset_id: String,
    /// Epochs completed.
    pub epochs_completed: usize,
    /// Zero-based best epoch.
    pub best_epoch: usize,
    /// Lowest validation NLL.
    pub best_val_nll: f32,
    /// Last validation NLL.
    pub last_val_nll: f32,
    /// Number of training decisions.
    pub train_samples: usize,
    /// Number of validation decisions.
    pub val_samples: usize,
}

// ---------------------------------------------------------------------------
// Model persistence.
// ---------------------------------------------------------------------------

/// Save policy weights in Burn's native Burnpack format.
pub fn save_policy_checkpoint(
    model: &CandidateScoringPolicy,
    path: &Path,
) -> Result<(), PolicyTrainError> {
    let mut store = BurnpackStore::from_file(path)
        .overwrite(true)
        .metadata("feature_schema_version", FeatureSchema::VERSION)
        .metadata("candidate_schema_version", CANDIDATE_SCHEMA_VERSION)
        .metadata("model_kind", "candidate_scoring_policy");
    model
        .save_into(&mut store)
        .map_err(|err| PolicyTrainError::Checkpoint {
            path: path.display().to_string(),
            message: err.to_string(),
        })
}

/// Load policy weights, failing on missing, unused, or mismatched tensors.
pub fn load_policy_checkpoint(
    model: &mut CandidateScoringPolicy,
    path: &Path,
) -> Result<(), PolicyTrainError> {
    let mut store = BurnpackStore::from_file(path);
    let result = model
        .load_from(&mut store)
        .map_err(|err| PolicyTrainError::Checkpoint {
            path: path.display().to_string(),
            message: err.to_string(),
        })?;
    if !result.is_success() || !result.missing.is_empty() || !result.unused.is_empty() {
        return Err(PolicyTrainError::Checkpoint {
            path: path.display().to_string(),
            message: result.to_string(),
        });
    }
    Ok(())
}

/// Build a fresh policy with `config`'s architecture on `device`.
pub fn build_policy(
    config: &PolicyConfig,
    device: &Device,
) -> Result<CandidateScoringPolicy, PolicyModelError> {
    config.validate()?;
    let autoencoder_config = AutoencoderConfig::new(
        INPUT_DIM,
        config.latent_dim,
        hidden_sizes_for(config.latent_dim),
    )
    .map_err(|err| PolicyModelError::InvalidConfig(err.to_string()))?;
    let autoencoder = Autoencoder::new(&autoencoder_config, device)
        .map_err(|err| PolicyModelError::InvalidConfig(err.to_string()))?;
    CandidateScoringPolicy::new(autoencoder.encoder, config, device)
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), PolicyTrainError> {
    let file = File::create(path).map_err(PolicyTrainError::Io)?;
    let mut writer = BufWriter::new(file);
    serde_json::to_writer_pretty(&mut writer, value).map_err(PolicyTrainError::Json)?;
    writer.write_all(b"\n").map_err(PolicyTrainError::Io)?;
    writer.flush().map_err(PolicyTrainError::Io)
}

fn copy_file(from: &Path, to: &Path) -> Result<(), PolicyTrainError> {
    fs::copy(from, to).map(|_| ()).map_err(PolicyTrainError::Io)
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

// ---------------------------------------------------------------------------
// Evaluation and metrics.
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct MetricAccumulator {
    samples: usize,
    correct: usize,
    nll_sum: f64,
    baseline_sum: f64,
    by_type: BTreeMap<crate::features::candidate_encoder::ActionType, (usize, usize)>,
}

impl MetricAccumulator {
    fn add(
        &mut self,
        action_type: crate::features::candidate_encoder::ActionType,
        nll: f32,
        correct: bool,
        baseline: f32,
    ) {
        self.samples += 1;
        self.correct += usize::from(correct);
        self.nll_sum += f64::from(nll);
        self.baseline_sum += f64::from(baseline);
        let entry = self.by_type.entry(action_type).or_insert((0, 0));
        entry.0 += 1;
        entry.1 += usize::from(correct);
    }

    fn finish(self) -> PolicyEvalMetrics {
        use crate::features::candidate_encoder::ActionType as A;
        let samples = self.samples;
        let mut by_action_type = ActionTypeBreakdown::default();
        for (action_type, (count, correct)) in self.by_type {
            let bucket = match action_type {
                A::PlayToDutch => &mut by_action_type.play_to_dutch,
                A::MoveToPost => &mut by_action_type.move_to_post,
                A::DealWood => &mut by_action_type.deal_wood,
                A::RecycleHand => &mut by_action_type.recycle_hand,
            };
            *bucket = ActionTypeMetric {
                samples: count,
                correct,
                accuracy: if count == 0 {
                    0.0
                } else {
                    correct as f32 / count as f32
                },
            };
        }
        by_action_type.finish();
        let denominator = samples as f64;
        PolicyEvalMetrics {
            overall: PolicyMetrics {
                samples,
                top1_correct: self.correct,
                accuracy: if samples == 0 {
                    0.0
                } else {
                    self.correct as f32 / samples as f32
                },
                nll: if samples == 0 {
                    0.0
                } else {
                    (self.nll_sum / denominator) as f32
                },
                random_baseline: if samples == 0 {
                    0.0
                } else {
                    (self.baseline_sum / denominator) as f32
                },
            },
            by_action_type,
        }
    }
}

/// Evaluate a policy over a set of decisions without building gradients.
pub fn evaluate_policy(
    model: &CandidateScoringPolicy,
    samples: &[PolicySample],
    device: &Device,
) -> Result<PolicyEvalMetrics, PolicyModelError> {
    let valid = model.valid();
    let mut accumulator = MetricAccumulator::default();
    for sample in samples {
        let logits = valid.score(&sample.state_dense(), &sample.candidate_features, device)?;
        let correct = argmax(&logits) == Some(sample.chosen_index);
        let nll = nll_from_logits(&logits, sample.chosen_index);
        let baseline = 1.0 / sample.candidate_count() as f32;
        accumulator.add(sample.chosen_type, nll, correct, baseline);
    }
    Ok(accumulator.finish())
}

// ---------------------------------------------------------------------------
// Training loop.
// ---------------------------------------------------------------------------

/// Train the candidate-scoring policy and write all run artifacts.
pub fn train_policy(config: &PolicyTrainConfig) -> Result<PolicyTrainReport, PolicyTrainError> {
    config.validate()?;

    let dataset = load_policy_dataset(&config.raw, &config.dataset, config.teacher)?;
    if dataset.train.is_empty() {
        return Err(PolicyTrainError::InvalidConfig(
            "no kept decisions in the training split".to_owned(),
        ));
    }
    if dataset.val.is_empty() {
        return Err(PolicyTrainError::InvalidConfig(
            "no kept decisions in the validation split".to_owned(),
        ));
    }

    let base = Artifact::load(&config.base_encoder)?;

    let dataset_manifest_path = config.dataset.join(MANIFEST_FILENAME);
    let dataset_text = fs::read_to_string(&dataset_manifest_path).map_err(PolicyTrainError::Io)?;
    let dataset_manifest: DatasetManifest =
        serde_json::from_str(&dataset_text).map_err(PolicyTrainError::Json)?;

    // The base encoder was trained with its own normalization, but the policy
    // encodes states with the dataset's normalization. Silently mixing the two
    // would feed out-of-distribution latents to the head, so reject the pair.
    if base.manifest.normalization != dataset_manifest.normalization {
        return Err(PolicyTrainError::BaseEncoderNormalizationMismatch {
            base: base.manifest.normalization.clone(),
            dataset: dataset_manifest.normalization.clone(),
        });
    }

    let base_encoder_ref = BaseEncoderRef {
        artifact_dir: fs::canonicalize(&config.base_encoder)
            .unwrap_or_else(|_| config.base_encoder.clone()),
        artifact_version: base.manifest.artifact_version.clone(),
        model_version: base.manifest.model_version.clone(),
        feature_schema_version: base.manifest.feature_schema_version.clone(),
        input_dim: base.manifest.input_dim,
        latent_dim: base.model.latent_dim(),
        normalization: base.manifest.normalization.clone(),
        frozen: config.freeze_encoder,
    };
    let model_config = PolicyConfig::new(
        INPUT_DIM,
        base.model.latent_dim(),
        CANDIDATE_DIM,
        config.head_hidden.clone(),
    )?;

    fs::create_dir_all(&config.out).map_err(PolicyTrainError::Io)?;
    let metrics_path = config.out.join(POLICY_METRICS_FILE);
    let mut metrics_file =
        BufWriter::new(File::create(&metrics_path).map_err(PolicyTrainError::Io)?);

    let device = cpu_device();
    device.seed(config.seed);
    let mut model = CandidateScoringPolicy::new(base.model.encoder, &model_config, &device)?;
    let mut optimizer: ModuleOptimizer = AdamConfig::new().init();

    let train_ids: Vec<usize> = (0..dataset.train.len()).collect();
    let mut best_val = PolicyEvalMetrics::default();
    let mut best_val_nll = f32::INFINITY;
    let mut best_epoch = 0usize;
    let mut last_val = PolicyEvalMetrics::default();
    let mut stale_epochs = 0usize;
    let mut epochs_completed = 0usize;

    for epoch in 0..config.epochs {
        let started = Instant::now();
        model = model.train();

        let mut order = train_ids.clone();
        let seed = config.seed ^ (epoch as u64).wrapping_mul(EPOCH_MIX);
        let mut rng = StdRng::seed_from_u64(seed);
        order.shuffle(&mut rng);

        let mut batches = 0usize;
        for chunk in order.chunks(config.batch_size) {
            let mut total_loss: Option<burn::tensor::Tensor<1>> = None;
            for &index in chunk {
                let sample = &dataset.train[index];
                let state = Tensor::<2>::from_data(
                    TensorData::new(sample.state_dense(), [1, INPUT_DIM]),
                    &device,
                );
                let candidates = Tensor::<2>::from_data(
                    TensorData::new(
                        sample.candidate_features.clone(),
                        [sample.candidate_count(), CANDIDATE_DIM],
                    ),
                    &device,
                );
                let logits = model
                    .forward(state, candidates)
                    .map_err(PolicyTrainError::Model)?;
                // `logits` is [n, 1]; listwise cross-entropy needs [1, n].
                let logits = logits.transpose();
                let loss = policy_nll(logits, sample.chosen_index, &device);
                total_loss = Some(match total_loss {
                    None => loss,
                    Some(previous) => previous + loss,
                });
            }
            let Some(total_loss) = total_loss else {
                continue;
            };
            let mean_loss = total_loss / chunk.len() as f32;
            let mut grads = mean_loss.backward();
            let params = if config.freeze_encoder {
                GradientsParams::from_module(&mut grads, &model.head)
            } else {
                GradientsParams::from_grads(grads, &model)
            };
            model = optimizer.step(f64::from(config.learning_rate), model, params);
            batches += 1;
        }

        let train_metrics = evaluate_policy(&model, &dataset.train, &device)?;
        let val_metrics = evaluate_policy(&model, &dataset.val, &device)?;
        let duration_secs = started.elapsed().as_secs_f64();

        let metric = PolicyEpochMetric {
            epoch,
            train: train_metrics,
            val: val_metrics.clone(),
            learning_rate: config.learning_rate,
            duration_secs,
            train_samples: dataset.train.len(),
            val_samples: dataset.val.len(),
            train_batches: batches,
            feature_schema_version: FeatureSchema::VERSION.to_owned(),
            candidate_schema_version: CANDIDATE_SCHEMA_VERSION.to_owned(),
        };
        serde_json::to_writer(&mut metrics_file, &metric).map_err(PolicyTrainError::Json)?;
        metrics_file
            .write_all(b"\n")
            .map_err(PolicyTrainError::Io)?;
        metrics_file.flush().map_err(PolicyTrainError::Io)?;

        let last_checkpoint = config.out.join(POLICY_LAST_CHECKPOINT);
        save_policy_checkpoint(&model, &last_checkpoint)?;
        let last_optimizer = config.out.join(POLICY_LAST_OPTIMIZER);
        optimizer
            .save(&last_optimizer)
            .map_err(|err| PolicyTrainError::Checkpoint {
                path: last_optimizer.display().to_string(),
                message: err.to_string(),
            })?;

        let improved = epoch == 0
            || (!best_val_nll.is_finite() && val_metrics.overall.nll.is_finite())
            || (val_metrics.overall.nll.is_finite() && val_metrics.overall.nll < best_val_nll);
        if improved {
            best_val = val_metrics.clone();
            best_val_nll = val_metrics.overall.nll;
            best_epoch = epoch;
            stale_epochs = 0;
            let best_checkpoint = config.out.join(POLICY_BEST_CHECKPOINT);
            copy_file(&last_checkpoint, &best_checkpoint)?;
            copy_file(&last_optimizer, &config.out.join(POLICY_BEST_OPTIMIZER))?;
            copy_file(&best_checkpoint, &config.out.join(POLICY_MODEL_CHECKPOINT))?;
            copy_file(
                &best_checkpoint,
                &config.out.join(POLICY_LEGACY_MODEL_CHECKPOINT),
            )?;
        } else {
            stale_epochs += 1;
        }

        last_val = val_metrics;
        epochs_completed = epoch + 1;
        if let Some(patience) = config.patience {
            if patience > 0 && stale_epochs >= patience {
                break;
            }
        }
    }
    drop(metrics_file);

    write_json(&config.out.join(POLICY_CONFIG_FILE), config)?;
    let manifest = PolicyManifest {
        artifact_version: POLICY_ARTIFACT_VERSION.to_owned(),
        model_version: POLICY_MODEL_VERSION.to_owned(),
        feature_schema_version: FeatureSchema::VERSION.to_owned(),
        candidate_schema_version: CANDIDATE_SCHEMA_VERSION.to_owned(),
        normalization: dataset_manifest.normalization,
        dataset_id: dataset_manifest.dataset_id.clone(),
        raw_dir: config.raw.clone(),
        dataset_dir: config.dataset.clone(),
        base_encoder: base_encoder_ref,
        config: config.clone(),
        model: model_config,
        train_samples: dataset.train.len(),
        val_samples: dataset.val.len(),
        filter_counts: dataset.counts,
        epochs_completed,
        best_epoch,
        best_validation: best_val,
        last_validation: last_val.clone(),
        best_checkpoint: POLICY_BEST_CHECKPOINT.to_owned(),
        last_checkpoint: POLICY_LAST_CHECKPOINT.to_owned(),
        created_at_unix_secs: unix_seconds(),
        rl: None,
    };
    write_json(&config.out.join(POLICY_MANIFEST_FILE), &manifest)?;

    Ok(PolicyTrainReport {
        run_dir: config.out.clone(),
        dataset_id: dataset_manifest.dataset_id,
        epochs_completed,
        best_epoch,
        best_val_nll,
        last_val_nll: last_val.overall.nll,
        train_samples: dataset.train.len(),
        val_samples: dataset.val.len(),
    })
}

// ---------------------------------------------------------------------------
// Artifact loading, validation, and the Burn-free inference API (ticket 12).
// ---------------------------------------------------------------------------

/// A validated, loadable policy artifact.
///
/// This is the high-level inference entry point for ticket 12. It stores the
/// model and the state encoder internally; callers pass protocol types only.
#[derive(Debug)]
pub struct PolicyArtifact {
    /// The manifest that was validated.
    pub manifest: PolicyManifest,
    /// Checkpoint filename actually loaded.
    pub checkpoint: String,
    /// Loaded Burn model (kept private to the API boundary).
    model: CandidateScoringPolicy,
    /// State encoder carrying the artifact's normalization.
    state_encoder: StateEncoder,
}

impl PolicyArtifact {
    /// Load the canonical `best.bpk` checkpoint from a policy run directory.
    pub fn load(run_dir: &Path) -> Result<Self, PolicyArtifactError> {
        Self::load_checkpoint(run_dir, POLICY_BEST_CHECKPOINT)
    }

    /// Load a named checkpoint after validating the run manifest.
    pub fn load_checkpoint(run_dir: &Path, checkpoint: &str) -> Result<Self, PolicyArtifactError> {
        let manifest_path = run_dir.join(POLICY_MANIFEST_FILE);
        let text = fs::read_to_string(&manifest_path)
            .map_err(|err| PolicyArtifactError::io(&manifest_path, err))?;
        let manifest: PolicyManifest = serde_json::from_str(&text)
            .map_err(|err| PolicyArtifactError::json(&manifest_path, err))?;
        validate_manifest(&manifest, &manifest_path)?;

        let checkpoint_path = run_dir.join(checkpoint);
        if !checkpoint_path.is_file() {
            return Err(PolicyArtifactError::missing(&checkpoint_path));
        }
        let device = cpu_device();
        let mut model = build_policy(&manifest.model, &device)
            .map_err(|err| PolicyArtifactError::incompatible(&checkpoint_path, err.to_string()))?;
        load_policy_checkpoint(&mut model, &checkpoint_path).map_err(|err| {
            PolicyArtifactError::incompatible(
                &checkpoint_path,
                format!("checkpoint does not match the manifest architecture: {err}"),
            )
        })?;

        let state_encoder = StateEncoder::with_normalization(manifest.normalization.clone());
        Ok(Self {
            manifest,
            checkpoint: checkpoint.to_owned(),
            model,
            state_encoder,
        })
    }

    /// Load and cross-check the source autoencoder dataset.
    pub fn load_with_dataset(
        run_dir: &Path,
        dataset_dir: &Path,
    ) -> Result<Self, PolicyArtifactError> {
        let artifact = Self::load(run_dir)?;
        validate_dataset(&artifact.manifest, dataset_dir)?;
        Ok(artifact)
    }

    /// Score every candidate with one logit, in input order.
    ///
    /// State and candidate features are encoded internally. An empty list is
    /// rejected rather than padded.
    pub fn score_candidates(
        &self,
        view: &PublicGameView,
        candidates: &[GameAction],
    ) -> Result<Vec<f32>, PolicyArtifactError> {
        if candidates.is_empty() {
            return Err(PolicyArtifactError::EmptyCandidates);
        }
        let dense_state = self.state_encoder.encode_view(view).to_dense();
        let candidate_features = encode_candidates(candidates)?;
        Ok(self
            .model
            .score(&dense_state, &candidate_features, &cpu_device())?)
    }

    /// Return the highest-scoring candidate, or `None` for an empty list.
    pub fn choose_action(
        &self,
        view: &PublicGameView,
        candidates: &[GameAction],
    ) -> Result<Option<GameAction>, PolicyArtifactError> {
        if candidates.is_empty() {
            return Ok(None);
        }
        let scores = self.score_candidates(view, candidates)?;
        Ok(argmax(&scores).map(|index| candidates[index].clone()))
    }

    /// Encode candidates with this artifact's layout (useful for debugging).
    pub fn encode_candidates_for(
        &self,
        candidates: &[GameAction],
    ) -> Result<Vec<f32>, PolicyArtifactError> {
        Ok(encode_candidates(candidates)?)
    }
}

/// Validate a policy manifest against the canonical schema and model version.
pub fn validate_manifest(
    manifest: &PolicyManifest,
    path: &Path,
) -> Result<(), PolicyArtifactError> {
    let reject = |message: String| PolicyArtifactError::incompatible(path, message);

    if manifest.artifact_version != POLICY_ARTIFACT_VERSION {
        return Err(reject(format!(
            "artifact version {} != {POLICY_ARTIFACT_VERSION}",
            manifest.artifact_version
        )));
    }
    if manifest.model_version != POLICY_MODEL_VERSION {
        return Err(reject(format!(
            "model version {} != {POLICY_MODEL_VERSION}",
            manifest.model_version
        )));
    }
    if manifest.feature_schema_version != FeatureSchema::VERSION {
        return Err(reject(format!(
            "feature schema {} != {}",
            manifest.feature_schema_version,
            FeatureSchema::VERSION
        )));
    }
    if manifest.candidate_schema_version != CANDIDATE_SCHEMA_VERSION {
        return Err(reject(format!(
            "candidate schema {} != {}",
            manifest.candidate_schema_version, CANDIDATE_SCHEMA_VERSION
        )));
    }
    manifest
        .model
        .validate()
        .map_err(|err| reject(err.to_string()))?;
    if manifest.config.head_hidden != manifest.model.head_hidden {
        return Err(reject(format!(
            "config head {:?} != model head {:?}",
            manifest.config.head_hidden, manifest.model.head_hidden
        )));
    }
    let base = &manifest.base_encoder;
    if base.artifact_dir.as_os_str().is_empty() {
        return Err(reject("base encoder reference is empty".to_owned()));
    }
    if base.feature_schema_version != FeatureSchema::VERSION {
        return Err(reject(format!(
            "base encoder schema {} != {}",
            base.feature_schema_version,
            FeatureSchema::VERSION
        )));
    }
    if base.input_dim != INPUT_DIM {
        return Err(reject(format!(
            "base encoder input dimension {} != {INPUT_DIM}",
            base.input_dim
        )));
    }
    if base.latent_dim != manifest.model.latent_dim {
        return Err(reject(format!(
            "base encoder latent dimension {} != policy {}",
            base.latent_dim, manifest.model.latent_dim
        )));
    }
    if base.frozen != manifest.config.freeze_encoder {
        return Err(reject(
            "base encoder freeze flag disagrees with config".to_owned(),
        ));
    }
    if base.normalization != manifest.normalization {
        return Err(PolicyArtifactError::BaseEncoderNormalizationMismatch {
            base: base.normalization.clone(),
            expected: manifest.normalization.clone(),
            context: "policy",
        });
    }
    if !normalization_is_finite(&manifest.normalization) {
        return Err(reject(
            "normalization contains a non-finite value".to_owned(),
        ));
    }
    Ok(())
}

/// Normalization parameters used by the state encoder compiled into this build.
///
/// Inference artifacts must use these parameters: the policy head was trained
/// against latents produced with this normalization, so silently applying a
/// different one would feed out-of-distribution states to the model.
#[must_use]
pub fn compiled_normalization() -> Normalization {
    Normalization::default()
}

/// Reject a policy artifact whose normalization differs from the compiled state
/// encoder, with an actionable error naming both sides of the mismatch.
pub fn validate_compiled_normalization(
    manifest: &PolicyManifest,
    path: &Path,
) -> Result<(), PolicyArtifactError> {
    let compiled = compiled_normalization();
    if manifest.normalization != compiled {
        return Err(PolicyArtifactError::incompatible(
            path,
            format!(
                "artifact normalization {:?} != compiled encoder normalization {:?}; retrain the policy with the compiled feature schema",
                manifest.normalization, compiled
            ),
        ));
    }
    Ok(())
}

/// Cross-check a policy artifact against its source autoencoder dataset.
pub fn validate_dataset(
    manifest: &PolicyManifest,
    dataset_dir: &Path,
) -> Result<(), PolicyArtifactError> {
    let path = dataset_dir.join(MANIFEST_FILE);
    let text = fs::read_to_string(&path).map_err(|err| PolicyArtifactError::io(&path, err))?;
    let dataset: DatasetManifest =
        serde_json::from_str(&text).map_err(|err| PolicyArtifactError::json(&path, err))?;
    let reject = |message: String| PolicyArtifactError::incompatible(&path, message);

    if dataset.feature_schema_version != manifest.feature_schema_version {
        return Err(reject(format!(
            "dataset schema {} != policy schema {}",
            dataset.feature_schema_version, manifest.feature_schema_version
        )));
    }
    if dataset.dimension != manifest.model.state_dim {
        return Err(reject(format!(
            "dataset input dimension {} != policy {}",
            dataset.dimension, manifest.model.state_dim
        )));
    }
    if dataset.normalization != manifest.base_encoder.normalization {
        return Err(PolicyArtifactError::BaseEncoderNormalizationMismatch {
            base: manifest.base_encoder.normalization.clone(),
            expected: dataset.normalization.clone(),
            context: "dataset",
        });
    }
    if dataset.normalization != manifest.normalization {
        return Err(reject(format!(
            "dataset normalization {:?} != policy {:?}",
            dataset.normalization, manifest.normalization
        )));
    }
    if dataset.dataset_id != manifest.dataset_id {
        return Err(reject(format!(
            "dataset id {} != policy {}",
            dataset.dataset_id, manifest.dataset_id
        )));
    }
    Ok(())
}

/// Read a policy manifest from disk.
pub fn read_manifest(path: &Path) -> Result<PolicyManifest, PolicyArtifactError> {
    let text = fs::read_to_string(path).map_err(|err| PolicyArtifactError::io(path, err))?;
    serde_json::from_str(&text).map_err(|err| PolicyArtifactError::json(path, err))
}

/// Write a policy manifest to disk.
pub fn write_manifest_json(
    path: &Path,
    manifest: &PolicyManifest,
) -> Result<(), PolicyArtifactError> {
    let file = File::create(path).map_err(|err| PolicyArtifactError::io(path, err))?;
    let mut writer = BufWriter::new(file);
    serde_json::to_writer_pretty(&mut writer, manifest)
        .map_err(|err| PolicyArtifactError::json(path, err))?;
    writer
        .write_all(b"\n")
        .map_err(|err| PolicyArtifactError::io(path, err))?;
    writer
        .flush()
        .map_err(|err| PolicyArtifactError::io(path, err))
}

fn normalization_is_finite(normalization: &Normalization) -> bool {
    [
        normalization.max_round,
        normalization.max_target_score,
        normalization.max_blitz_count,
        normalization.max_wood_count,
        normalization.max_hand_count,
        normalization.max_post_count,
        normalization.max_dutch_pile_count,
        normalization.max_completed_piles,
        normalization.max_total_dutch_cards,
    ]
    .iter()
    .all(|value| value.is_finite() && *value > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_validation_and_defaults() {
        let default = PolicyTrainConfig::default();
        assert_eq!(default.epochs, 10);
        assert_eq!(default.batch_size, 32);
        assert!(default.validate().is_err(), "paths are required");
        let mut valid = default.clone();
        valid.raw = PathBuf::from("raw");
        valid.dataset = PathBuf::from("dataset");
        valid.base_encoder = PathBuf::from("base");
        valid.out = PathBuf::from("out");
        valid.validate().unwrap();
        valid.epochs = 0;
        assert!(matches!(
            valid.validate(),
            Err(PolicyTrainError::InvalidConfig(_))
        ));
    }

    /// Configs/manifests written before the `teacher` field existed must
    /// still deserialize, defaulting to the mixed recipe they were trained
    /// with.
    #[test]
    fn legacy_config_without_teacher_defaults_to_mixed() {
        let legacy = serde_json::to_string(&serde_json::json!({
            "raw": "raw",
            "dataset": "dataset",
            "base_encoder": "base",
            "out": "out",
            "epochs": 10,
            "batch_size": 32,
            "learning_rate": 0.001,
            "seed": 42,
            "head_hidden": [64],
            "freeze_encoder": false,
            "patience": null,
        }))
        .unwrap();
        let config: PolicyTrainConfig = serde_json::from_str(&legacy).unwrap();
        assert_eq!(config.teacher, TeacherSelection::Mixed);

        let pointy = legacy.replace(
            "\"patience\":null",
            "\"patience\":null,\"teacher\":\"pointy\"",
        );
        let config: PolicyTrainConfig = serde_json::from_str(&pointy).unwrap();
        assert_eq!(config.teacher, TeacherSelection::Pointy);
    }

    #[test]
    fn normalization_finite_check() {
        assert!(normalization_is_finite(&Normalization::default()));
        let bad = Normalization {
            max_round: f32::NAN,
            ..Normalization::default()
        };
        assert!(!normalization_is_finite(&bad));
    }
}
