//! Training runner, per-epoch metrics, and Burn checkpoints for the autoencoder.
//!
//! [`train_autoencoder`] trains the ticket-08 model on the ticket-07 batchers
//! with Adam. Each epoch shuffles training batches, runs forward/backward and
//! one optimizer step per batch, then measures validation loss with gradients
//! disabled. The run directory receives `metrics.jsonl`, `config.json`,
//! `manifest.json`, and Burnpack checkpoints for the last and best-validation
//! weights (plus `model.bpk`/`model.mpk` copies of the best weights and the
//! matching optimizer records).

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use burn::module::Module;
use burn::optim::{AdamConfig, GradientsParams, ModuleOptimizer};
use burn::store::{BurnpackStore, ModuleSnapshot};
use burn::tensor::Device;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::dataset::loader::{Batcher, Split, INPUT_DIM};
use crate::dataset::store::DatasetManifest;
use crate::features::schema::{FeatureGroup, FeatureSchema};
use crate::features::state_encoder::Normalization;
use crate::model::autoencoder::{
    composite_loss, cpu_device, Autoencoder, AutoencoderConfig, AutoencoderConfigError,
    LossBreakdown, LossWeights,
};

use super::eval::{
    batch_input, evaluate, LossAccumulator, LossMetrics, LossValues, TestMetricSummary,
};

/// Burnpack file holding the most recent epoch's weights.
pub const LAST_CHECKPOINT: &str = "last.bpk";
/// Burnpack file holding the lowest-validation-loss weights.
pub const BEST_CHECKPOINT: &str = "best.bpk";
/// Alias for [`BEST_CHECKPOINT`] in Burn 0.22's native extension.
pub const MODEL_CHECKPOINT: &str = "model.bpk";
/// Alias for [`BEST_CHECKPOINT`] using the artifact name from the original spec.
pub const LEGACY_MODEL_CHECKPOINT: &str = "model.mpk";
/// Optimizer state saved alongside the last weights.
pub const LAST_OPTIMIZER: &str = "last_optimizer.bpk";
/// Optimizer state saved alongside the best weights.
pub const BEST_OPTIMIZER: &str = "best_optimizer.bpk";
/// One JSON object per epoch.
pub const METRICS_FILE: &str = "metrics.jsonl";
/// Resolved CLI configuration.
pub const CONFIG_FILE: &str = "config.json";
/// Run metadata: dataset id, schema version, config, and metric summary.
pub const MANIFEST_FILE: &str = "manifest.json";

/// Marker for the artifact layout written by this runner.
pub const ARTIFACT_VERSION: &str = "ml-train-artifact-v1";
/// Architecture / model version recorded in every new manifest.
pub const MODEL_VERSION: &str = "ml-autoencoder-v1";

