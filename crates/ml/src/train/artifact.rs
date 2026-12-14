//! Self-contained artifact loading and evaluation persistence (ticket 10).
//!
//! A [`RunManifest`] plus the Burnpack checkpoint in `artifacts/<run>/` is
//! enough to rebuild the model. [`Artifact::load`] validates every contract a
//! consumer depends on — feature schema version, input/latent dimensions,
//! segment layout, and normalization — before any weight is read, so an
//! incompatible artifact fails with a specific error rather than producing
//! silently wrong reconstructions.
//!
//! Evaluation results (`eval.json`) and encoder-only latents (`latent.csv`)
//! are written into the same run directory.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use burn::module::Module;
use burn::tensor::{Tensor, TensorData};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::dataset::loader::{Sample, INPUT_DIM};
use crate::dataset::store::DatasetManifest;
use crate::features::schema::FeatureSchema;
use crate::model::autoencoder::{cpu_device, Autoencoder};

use super::eval::{tensor_f32_data, EvalMetrics, LatentRow, TensorDataError, TestMetricSummary};
use super::runner::{
    load_model_from_checkpoint, RunManifest, BEST_CHECKPOINT, MANIFEST_FILE, MODEL_VERSION,
};

/// Evaluation record written to `eval.json`.
pub const EVAL_FILE: &str = "eval.json";
/// Encoder-only latent vectors written to `latent.csv`.
pub const LATENT_FILE: &str = "latent.csv";