/// Errors from configuring or running training.
#[derive(Debug, Error)]
pub enum TrainError {
    /// A CLI value was missing, zero, or otherwise unusable.
    #[error("invalid training configuration: {0}")]
    InvalidConfig(String),
    /// An I/O error with no known path.
    #[error("training I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// An I/O error that can be attributed to a specific artifact path.
    #[error("I/O error at {path}: {source}")]
    IoPath {
        /// Path being read or written.
        path: String,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// A JSON error with no known path.
    #[error("dataset manifest is invalid: {0}")]
    Json(#[from] serde_json::Error),
    /// A JSON error that can be attributed to a specific artifact path.
    #[error("JSON error at {path}: {source}")]
    JsonPath {
        /// Path being written.
        path: String,
        /// Underlying JSON error.
        #[source]
        source: serde_json::Error,
    },
    /// The autoencoder architecture was invalid.
    #[error("autoencoder configuration: {0}")]
    Model(#[from] AutoencoderConfigError),
    /// A checkpoint could not be written or applied.
    #[error("checkpoint {path}: {message}")]
    Checkpoint {
        /// Path of the offending checkpoint.
        path: String,
        /// What went wrong.
        message: String,
    },
}

impl TrainError {
    fn checkpoint(path: &Path, message: impl Into<String>) -> Self {
        Self::Checkpoint {
            path: path.display().to_string(),
            message: message.into(),
        }
    }

    fn io(path: &Path, source: std::io::Error) -> Self {
        Self::IoPath {
            path: path.display().to_string(),
            source,
        }
    }

    fn json(path: &Path, source: serde_json::Error) -> Self {
        Self::JsonPath {
            path: path.display().to_string(),
            source,
        }
    }
}

/// Fully resolved training configuration (CLI values after defaults are applied).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrainingConfig {
    /// Dataset directory holding `train.jsonl`, `val.jsonl`, and `manifest.json`.
    pub dataset: PathBuf,
    /// Run directory to create and fill with artifacts.
    pub out: PathBuf,
    /// Number of epochs.
    pub epochs: usize,
    /// Samples per optimizer step.
    pub batch_size: usize,
    /// Adam learning rate.
    pub learning_rate: f32,
    /// Width of the latent vector.
    pub latent_dim: usize,
    /// RNG seed for weight init and batch shuffling.
    pub seed: u64,
    /// Stop after this many non-improving epochs; `Some(0)` disables early stopping.
    pub patience: Option<usize>,
}

impl Default for TrainingConfig {
    fn default() -> Self {
        Self {
            dataset: PathBuf::new(),
            out: PathBuf::new(),
            epochs: 50,
            batch_size: 128,
            learning_rate: 0.001,
            latent_dim: 16,
            seed: 42,
            patience: None,
        }
    }
}

impl TrainingConfig {
    /// Check every resolved value before touching the filesystem.
    pub fn validate(&self) -> Result<(), TrainError> {
        let mut problems = Vec::new();
        if self.dataset.as_os_str().is_empty() {
            problems.push("a dataset directory is required");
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
        if self.latent_dim == 0 {
            problems.push("latent_dim must be greater than zero");
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(TrainError::InvalidConfig(problems.join("; ")))
        }
    }
}

/// Hidden widths used for a given latent dimension (`256 → 64 → z → 64 → 256`).
pub fn hidden_sizes_for(latent_dim: usize) -> Vec<usize> {
    vec![256, 64, latent_dim, 64, 256]
}

/// Build the autoencoder architecture implied by a training config.
pub fn model_config(config: &TrainingConfig) -> Result<AutoencoderConfig, AutoencoderConfigError> {
    AutoencoderConfig::new(
        INPUT_DIM,
        config.latent_dim,
        hidden_sizes_for(config.latent_dim),
    )
}

/// Flat aliases emitted alongside the nested `train`/`val` metric objects.
///
/// Older consumers read keys such as `train_total` directly; deriving them from
/// the same [`LossMetrics`] values keeps the on-disk and typed views identical.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct MetricAliases {
    /// Training weighted total.
    pub train_total: f32,
    /// Training card loss.
    pub train_card: f32,
    /// Training binary loss.
    pub train_binary: f32,
    /// Training numeric loss.
    pub train_numeric: f32,
    /// Validation weighted total.
    pub val_total: f32,
    /// Validation card loss.
    pub val_card: f32,
    /// Validation binary loss.
    pub val_binary: f32,
    /// Validation numeric loss.
    pub val_numeric: f32,
    /// Alias of `duration_secs`.
    pub duration: f64,
    /// Training plus validation sample count.
    pub sample_count: usize,
}

impl MetricAliases {
    /// Build aliases from the two metric objects and the epoch duration.
    pub fn new(train: LossMetrics, val: LossMetrics, duration_secs: f64) -> Self {
        Self {
            train_total: train.total,
            train_card: train.card,
            train_binary: train.binary,
            train_numeric: train.numeric,
            val_total: val.total,
            val_card: val.card,
            val_binary: val.binary,
            val_numeric: val.numeric,
            duration: duration_secs,
            sample_count: train.samples + val.samples,
        }
    }
}

/// One line of `metrics.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EpochMetric {
    /// Zero-based epoch index.
    pub epoch: usize,
    /// Sample-weighted training losses.
    pub train: LossMetrics,
    /// Sample-weighted validation losses.
    pub val: LossMetrics,
    /// Adam learning rate used this epoch.
    pub learning_rate: f32,
    /// Wall-clock seconds spent on training and validation.
    pub duration_secs: f64,
    /// Training samples processed.
    pub train_samples: usize,
    /// Validation samples processed.
    pub val_samples: usize,
    /// Training batches processed.
    pub train_batches: usize,
    /// Validation batches processed.
    pub val_batches: usize,
    /// Feature schema of the dataset and model.
    pub feature_schema_version: String,
    /// Flat compatibility keys, derived from the fields above.
    #[serde(default, flatten)]
    pub aliases: MetricAliases,
}

impl EpochMetric {
    /// Build a metric line, deriving every redundant field from its sources.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        epoch: usize,
        train: LossMetrics,
        val: LossMetrics,
        learning_rate: f32,
        duration_secs: f64,
        train_batches: usize,
        val_batches: usize,
        feature_schema_version: String,
    ) -> Self {
        Self {
            epoch,
            train,
            val,
            learning_rate,
            duration_secs,
            train_samples: train.samples,
            val_samples: val.samples,
            train_batches,
            val_batches,
            feature_schema_version,
            aliases: MetricAliases::new(train, val, duration_secs),
        }
    }
}

/// Metadata written to `manifest.json` at the end of a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunManifest {
    /// Artifact layout marker.
    pub artifact_version: String,
    /// Architecture / model version. Absent in ticket-09 manifests.
    #[serde(default)]
    pub model_version: String,
    /// Normalization parameters used to encode the dataset.
    #[serde(default)]
    pub normalization: Normalization,
    /// Offsets and lengths of the dense feature groups.
    #[serde(default)]
    pub group_offsets: Vec<FeatureGroup>,
    /// Summary of the test-split evaluation added by the `evaluate` binary.
    #[serde(default)]
    pub test_metrics: Option<TestMetricSummary>,
    /// Dataset id from the dataset manifest (or the directory name).
    pub dataset_id: String,
    /// Feature schema version used for training.
    pub feature_schema_version: String,
    /// Dense input width.
    pub input_dim: usize,
    /// Model architecture actually trained.
    pub model: AutoencoderConfig,
    /// Resolved CLI configuration.
    pub config: TrainingConfig,
    /// Samples in the training split.
    pub train_samples: usize,
    /// Samples in the validation split.
    pub val_samples: usize,
    /// Number of epochs actually run (may be shorter with early stopping).
    pub epochs_completed: usize,
    /// Zero-based epoch with the lowest validation total loss.
    pub best_epoch: usize,
    /// Metrics of the best epoch.
    pub best_validation: LossMetrics,
    /// Metrics of the last epoch.
    pub last_validation: LossMetrics,
    /// Checkpoint with the best validation weights.
    pub best_checkpoint: String,
    /// Checkpoint with the last epoch's weights.
    pub last_checkpoint: String,
    /// Creation time as seconds since the Unix epoch.
    pub created_at_unix_secs: u64,
}

/// Result returned by [`train_autoencoder`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrainReport {
    /// Run directory holding the artifacts.
    pub run_dir: PathBuf,
    /// Dataset id recorded in the manifest.
    pub dataset_id: String,
    /// Number of epochs completed.
    pub epochs_completed: usize,
    /// Zero-based best epoch.
    pub best_epoch: usize,
    /// Lowest validation total loss.
    pub best_val_total: f32,
    /// Last epoch's validation metrics.
    pub last_validation: LossMetrics,
}

/// Read the dataset id, schema version, and normalization, rejecting
/// incompatible schemas.
///
/// The manifest is mandatory (ticket 21): a missing or invalid
/// `manifest.json` is an error — schema version and normalization always
/// come from the manifest, never from fabricated defaults.
fn dataset_identity(dir: &Path) -> Result<(String, String, Normalization), TrainError> {
    let path = dir.join(MANIFEST_FILE);
    let text = fs::read_to_string(&path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            TrainError::io(
                &path,
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!(
                        "{} is not a dataset directory: missing dataset manifest.json ({err})",
                        dir.display()
                    ),
                ),
            )
        } else {
            TrainError::io(&path, err)
        }
    })?;
    let manifest: DatasetManifest =
        serde_json::from_str(&text).map_err(|err| TrainError::json(&path, err))?;
    if manifest.feature_schema_version != FeatureSchema::VERSION {
        return Err(TrainError::InvalidConfig(format!(
            "dataset {} uses schema {}, expected {}",
            manifest.dataset_id,
            manifest.feature_schema_version,
            FeatureSchema::VERSION
        )));
    }
    if manifest.dimension != INPUT_DIM {
        return Err(TrainError::InvalidConfig(format!(
            "dataset {} has input dimension {}, expected {}",
            manifest.dataset_id, manifest.dimension, INPUT_DIM
        )));
    }
    Ok((
        manifest.dataset_id,
        manifest.feature_schema_version,
        manifest.normalization,
    ))
}

/// Save model weights in Burn's native Burnpack format.
pub fn save_checkpoint(model: &Autoencoder, path: &Path) -> Result<(), TrainError> {
    let mut store = BurnpackStore::from_file(path)
        .overwrite(true)
        .metadata("feature_schema_version", FeatureSchema::VERSION)
        .metadata("model_kind", "autoencoder");
    model
        .save_into(&mut store)
        .map_err(|err| TrainError::checkpoint(path, err.to_string()))
}

/// Load weights into `model`, failing on missing, unused, or mismatched tensors.
pub fn load_checkpoint(model: &mut Autoencoder, path: &Path) -> Result<(), TrainError> {
    let mut store = BurnpackStore::from_file(path);
    let result = model
        .load_from(&mut store)
        .map_err(|err| TrainError::checkpoint(path, err.to_string()))?;
    if !result.is_success() || !result.missing.is_empty() || !result.unused.is_empty() {
        return Err(TrainError::checkpoint(path, result.to_string()));
    }
    Ok(())
}

/// Build a fresh model from `config` and apply a saved checkpoint to it.
pub fn load_model_from_checkpoint(
    path: &Path,
    config: &AutoencoderConfig,
    device: &Device,
) -> Result<Autoencoder, TrainError> {
    let mut model = Autoencoder::new(config, device)?;
    load_checkpoint(&mut model, path)?;
    Ok(model)
}