/// Errors from loading or persisting an artifact.
#[derive(Debug, Error)]
pub enum ArtifactError {
    /// A file could not be read or written.
    #[error("artifact I/O at {path}: {source}")]
    Io {
        /// Path being accessed.
        path: String,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// A JSON file could not be parsed or written.
    #[error("artifact JSON at {path}: {source}")]
    Json {
        /// Path being accessed.
        path: String,
        /// Underlying JSON error.
        #[source]
        source: serde_json::Error,
    },
    /// A required artifact file is absent.
    #[error("missing artifact file: {path}")]
    Missing {
        /// Path that was expected.
        path: String,
    },
    /// The manifest or dataset is incompatible with this build.
    #[error("incompatible artifact at {path}: {message}")]
    Incompatible {
        /// Path whose contents were rejected.
        path: String,
        /// Why it was rejected.
        message: String,
    },
    /// A model output could not be read with the expected element type.
    #[error("artifact tensor data: {0}")]
    TensorData(#[from] TensorDataError),
}

impl ArtifactError {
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

/// Serialized `eval.json`: the full evaluation plus its provenance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalRecord {
    /// Artifact layout marker copied from the manifest.
    pub artifact_version: String,
    /// Architecture / model version.
    pub model_version: String,
    /// Dataset id evaluated.
    pub dataset_id: String,
    /// Feature schema version.
    pub feature_schema_version: String,
    /// Split evaluated (`test`).
    pub split: String,
    /// Checkpoint the model was loaded from.
    pub checkpoint: String,
    /// Batch-order seed.
    pub seed: u64,
    /// Batch size used.
    pub batch_size: usize,
    /// Full metric breakdown.
    pub metrics: EvalMetrics,
    /// Creation time as seconds since the Unix epoch.
    pub created_at_unix_secs: u64,
}

impl EvalRecord {
    /// Build an evaluation record from a validated artifact and its metrics.
    pub fn new(artifact: &Artifact, checkpoint: &str, metrics: EvalMetrics) -> Self {
        Self {
            artifact_version: artifact.manifest.artifact_version.clone(),
            model_version: artifact.manifest.model_version.clone(),
            dataset_id: artifact.manifest.dataset_id.clone(),
            feature_schema_version: artifact.manifest.feature_schema_version.clone(),
            split: metrics.split.clone(),
            checkpoint: checkpoint.to_owned(),
            seed: metrics.seed,
            batch_size: metrics.batch_size,
            metrics,
            created_at_unix_secs: unix_seconds(),
        }
    }
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// A validated, loadable model artifact.
#[derive(Debug)]
pub struct Artifact {
    /// The manifest that was validated.
    pub manifest: RunManifest,
    /// Checkpoint filename actually loaded into [`Self::model`].
    pub checkpoint: String,
    /// Model with the requested checkpoint's weights applied.
    pub model: Autoencoder,
}

impl Artifact {
    /// Load the canonical `best.bpk` checkpoint from `run_dir`.
    pub fn load(run_dir: &Path) -> Result<Self, ArtifactError> {
        Self::load_checkpoint(run_dir, BEST_CHECKPOINT)
    }

    /// Load a named checkpoint after validating the run manifest.
    pub fn load_checkpoint(run_dir: &Path, checkpoint: &str) -> Result<Self, ArtifactError> {
        let manifest_path = run_dir.join(MANIFEST_FILE);
        let text = fs::read_to_string(&manifest_path)
            .map_err(|err| ArtifactError::io(&manifest_path, err))?;
        let manifest: RunManifest =
            serde_json::from_str(&text).map_err(|err| ArtifactError::json(&manifest_path, err))?;
        validate_manifest(&manifest, &manifest_path)?;

        let checkpoint_path = run_dir.join(checkpoint);
        if !checkpoint_path.is_file() {
            return Err(ArtifactError::missing(&checkpoint_path));
        }
        let model = load_model_from_checkpoint(&checkpoint_path, &manifest.model, &cpu_device())
            .map_err(|err| {
                ArtifactError::incompatible(
                    &checkpoint_path,
                    format!("checkpoint does not match the manifest architecture: {err}"),
                )
            })?;
        Ok(Self {
            manifest,
            checkpoint: checkpoint.to_owned(),
            model,
        })
    }

    /// Load the canonical `best.bpk` checkpoint and cross-check the dataset.
    ///
    /// The dataset manifest must agree on schema, input dimension, dataset id,
    /// and normalization; this catches runs evaluated against the wrong data.
    pub fn load_with_dataset(run_dir: &Path, dataset_dir: &Path) -> Result<Self, ArtifactError> {
        Self::load_with_dataset_and_checkpoint(run_dir, dataset_dir, BEST_CHECKPOINT)
    }

    /// Load a named checkpoint and cross-check the source dataset.
    ///
    /// The dataset normalization (which may legitimately differ from the schema
    /// defaults) is compared with the manifest's recorded normalization here,
    /// so a run trained on a custom-normalized dataset remains loadable.
    pub fn load_with_dataset_and_checkpoint(
        run_dir: &Path,
        dataset_dir: &Path,
        checkpoint: &str,
    ) -> Result<Self, ArtifactError> {
        let artifact = Self::load_checkpoint(run_dir, checkpoint)?;
        validate_dataset(&artifact.manifest, dataset_dir)?;
        Ok(artifact)
    }

    /// Run the encoder only and return the latent vector for `sample`.
    pub fn encode(&self, sample: &Sample) -> Result<Vec<f32>, ArtifactError> {
        let device = cpu_device();
        let input =
            Tensor::<2>::from_data(TensorData::new(sample.to_dense(), [1, INPUT_DIM]), &device);
        let valid = self.model.valid();
        let latent = valid.encode(input);
        Ok(tensor_f32_data(latent, "artifact encode")?)
    }

    /// Reconstruct one sample with the decoder.
    pub fn reconstruct(&self, sample: &Sample) -> Result<Vec<f32>, ArtifactError> {
        let device = cpu_device();
        let input =
            Tensor::<2>::from_data(TensorData::new(sample.to_dense(), [1, INPUT_DIM]), &device);
        let valid = self.model.valid();
        let output = valid.forward(input);
        Ok(tensor_f32_data(output, "artifact reconstruct")?)
    }

    /// Reconstruct several samples in one batch.
    pub fn reconstruct_batch(&self, samples: &[Sample]) -> Result<Vec<Vec<f32>>, ArtifactError> {
        let device = cpu_device();
        let mut inputs = Vec::with_capacity(samples.len() * INPUT_DIM);
        for sample in samples {
            inputs.extend_from_slice(&sample.to_dense());
        }
        let input =
            Tensor::<2>::from_data(TensorData::new(inputs, [samples.len(), INPUT_DIM]), &device);
        let valid = self.model.valid();
        let output = valid.forward(input);
        Ok(tensor_f32_data(output, "artifact reconstruct batch")?
            .chunks(INPUT_DIM)
            .map(<[f32]>::to_vec)
            .collect())
    }
}

/// Validate a manifest against the canonical feature schema.
///
/// Feature schema v1 fixes the group layout and dimensions. Normalization is
/// dataset-derived metadata and is deliberately *not* checked against the
/// schema defaults here: [`validate_dataset`] compares it with the source
/// dataset instead, so custom-normalized datasets stay loadable. Fields new in
/// ticket 10 default to empty for ticket-09 manifests, which are accepted as
/// legacy artifacts.
pub fn validate_manifest(manifest: &RunManifest, path: &Path) -> Result<(), ArtifactError> {
    let reject = |message: String| ArtifactError::incompatible(path, message);

    if manifest.feature_schema_version != FeatureSchema::VERSION {
        return Err(reject(format!(
            "feature schema {} != {}",
            manifest.feature_schema_version,
            FeatureSchema::VERSION
        )));
    }
    if !manifest.model_version.is_empty() && manifest.model_version != MODEL_VERSION {
        return Err(reject(format!(
            "model version {} != {}",
            manifest.model_version, MODEL_VERSION
        )));
    }
    if manifest.input_dim != INPUT_DIM {
        return Err(reject(format!(
            "input dimension {} != {}",
            manifest.input_dim, INPUT_DIM
        )));
    }
    if manifest.model.input_dim != INPUT_DIM {
        return Err(reject(format!(
            "architecture input dimension {} != {}",
            manifest.model.input_dim, INPUT_DIM
        )));
    }
    if manifest.model.latent_dim == 0 {
        return Err(reject("latent dimension must be positive".to_owned()));
    }
    if manifest.config.latent_dim != manifest.model.latent_dim {
        return Err(reject(format!(
            "config latent dimension {} != architecture latent dimension {}",
            manifest.config.latent_dim, manifest.model.latent_dim
        )));
    }
    manifest
        .model
        .validate()
        .map_err(|err| reject(format!("invalid architecture: {err}")))?;

    let canonical = FeatureSchema::v1().groups;
    if !manifest.group_offsets.is_empty() && manifest.group_offsets != canonical {
        return Err(reject(format!(
            "segment layout {:?} != {:?}",
            manifest.group_offsets, canonical
        )));
    }
    for group in &canonical {
        if group.len == 0
            || group
                .offset
                .checked_add(group.len)
                .is_none_or(|end| end > INPUT_DIM)
        {
            return Err(reject(format!("invalid segment layout: {group:?}")));
        }
    }
    if canonical
        .last()
        .is_none_or(|group| group.offset + group.len != INPUT_DIM)
    {
        return Err(reject(
            "segment layout does not cover the input vector".to_owned(),
        ));
    }

    // Normalization is validated against the dataset by `validate_dataset`,
    // not against schema defaults (a dataset may use custom constants).
    Ok(())
}

/// Check that an artifact was evaluated against its source dataset.
pub fn validate_dataset(manifest: &RunManifest, dataset_dir: &Path) -> Result<(), ArtifactError> {
    let path = dataset_dir.join(MANIFEST_FILE);
    let text = fs::read_to_string(&path).map_err(|err| ArtifactError::io(&path, err))?;
    let dataset: DatasetManifest =
        serde_json::from_str(&text).map_err(|err| ArtifactError::json(&path, err))?;
    let reject = |message: String| ArtifactError::incompatible(&path, message);

    if dataset.feature_schema_version != manifest.feature_schema_version {
        return Err(reject(format!(
            "dataset schema {} != artifact schema {}",
            dataset.feature_schema_version, manifest.feature_schema_version
        )));
    }
    if dataset.dimension != manifest.input_dim {
        return Err(reject(format!(
            "dataset input dimension {} != artifact {}",
            dataset.dimension, manifest.input_dim
        )));
    }
    if dataset.normalization != manifest.normalization {
        return Err(reject(format!(
            "dataset normalization {:?} != artifact {:?}",
            dataset.normalization, manifest.normalization
        )));
    }
    if dataset.dataset_id != manifest.dataset_id {
        return Err(reject(format!(
            "dataset id {} != artifact {}",
            dataset.dataset_id, manifest.dataset_id
        )));
    }
    Ok(())
}

/// Read a manifest from disk.
pub fn read_manifest(path: &Path) -> Result<RunManifest, ArtifactError> {
    let text = fs::read_to_string(path).map_err(|err| ArtifactError::io(path, err))?;
    serde_json::from_str(&text).map_err(|err| ArtifactError::json(path, err))
}

/// Write a manifest (used by `evaluate` to add the test-metric summary).
pub fn write_manifest_json(path: &Path, manifest: &RunManifest) -> Result<(), ArtifactError> {
    write_json(path, manifest)
}

/// Write `eval.json`.
pub fn write_eval_json(path: &Path, record: &EvalRecord) -> Result<(), ArtifactError> {
    write_json(path, record)
}

/// Read `eval.json`.
pub fn read_eval_json(path: &Path) -> Result<EvalRecord, ArtifactError> {
    let text = fs::read_to_string(path).map_err(|err| ArtifactError::io(path, err))?;
    serde_json::from_str(&text).map_err(|err| ArtifactError::json(path, err))
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), ArtifactError> {
    let file = File::create(path).map_err(|err| ArtifactError::io(path, err))?;
    let mut writer = BufWriter::new(file);
    serde_json::to_writer_pretty(&mut writer, value)
        .map_err(|err| ArtifactError::json(path, err))?;
    writer
        .write_all(b"\n")
        .map_err(|err| ArtifactError::io(path, err))?;
    writer.flush().map_err(|err| ArtifactError::io(path, err))
}

fn csv_field(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') || value.contains('\r') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

/// Write encoder latents as CSV: metadata columns plus one `z{i}` per dimension.
pub fn write_latent_csv(path: &Path, rows: &[LatentRow]) -> Result<(), ArtifactError> {
    let dim = rows.first().map_or(0, |row| row.latent.len());
    let header = format!(
        "game_id,state_version,round,phase,{}",
        (0..dim)
            .map(|index| format!("z{index}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let mut writer =
        BufWriter::new(File::create(path).map_err(|err| ArtifactError::io(path, err))?);
    writeln!(writer, "{header}").map_err(|err| ArtifactError::io(path, err))?;
    for row in rows {
        if row.latent.len() != dim {
            return Err(ArtifactError::incompatible(
                path,
                format!(
                    "latent width {} != {} for game {}",
                    row.latent.len(),
                    dim,
                    row.game_id
                ),
            ));
        }
        let latents = row
            .latent
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        writeln!(
            writer,
            "{},{},{},{},{}",
            csv_field(&row.game_id),
            row.state_version,
            row.round,
            csv_field(&row.phase),
            latents
        )
        .map_err(|err| ArtifactError::io(path, err))?;
    }
    writer.flush().map_err(|err| ArtifactError::io(path, err))
}

/// Split one CSV line, honouring double-quoted fields.
fn split_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                current.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => fields.push(std::mem::take(&mut current)),
            _ => current.push(ch),
        }
    }
    fields.push(current);
    fields
}

/// Read a `latent.csv` file (used by round-trip tests).
pub fn read_latent_csv(path: &Path) -> Result<Vec<LatentRow>, ArtifactError> {
    let text = fs::read_to_string(path).map_err(|err| ArtifactError::io(path, err))?;
    let mut lines = text.lines();
    let header = lines.next().unwrap_or_default();
    if !header.starts_with("game_id,state_version,round,phase,") {
        return Err(ArtifactError::incompatible(
            path,
            format!("unexpected latent CSV header: {header}"),
        ));
    }
    let mut rows = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let fields = split_csv_line(line);
        if fields.len() < 5 {
            return Err(ArtifactError::incompatible(
                path,
                format!("short latent CSV row: {line}"),
            ));
        }
        rows.push(LatentRow {
            game_id: fields[0].clone(),
            state_version: fields[1]
                .parse()
                .map_err(|_| ArtifactError::incompatible(path, "bad state_version".to_owned()))?,
            round: fields[2]
                .parse()
                .map_err(|_| ArtifactError::incompatible(path, "bad round".to_owned()))?,
            phase: fields[3].clone(),
            latent: fields[4..]
                .iter()
                .map(|value| {
                    value.parse().map_err(|_| {
                        ArtifactError::incompatible(path, "bad latent value".to_owned())
                    })
                })
                .collect::<Result<Vec<f32>, _>>()?,
        });
    }
    Ok(rows)
}

/// Condense full metrics into the summary stored in the manifest.
pub fn summarize(metrics: &EvalMetrics) -> TestMetricSummary {
    TestMetricSummary::from(metrics.overall)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataset::loader::{binary_target_len, numeric_target_len};
    use crate::dataset::split::GameSplit;
    use crate::dataset::store::write_jsonl;
    use crate::features::card_encoder::CARD_COUNT;
    use crate::features::schema::FeatureGroup;
    use crate::train::{
        load_model_from_checkpoint, model_config, train_autoencoder, TrainingConfig,
        BEST_CHECKPOINT, LAST_CHECKPOINT,
    };
    use crate::Normalization;
    use std::collections::BTreeMap;

    fn sample(index: usize) -> Sample {
        let mut binary = vec![0.0; binary_target_len()];
        binary[132 + (index % 5)] = 1.0;
        Sample {
            game_id: format!("game-{}", index / 4),
            state_version: index as u64,
            round: (index % 11) as u32,
            card_classes: vec![(index % 22) as u8; CARD_COUNT],
            numeric: (0..numeric_target_len())
                .map(|feature| ((index + feature) % 5) as f32 / 5.0)
                .collect(),
            binary,
        }
    }

    fn write_dataset(dir: &Path, train: usize, val: usize, test: usize) {
        fs::create_dir_all(dir).unwrap();
        let samples = |n: usize| (0..n).map(sample).collect::<Vec<_>>();
        write_jsonl(&dir.join("train.jsonl"), &samples(train)).unwrap();
        write_jsonl(&dir.join("val.jsonl"), &samples(val)).unwrap();
        write_jsonl(&dir.join("test.jsonl"), &samples(test)).unwrap();
        let split = GameSplit {
            train: (0..train).map(|i| format!("g{i}")).collect(),
            val: (0..val).map(|i| format!("v{i}")).collect(),
            test: (0..test).map(|i| format!("t{i}")).collect(),
        };
        let manifest = DatasetManifest::new(
            "artifact-test".to_owned(),
            42,
            vec!["data/raw/g0.jsonl".to_owned()],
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

    fn train_with_seed(dataset: &Path, out: &Path, seed: u64) {
        let config = TrainingConfig {
            dataset: dataset.to_path_buf(),
            out: out.to_path_buf(),
            epochs: 2,
            batch_size: 4,
            learning_rate: 0.02,
            latent_dim: 2,
            seed,
            patience: None,
        };
        train_autoencoder(&config).unwrap();
    }

    fn train(dataset: &Path, out: &Path) {
        train_with_seed(dataset, out, 7);
    }

    #[test]
    fn save_load_round_trip_reproduces_reconstruction_values() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        let run = tmp.path().join("run");
        write_dataset(&dataset, 8, 4, 3);
        train(&dataset, &run);

        let manifest_path = run.join(MANIFEST_FILE);
        let manifest = read_manifest(&manifest_path).unwrap();
        assert_eq!(manifest.model_version, MODEL_VERSION);
        assert_eq!(manifest.group_offsets, FeatureSchema::v1().groups);
        assert_eq!(manifest.normalization, Normalization::default());
        validate_manifest(&manifest, &manifest_path).unwrap();
        validate_dataset(&manifest, &dataset).unwrap();

        // Two independent checkpoint loads must reconstruct identically; this
        // covers the save (runner) → load (Artifact) → forward round trip.
        let device = cpu_device();
        let arch = model_config(&manifest.config).unwrap();
        let fresh = load_model_from_checkpoint(&run.join(BEST_CHECKPOINT), &arch, &device).unwrap();
        let artifact = Artifact::load(&run).unwrap();
        let samples = (0..3).map(sample).collect::<Vec<_>>();
        let expected = {
            let valid = fresh.valid();
            let input = Tensor::<2>::from_data(
                TensorData::new(
                    samples
                        .iter()
                        .flat_map(Sample::to_dense)
                        .collect::<Vec<_>>(),
                    [samples.len(), INPUT_DIM],
                ),
                &device,
            );
            tensor_f32_data(valid.forward(input), "test round trip").unwrap()
        };
        let loaded = artifact.reconstruct_batch(&samples).unwrap();
        let loaded_flat = loaded.iter().flatten().copied().collect::<Vec<_>>();
        assert_eq!(loaded_flat, expected);
        assert_eq!(loaded.len(), samples.len());
        assert_eq!(artifact.reconstruct(&samples[0]).unwrap().len(), INPUT_DIM);
        assert_eq!(artifact.encode(&samples[0]).unwrap().len(), 2);
    }

    #[test]
    fn checkpoint_selection_loads_the_requested_weights() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        let run = tmp.path().join("run");
        write_dataset(&dataset, 8, 4, 3);
        train(&dataset, &run);

        // A 2-epoch run often ends with best.bpk == last.bpk, so add a third,
        // genuinely different checkpoint from a run with another seed. This
        // makes the test prove that the requested filename is really loaded.
        let other = tmp.path().join("other-run");
        train_with_seed(&dataset, &other, 99);
        const ALT_CHECKPOINT: &str = "alt.bpk";
        fs::copy(other.join(BEST_CHECKPOINT), run.join(ALT_CHECKPOINT)).unwrap();

        let best =
            Artifact::load_with_dataset_and_checkpoint(&run, &dataset, BEST_CHECKPOINT).unwrap();
        let last =
            Artifact::load_with_dataset_and_checkpoint(&run, &dataset, LAST_CHECKPOINT).unwrap();
        let alt =
            Artifact::load_with_dataset_and_checkpoint(&run, &dataset, ALT_CHECKPOINT).unwrap();
        assert_eq!(best.checkpoint, BEST_CHECKPOINT);
        assert_eq!(last.checkpoint, LAST_CHECKPOINT);
        assert_eq!(alt.checkpoint, ALT_CHECKPOINT);

        let sample = sample(0);
        let best_reconstruction = best.reconstruct(&sample).unwrap();
        let alt_reconstruction = alt.reconstruct(&sample).unwrap();
        assert_ne!(
            best_reconstruction, alt_reconstruction,
            "a different checkpoint must produce different reconstructions"
        );
        // last.bpk still loads and records its own provenance.
        assert_eq!(last.reconstruct(&sample).unwrap().len(), INPUT_DIM);

        // EvalRecord provenance uses the checkpoint actually loaded, not the
        // canonical default, even when the loader was called with alt.bpk.
        let record = EvalRecord::new(
            &alt,
            &alt.checkpoint,
            EvalMetrics {
                overall: Default::default(),
                by_phase: Default::default(),
                by_round_bucket: Default::default(),
                max_round: 1,
                split: "test".to_owned(),
                seed: 7,
                batch_size: 4,
            },
        );
        assert_eq!(record.checkpoint, ALT_CHECKPOINT);
    }

    #[test]
    fn eval_and_latent_csv_round_trip() {
        let tmp = tempfile::TempDir::new().unwrap();
        let csv = tmp.path().join("latent.csv");
        let rows = vec![
            LatentRow {
                game_id: "g,1".to_owned(),
                state_version: 3,
                round: 2,
                phase: "in_progress".to_owned(),
                latent: vec![0.5, -0.25],
            },
            LatentRow {
                game_id: "g2".to_owned(),
                state_version: 4,
                round: 7,
                phase: "finished".to_owned(),
                latent: vec![1.0, 0.0],
            },
        ];
        write_latent_csv(&csv, &rows).unwrap();
        let text = fs::read_to_string(&csv).unwrap();
        assert!(text.lines().next().unwrap().ends_with("z0,z1"));
        assert!(text.contains("\"g,1\""));
        assert_eq!(read_latent_csv(&csv).unwrap(), rows);
    }

    #[test]
    fn incompatible_manifests_are_rejected() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        let run = tmp.path().join("run");
        write_dataset(&dataset, 8, 4, 3);
        train(&dataset, &run);
        let path = run.join(MANIFEST_FILE);
        let base = read_manifest(&path).unwrap();

        let cases: Vec<(&str, serde_json::Value)> = vec![
            ("schema", serde_json::json!("not-a-schema")),
            ("model version", serde_json::json!("nope")),
        ];
        for (name, value) in cases {
            let key = if name == "schema" {
                "feature_schema_version"
            } else {
                "model_version"
            };
            let mut json: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            json[key] = value;
            fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();
            let err = Artifact::load(&run).err().unwrap();
            assert!(err.to_string().contains(name), "{name}: {err}");
            fs::write(&path, serde_json::to_string(&base).unwrap()).unwrap();
        }

        let mut broken = base.clone();
        broken.input_dim += 1;
        let err = validate_manifest(&broken, &path).err().unwrap();
        assert!(err.to_string().contains("input dimension"), "{err}");

        let mut broken = base.clone();
        broken.model.latent_dim += 1;
        let err = validate_manifest(&broken, &path).err().unwrap();
        assert!(err.to_string().contains("latent dimension"), "{err}");

        let mut broken = base.clone();
        broken.group_offsets = vec![FeatureGroup {
            name: "wrong".to_owned(),
            offset: 1,
            len: 2,
        }];
        let err = validate_manifest(&broken, &path).err().unwrap();
        assert!(err.to_string().contains("segment layout"), "{err}");

        // Normalization is dataset metadata, so a non-default value is not a
        // manifest error; it is rejected only when the dataset disagrees.
        let mut non_default = base.clone();
        non_default.normalization.max_round += 1.0;
        validate_manifest(&non_default, &path).unwrap();
        let err = validate_dataset(&non_default, &dataset).err().unwrap();
        assert!(err.to_string().contains("normalization"), "{err}");
    }

    /// A dataset whose manifest carries custom normalization must produce a
    /// loadable artifact, because the trainer copies that normalization into
    /// the run manifest and loader compares the two rather than a hardcoded
    /// schema default.
    #[test]
    fn custom_normalization_dataset_round_trips_and_mismatch_is_rejected() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        let run = tmp.path().join("run");
        write_dataset(&dataset, 8, 4, 3);
        let manifest_path = dataset.join(MANIFEST_FILE);
        let mut dataset_manifest: DatasetManifest =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        dataset_manifest.normalization.max_round = 7.5;
        dataset_manifest.normalization.max_blitz_count = 21.0;
        fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&dataset_manifest).unwrap(),
        )
        .unwrap();

        train(&dataset, &run);
        let artifact = Artifact::load_with_dataset(&run, &dataset).unwrap();
        assert_eq!(
            artifact.manifest.normalization,
            dataset_manifest.normalization
        );

        // Poison only the dataset copy: the artifact must now be rejected.
        dataset_manifest.normalization.max_round = 99.0;
        fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&dataset_manifest).unwrap(),
        )
        .unwrap();
        let err = Artifact::load_with_dataset(&run, &dataset).err().unwrap();
        assert!(err.to_string().contains("normalization"), "{err}");
    }

    #[test]
    fn legacy_ticket_09_manifest_is_accepted() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dataset = tmp.path().join("dataset");
        let run = tmp.path().join("run");
        write_dataset(&dataset, 8, 4, 3);
        train(&dataset, &run);
        let path = run.join(MANIFEST_FILE);
        let mut json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        json.as_object_mut().unwrap().remove("model_version");
        json.as_object_mut().unwrap().remove("group_offsets");
        json.as_object_mut().unwrap().remove("normalization");
        json.as_object_mut().unwrap().remove("test_metrics");
        fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();

        let manifest = read_manifest(&path).unwrap();
        assert_eq!(manifest.model_version, "");
        assert!(manifest.group_offsets.is_empty());
        assert_eq!(manifest.normalization, Normalization::default());
        assert_eq!(manifest.test_metrics, None);
        Artifact::load(&run).unwrap();
    }
}