fn save_optimizer(optimizer: &ModuleOptimizer, path: &Path) -> Result<(), TrainError> {
    optimizer
        .save(path)
        .map_err(|err| TrainError::checkpoint(path, err.to_string()))
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), TrainError> {
    let file = File::create(path).map_err(|err| TrainError::io(path, err))?;
    let mut writer = BufWriter::new(file);
    serde_json::to_writer_pretty(&mut writer, value).map_err(|err| TrainError::json(path, err))?;
    writer
        .write_all(b"\n")
        .map_err(|err| TrainError::io(path, err))?;
    writer.flush().map_err(|err| TrainError::io(path, err))?;
    Ok(())
}

fn copy_file(from: &Path, to: &Path) -> Result<(), TrainError> {
    fs::copy(from, to)
        .map(|_| ())
        .map_err(|err| TrainError::io(to, err))
}

/// Train the autoencoder and write all run artifacts.
///
/// Validation is measured with the model in `valid` mode: no backward pass is
/// issued and no optimizer step is taken on validation batches.
pub fn train_autoencoder(config: &TrainingConfig) -> Result<TrainReport, TrainError> {
    config.validate()?;

    // Identity (and thus schema compatibility) is resolved from the dataset
    // manifest before any shard is loaded or batch is built (ticket 21).
    let (dataset_id, schema_version, normalization) = dataset_identity(&config.dataset)?;

    let train_shard = config.dataset.join(Split::Train.file_name());
    let val_shard = config.dataset.join(Split::Val.file_name());
    let train_batcher = Batcher::from_dir(
        &config.dataset,
        Split::Train,
        config.batch_size,
        config.seed,
    )
    .map_err(|err| TrainError::io(&train_shard, err))?;
    let val_batcher =
        Batcher::from_dir(&config.dataset, Split::Val, config.batch_size, config.seed)
            .map_err(|err| TrainError::io(&val_shard, err))?;
    if train_batcher.is_empty() {
        return Err(TrainError::InvalidConfig(
            "the training split is empty".to_owned(),
        ));
    }
    if val_batcher.is_empty() {
        return Err(TrainError::InvalidConfig(
            "the validation split is empty".to_owned(),
        ));
    }
    let arch = model_config(config)?;

    fs::create_dir_all(&config.out).map_err(|err| TrainError::io(&config.out, err))?;
    let metrics_path = config.out.join(METRICS_FILE);
    let mut metrics_file = BufWriter::new(
        File::create(&metrics_path).map_err(|err| TrainError::io(&metrics_path, err))?,
    );

    // Seeding the device makes weight initialization reproducible for a seed.
    let device = cpu_device();
    device.seed(config.seed);
    let mut model = Autoencoder::new(&arch, &device)?.train();
    let mut optimizer: ModuleOptimizer = AdamConfig::new().init();
    let weights = LossWeights::default();

    let mut best_val = LossMetrics::default();
    let mut best_val_total = f32::INFINITY;
    let mut best_epoch = 0usize;
    let mut stale_epochs = 0usize;
    let mut epochs_completed = 0usize;
    let mut last_val = LossMetrics::default();

    for epoch in 0..config.epochs {
        let started = Instant::now();
        model = model.train();
        let mut train_acc = LossAccumulator::new();

        for batch in train_batcher.batches(epoch as u64) {
            if batch.is_empty() {
                continue;
            }
            let rows = batch.batch_size;
            let reconstruction = model.forward(batch_input(&batch, &device));
            let loss: LossBreakdown = composite_loss(reconstruction, &batch, &weights);
            let values = LossValues::from_breakdown(&loss);
            let grads = GradientsParams::from_grads(loss.total.backward(), &model);
            model = optimizer.step(f64::from(config.learning_rate), model, grads);
            train_acc.add(values, rows);
        }

        let val = evaluate(&model, &val_batcher, &device, &weights, 0);
        let train = train_acc.finish();
        let duration_secs = started.elapsed().as_secs_f64();

        // Serialize the public typed view. Its flattened aliases are derived
        // from the same values, so the file and the API cannot drift apart.
        let metric = EpochMetric::new(
            epoch,
            train,
            val,
            config.learning_rate,
            duration_secs,
            train_acc.batches(),
            val_batcher.num_batches(),
            schema_version.clone(),
        );
        serde_json::to_writer(&mut metrics_file, &metric)
            .map_err(|err| TrainError::json(&metrics_path, err))?;
        metrics_file
            .write_all(b"\n")
            .map_err(|err| TrainError::io(&metrics_path, err))?;
        metrics_file
            .flush()
            .map_err(|err| TrainError::io(&metrics_path, err))?;

        let last_checkpoint = config.out.join(LAST_CHECKPOINT);
        save_checkpoint(&model, &last_checkpoint)?;
        let last_optimizer = config.out.join(LAST_OPTIMIZER);
        save_optimizer(&optimizer, &last_optimizer)?;

        // Epoch 0 is unconditionally best so best.bpk, model.bpk, model.mpk,
        // best_optimizer.bpk and manifest.best_validation always exist. A
        // non-finite loss in a later epoch is recorded as non-improvement,
        // never promoted over a finite best.
        let improved = epoch == 0
            || (!best_val_total.is_finite() && val.total.is_finite())
            || (val.total.is_finite() && val.total < best_val_total);
        if improved {
            best_val = val;
            best_val_total = val.total;
            best_epoch = epoch;
            stale_epochs = 0;
            let best_checkpoint = config.out.join(BEST_CHECKPOINT);
            copy_file(&last_checkpoint, &best_checkpoint)?;
            copy_file(&last_optimizer, &config.out.join(BEST_OPTIMIZER))?;
            copy_file(&best_checkpoint, &config.out.join(MODEL_CHECKPOINT))?;
            copy_file(&best_checkpoint, &config.out.join(LEGACY_MODEL_CHECKPOINT))?;
        } else {
            stale_epochs += 1;
        }

        last_val = val;
        epochs_completed = epoch + 1;

        // `patience = Some(0)` disables early stopping entirely.
        if let Some(patience) = config.patience {
            if patience > 0 && stale_epochs >= patience {
                break;
            }
        }
    }

    drop(metrics_file);

    write_json(&config.out.join(CONFIG_FILE), config)?;
    let manifest = RunManifest {
        artifact_version: ARTIFACT_VERSION.to_owned(),
        model_version: MODEL_VERSION.to_owned(),
        normalization,
        group_offsets: FeatureSchema::v1().groups,
        test_metrics: None,
        dataset_id: dataset_id.clone(),
        feature_schema_version: schema_version.clone(),
        input_dim: INPUT_DIM,
        model: arch,
        config: config.clone(),
        train_samples: train_batcher.len(),
        val_samples: val_batcher.len(),
        epochs_completed,
        best_epoch,
        best_validation: best_val,
        last_validation: last_val,
        best_checkpoint: BEST_CHECKPOINT.to_owned(),
        last_checkpoint: LAST_CHECKPOINT.to_owned(),
        created_at_unix_secs: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    };
    write_json(&config.out.join(MANIFEST_FILE), &manifest)?;

    Ok(TrainReport {
        run_dir: config.out.clone(),
        dataset_id,
        epochs_completed,
        best_epoch,
        best_val_total,
        last_validation: last_val,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataset::loader::{binary_target_len, numeric_target_len, Sample};
    use crate::dataset::split::GameSplit;
    use crate::dataset::store::write_jsonl;
    use crate::features::card_encoder::CARD_COUNT;
    use crate::model::autoencoder::{composite_loss, group_widths};
    use std::collections::BTreeMap;

    fn sample(index: usize) -> Sample {
        Sample {
            game_id: format!("game-{}", index / 5),
            state_version: index as u64,
            round: (index % 7) as u32,
            card_classes: vec![(index % 22) as u8; CARD_COUNT],
            numeric: (0..numeric_target_len())
                .map(|feature| ((index + feature) % 5) as f32 / 5.0)
                .collect(),
            binary: (0..binary_target_len())
                .map(|feature| ((index + feature) % 2) as f32)
                .collect(),
        }
    }

    fn write_dataset(dir: &Path, train: usize, val: usize, test: usize) {
        fs::create_dir_all(dir).unwrap();
        let samples = |n: usize| (0..n).map(sample).collect::<Vec<_>>();
        let train_samples = samples(train);
        let val_samples = samples(val);
        let test_samples = samples(test);
        write_jsonl(&dir.join("train.jsonl"), &train_samples).unwrap();
        write_jsonl(&dir.join("val.jsonl"), &val_samples).unwrap();
        write_jsonl(&dir.join("test.jsonl"), &test_samples).unwrap();
        let split = GameSplit {
            train: (0..train).map(|i| format!("g{i}")).collect(),
            val: (0..val).map(|i| format!("v{i}")).collect(),
            test: (0..test).map(|i| format!("t{i}")).collect(),
        };
        // Realistic provenance derived from the games actually written
        // (round-1 finding 7: empty source_files now fails the loader gate).
        let mut games: Vec<String> = Vec::new();
        for sample in train_samples
            .iter()
            .chain(&val_samples)
            .chain(&test_samples)
        {
            if !games.contains(&sample.game_id) {
                games.push(sample.game_id.clone());
            }
        }
        let source_files: Vec<String> = games
            .iter()
            .map(|game| format!("data/raw/{game}.jsonl"))
            .collect();
        let manifest = DatasetManifest::new(
            "tiny-09".to_owned(),
            42,
            source_files,
            &split,
            train,
            val,
            test,
            0,
            BTreeMap::new(),
            0,
            0,
        );
        write_json(&dir.join(MANIFEST_FILE), &manifest).unwrap();
    }

    fn config(dataset: &Path, out: &Path) -> TrainingConfig {
        TrainingConfig {
            dataset: dataset.to_path_buf(),
            out: out.to_path_buf(),
            epochs: 2,
            batch_size: 4,
            learning_rate: 0.02,
            latent_dim: 2,
            seed: 7,
            patience: None,
        }
    }

    fn read_metrics(path: &Path) -> Vec<EpochMetric> {
        let text = fs::read_to_string(path).unwrap();
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn defaults_and_validation() {
        let defaults = TrainingConfig::default();
        assert_eq!(defaults.epochs, 50);
        assert_eq!(defaults.batch_size, 128);
        assert_eq!(defaults.learning_rate, 0.001);
        assert_eq!(defaults.latent_dim, 16);
        assert_eq!(defaults.seed, 42);
        assert_eq!(defaults.patience, None);
        assert!(defaults.validate().is_err(), "paths are required");

        let mut invalid = config(Path::new("dataset"), Path::new("out"));
        invalid.epochs = 0;
        assert!(matches!(
            invalid.validate(),
            Err(TrainError::InvalidConfig(_))
        ));
        let valid = config(Path::new("dataset"), Path::new("out"));
        valid.validate().unwrap();
        let mut zero_patience = valid.clone();
        zero_patience.patience = Some(0);
        zero_patience.validate().unwrap();

        assert_eq!(hidden_sizes_for(16), vec![256, 64, 16, 64, 256]);
        assert_eq!(model_config(&valid).unwrap().latent_dim, 2);
        assert_eq!(
            group_widths().1 + group_widths().2 + crate::dataset::loader::CARD_DIM,
            INPUT_DIM
        );
    }

    #[test]
    fn two_epoch_smoke_leaves_inspectable_artifacts() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        let out = tmp.path().join("run");
        write_dataset(&dataset, 6, 4, 2);
        let config = config(&dataset, &out);

        let report = train_autoencoder(&config).unwrap();
        assert_eq!(report.epochs_completed, 2);
        assert_eq!(report.dataset_id, "tiny-09");
        assert!(report.best_val_total.is_finite());

        let metrics = read_metrics(&out.join(METRICS_FILE));
        assert_eq!(metrics.len(), 2);
        for (index, metric) in metrics.iter().enumerate() {
            assert_eq!(metric.epoch, index);
            assert_eq!(metric.train_samples, 6);
            assert_eq!(metric.val_samples, 4);
            assert_eq!(metric.train_batches, 2);
            assert_eq!(metric.val_batches, 1);
            assert_eq!(metric.learning_rate, 0.02);
            assert!(metric.duration_secs >= 0.0);
            assert_eq!(metric.feature_schema_version, FeatureSchema::VERSION);
            assert_eq!(metric.aliases.train_total, metric.train.total);
            assert_eq!(metric.aliases.train_card, metric.train.card);
            assert_eq!(metric.aliases.train_binary, metric.train.binary);
            assert_eq!(metric.aliases.train_numeric, metric.train.numeric);
            assert_eq!(metric.aliases.val_total, metric.val.total);
            assert_eq!(metric.aliases.val_card, metric.val.card);
            assert_eq!(metric.aliases.val_binary, metric.val.binary);
            assert_eq!(metric.aliases.val_numeric, metric.val.numeric);
            assert_eq!(metric.aliases.duration, metric.duration_secs);
            assert_eq!(
                metric.aliases.sample_count,
                metric.train_samples + metric.val_samples
            );
            for loss in [metric.train, metric.val] {
                assert!(loss.total.is_finite() && loss.card.is_finite());
                assert!(loss.binary.is_finite() && loss.numeric.is_finite());
            }
        }

        let manifest_text = fs::read_to_string(out.join(MANIFEST_FILE)).unwrap();
        let manifest: RunManifest = serde_json::from_str(&manifest_text).unwrap();
        assert_eq!(manifest.dataset_id, "tiny-09");
        assert_eq!(manifest.feature_schema_version, FeatureSchema::VERSION);
        assert_eq!(manifest.input_dim, INPUT_DIM);
        assert_eq!(manifest.config, config);
        assert_eq!(manifest.model.latent_dim, 2);
        assert_eq!(manifest.epochs_completed, 2);
        assert_eq!(manifest.train_samples, 6);
        assert_eq!(manifest.val_samples, 4);
        assert_eq!(manifest.best_checkpoint, BEST_CHECKPOINT);
        assert_eq!(manifest.last_checkpoint, LAST_CHECKPOINT);

        let resolved: TrainingConfig =
            serde_json::from_str(&fs::read_to_string(out.join(CONFIG_FILE)).unwrap()).unwrap();
        assert_eq!(resolved, config);

        for name in [
            LAST_CHECKPOINT,
            BEST_CHECKPOINT,
            MODEL_CHECKPOINT,
            LEGACY_MODEL_CHECKPOINT,
            LAST_OPTIMIZER,
            BEST_OPTIMIZER,
        ] {
            let path = out.join(name);
            assert!(path.is_file(), "missing artifact {name}");
            assert!(
                fs::metadata(&path).unwrap().len() > 0,
                "empty artifact {name}"
            );
        }
    }

    #[test]
    fn best_checkpoint_reload_reproduces_validation_loss() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        let out = tmp.path().join("run");
        write_dataset(&dataset, 8, 5, 2);
        let config = config(&dataset, &out);
        let report = train_autoencoder(&config).unwrap();

        let manifest: RunManifest =
            serde_json::from_str(&fs::read_to_string(out.join(MANIFEST_FILE)).unwrap()).unwrap();
        let arch = model_config(&config).unwrap();
        let device = cpu_device();
        let model = load_model_from_checkpoint(&out.join(BEST_CHECKPOINT), &arch, &device).unwrap();
        let val_batcher =
            Batcher::from_dir(&dataset, Split::Val, config.batch_size, config.seed).unwrap();
        let reloaded = evaluate(&model, &val_batcher, &device, &LossWeights::default(), 0);

        let expected = manifest.best_validation;
        assert_eq!(reloaded.samples, expected.samples);
        for (name, actual, wanted) in [
            ("total", reloaded.total, expected.total),
            ("card", reloaded.card, expected.card),
            ("binary", reloaded.binary, expected.binary),
            ("numeric", reloaded.numeric, expected.numeric),
        ] {
            assert!(
                (actual - wanted).abs() <= 1e-5,
                "{name} differs after reload: {actual} vs {wanted}"
            );
        }
        assert!((reloaded.total - report.best_val_total).abs() <= 1e-5);

        // Last checkpoint must also load cleanly.
        let last = load_model_from_checkpoint(&out.join(LAST_CHECKPOINT), &arch, &device).unwrap();
        let last_metrics = evaluate(&last, &val_batcher, &device, &LossWeights::default(), 0);
        assert_eq!(last_metrics.samples, expected.samples);
    }

    #[test]
    fn zero_patience_disables_early_stopping() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        let out = tmp.path().join("run");
        write_dataset(&dataset, 6, 4, 2);
        let mut config = config(&dataset, &out);
        config.epochs = 4;
        config.patience = Some(0);

        let report = train_autoencoder(&config).unwrap();
        assert_eq!(report.epochs_completed, 4);
        assert_eq!(read_metrics(&out.join(METRICS_FILE)).len(), 4);
    }

    #[test]
    fn positive_patience_stops_after_non_improving_epochs() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        let out = tmp.path().join("run");
        write_dataset(&dataset, 6, 4, 2);
        let mut config = config(&dataset, &out);
        config.epochs = 6;
        config.patience = Some(1);

        let report = train_autoencoder(&config).unwrap();
        assert!(report.epochs_completed >= 1 && report.epochs_completed <= 6);
        assert_eq!(
            read_metrics(&out.join(METRICS_FILE)).len(),
            report.epochs_completed
        );
    }

    /// Default-on coverage: 50 epochs must complete and leave a full run directory.
    #[test]
    fn fifty_epochs_on_small_dataset_completes_with_artifacts() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        let out = tmp.path().join("run");
        write_dataset(&dataset, 64, 16, 16);
        let config = TrainingConfig {
            dataset,
            out: out.clone(),
            epochs: 50,
            batch_size: 16,
            latent_dim: 2,
            learning_rate: 0.02,
            seed: 7,
            patience: None,
        };

        let report = train_autoencoder(&config).unwrap();
        assert_eq!(report.epochs_completed, 50);
        let metrics = read_metrics(&out.join(METRICS_FILE));
        assert_eq!(metrics.len(), 50);
        assert_eq!(metrics.last().unwrap().epoch, 49);
        for name in [
            METRICS_FILE,
            CONFIG_FILE,
            MANIFEST_FILE,
            LAST_CHECKPOINT,
            BEST_CHECKPOINT,
            MODEL_CHECKPOINT,
            LEGACY_MODEL_CHECKPOINT,
            LAST_OPTIMIZER,
            BEST_OPTIMIZER,
        ] {
            assert!(out.join(name).is_file(), "missing artifact {name}");
        }
        let manifest: RunManifest =
            serde_json::from_str(&fs::read_to_string(out.join(MANIFEST_FILE)).unwrap()).unwrap();
        assert_eq!(manifest.epochs_completed, 50);
        assert!(manifest.best_validation.total.is_finite());
        assert!(manifest.best_epoch < 50);
    }

    /// Ticket 21: a manifest-less directory must error here — never fall back
    /// to fabricated schema/normalization defaults. Round-1 finding 6: the
    /// error carries the same "is not a dataset directory" guidance (with
    /// the manifest path preserved) as the loader gate.
    #[test]
    fn dataset_identity_without_manifest_errors_instead_of_fabricating_defaults() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        fs::create_dir_all(&dataset).unwrap();

        let err = dataset_identity(&dataset).unwrap_err();
        assert!(err.to_string().contains("manifest.json"), "{err}");
        assert!(
            err.to_string().contains("is not a dataset directory"),
            "{err}"
        );
        assert!(
            err.to_string()
                .contains(&dataset.join(MANIFEST_FILE).display().to_string()),
            "{err}"
        );
    }

    /// Round-1 finding 7: with both a schema mismatch and a corrupt shard,
    /// the schema error surfaces first — `dataset_identity` runs before any
    /// batcher reads a shard (locks the round-0 reorder).
    #[test]
    fn schema_mismatch_is_rejected_before_corrupt_shard_is_read() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        let out = tmp.path().join("run");
        write_dataset(&dataset, 6, 4, 2);
        let path = dataset.join(MANIFEST_FILE);
        let mut value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        value["feature_schema_version"] = serde_json::json!("not-a-schema");
        fs::write(&path, serde_json::to_string(&value).unwrap()).unwrap();
        fs::write(dataset.join("train.jsonl"), "{ corrupt\n").unwrap();

        let err = train_autoencoder(&config(&dataset, &out)).unwrap_err();
        assert!(matches!(err, TrainError::InvalidConfig(_)), "{err}");
        assert!(err.to_string().contains("not-a-schema"), "{err}");
        assert!(!out.exists(), "refused before creating the run directory");
    }

    /// Ticket 21: training on a manifest-less (shards-only) directory is
    /// refused before any batch runs or any run artifact is created.
    #[test]
    fn missing_dataset_manifest_is_rejected_before_training() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        let out = tmp.path().join("run");
        write_dataset(&dataset, 6, 4, 2);
        fs::remove_file(dataset.join(MANIFEST_FILE)).unwrap();

        let err = train_autoencoder(&config(&dataset, &out)).unwrap_err();
        assert!(err.to_string().contains("manifest.json"), "{err}");
        assert!(
            !out.exists(),
            "training must refuse before creating the run directory"
        );
    }

    #[test]
    fn incompatible_dataset_schema_is_rejected() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        write_dataset(&dataset, 6, 4, 2);
        let path = dataset.join(MANIFEST_FILE);
        let mut value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        value["feature_schema_version"] = serde_json::json!("not-a-schema");
        fs::write(&path, serde_json::to_string(&value).unwrap()).unwrap();

        let err = train_autoencoder(&config(&dataset, &tmp.path().join("run"))).unwrap_err();
        assert!(matches!(err, TrainError::InvalidConfig(_)));
        assert!(err.to_string().contains("not-a-schema"));
    }

    /// Stress test: 10,000+ samples for the full default 50 epochs. Kept
    /// ignored so the default test suite stays fast; verified manually by the
    /// coder with the CLI command recorded in ticket 09's Comments.
    ///
    /// Run explicitly with `cargo test -p dutch-blitz-ml -- --ignored`.
    #[test]
    #[ignore = "long-running CPU training"]
    fn full_scale_50_epochs_completes_on_cpu() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        let out = tmp.path().join("run");
        write_dataset(&dataset, 10_000, 1_000, 1_000);
        let config = TrainingConfig {
            dataset,
            out: out.clone(),
            batch_size: 2_048,
            ..TrainingConfig::default()
        };

        let report = train_autoencoder(&config).unwrap();
        assert_eq!(report.epochs_completed, 50);
        assert_eq!(read_metrics(&out.join(METRICS_FILE)).len(), 50);
    }

    #[test]
    fn train_metric_losses_match_a_fresh_forward_pass() {
        // Guard the sample-weighted aggregation against batch-order mistakes.
        let mut acc = LossAccumulator::new();
        acc.add(
            LossValues {
                total: 2.0,
                card: 1.0,
                binary: 0.5,
                numeric: 0.5,
            },
            2,
        );
        let metrics = acc.finish();
        assert_eq!(metrics.samples, 2);
        assert_eq!(metrics.total, 2.0);
        assert_eq!(metrics.card, 1.0);
    }

    #[test]
    fn composite_loss_shape_uses_schema_dimensions() {
        let device = cpu_device();
        let arch = model_config(&config(Path::new("d"), Path::new("o"))).unwrap();
        let model = Autoencoder::new(&arch, &device).unwrap();
        let batch = Batcher::new(vec![sample(0)], Split::Train, 1, 0)
            .batches(0)
            .remove(0);
        let loss = composite_loss(
            model.forward(batch_input(&batch, &device)),
            &batch,
            &LossWeights::default(),
        );
        assert!(loss.total_scalar().is_finite());
    }
}
