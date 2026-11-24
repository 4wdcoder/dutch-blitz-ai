//! Reconstruction evaluation helpers used by the training loop.
//!
//! Evaluation runs the autoencoder in [`Module::valid`](burn::module::Module::valid)
//! mode, so parameters do not require gradients and no backward pass is ever
//! created. Group losses are accumulated as sample-weighted means, matching how
//! [`composite_loss`](crate::model::autoencoder::composite_loss) weights batches.

use std::collections::BTreeMap;
use std::fmt;

use burn::module::Module;
use burn::tensor::activation::{log_sigmoid, log_softmax};
use burn::tensor::kind::Basic;
use burn::tensor::{Device, Int, Tensor, TensorData};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::dataset::loader::{Batch, Batcher, INPUT_DIM};
use crate::features::card_encoder::{CARD_COUNT, LOCATION_CLASSES};
use crate::model::autoencoder::{
    composite_loss, split_output, Autoencoder, LossBreakdown, LossWeights,
};

/// Scalar values of a composite loss before it is consumed by `backward`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LossValues {
    /// Weighted total loss.
    pub total: f32,
    /// Card-location cross-entropy (unweighted).
    pub card: f32,
    /// Binary BCE-with-logits (unweighted).
    pub binary: f32,
    /// Numeric MSE (unweighted).
    pub numeric: f32,
}

impl LossValues {
    /// Read the four scalar values out of a loss breakdown.
    ///
    /// Call this before `breakdown.total.backward()` if the breakdown is also
    /// needed for gradients; reading a scalar is cheap and does not move data.
    pub fn from_breakdown(loss: &LossBreakdown) -> Self {
        Self {
            total: loss.total_scalar(),
            card: loss.card_scalar(),
            binary: loss.binary_scalar(),
            numeric: loss.numeric_scalar(),
        }
    }
}

/// Final, inspectable metrics for one split and one epoch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct LossMetrics {
    /// Weighted total loss.
    pub total: f32,
    /// Mean card-location cross-entropy.
    pub card: f32,
    /// Mean binary BCE-with-logits.
    pub binary: f32,
    /// Mean numeric MSE.
    pub numeric: f32,
    /// Number of samples contributing to the means.
    pub samples: usize,
}

/// Accumulates sample-weighted group losses across the batches of an epoch.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LossAccumulator {
    total: f64,
    card: f64,
    binary: f64,
    numeric: f64,
    samples: usize,
    batches: usize,
}

impl LossAccumulator {
    /// Create an empty accumulator.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add one batch's scalar losses, weighted by its row count.
    pub fn add(&mut self, values: LossValues, rows: usize) {
        let rows_f = rows as f64;
        self.total += f64::from(values.total) * rows_f;
        self.card += f64::from(values.card) * rows_f;
        self.binary += f64::from(values.binary) * rows_f;
        self.numeric += f64::from(values.numeric) * rows_f;
        self.samples += rows;
        self.batches += 1;
    }

    /// Add one batch directly from its loss breakdown.
    pub fn add_breakdown(&mut self, loss: &LossBreakdown, rows: usize) {
        self.add(LossValues::from_breakdown(loss), rows);
    }

    /// Number of samples seen so far.
    pub fn samples(&self) -> usize {
        self.samples
    }

    /// Number of batches seen so far.
    pub fn batches(&self) -> usize {
        self.batches
    }

    /// Compute the sample-weighted means.
    pub fn finish(&self) -> LossMetrics {
        if self.samples == 0 {
            return LossMetrics::default();
        }
        let n = self.samples as f64;
        LossMetrics {
            total: (self.total / n) as f32,
            card: (self.card / n) as f32,
            binary: (self.binary / n) as f32,
            numeric: (self.numeric / n) as f32,
            samples: self.samples,
        }
    }
}

/// Expand one batch into a rank-2 float tensor on `device`.
pub fn batch_input(batch: &Batch, device: &Device) -> Tensor<2> {
    Tensor::from_data(
        TensorData::new(batch.dense_inputs.clone(), [batch.batch_size, INPUT_DIM]),
        device,
    )
}

/// Evaluate a model over every batch of `batcher` for `epoch`, without gradients.
///
/// The model is put into validation mode locally; the caller's training model is
/// not modified. Batches are shuffled by the batcher as usual, but validation
/// uses epoch 0 by convention so repeated evaluations are comparable.
pub fn evaluate(
    model: &Autoencoder,
    batcher: &Batcher,
    device: &Device,
    weights: &LossWeights,
    epoch: u64,
) -> LossMetrics {
    let valid_model = model.valid();
    let mut acc = LossAccumulator::new();
    for batch in batcher.batches(epoch) {
        if batch.is_empty() {
            continue;
        }
        let reconstruction = valid_model.forward(batch_input(&batch, device));
        acc.add_breakdown(
            &composite_loss(reconstruction, &batch, weights),
            batch.batch_size,
        );
    }
    acc.finish()
}

// ---------------------------------------------------------------------------
// Phase and round buckets recovered from compact records (ticket 10).
// ---------------------------------------------------------------------------

/// Number of leading binary slots belonging to the four player groups
/// (25 binary features per player in feature schema v1).
pub const PLAYER_BINARY_SLOTS: usize = 100;
/// Number of binary slots belonging to the 16 central-Dutch groups
/// (two binary features per color/slot in feature schema v1).
pub const DUTCH_BINARY_SLOTS: usize = 32;
/// Start of the five phase one-hot values in a compact record's binary vector.
pub const PHASE_BINARY_OFFSET: usize = PLAYER_BINARY_SLOTS + DUTCH_BINARY_SLOTS;
/// Number of game phases encoded by feature schema v1.
pub const PHASE_COUNT: usize = 5;

/// Game phase recovered from the compact binary vector of a [`Sample`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// Lobby / waiting for players.
    Waiting,
    /// Ready to start.
    Ready,
    /// A round is in progress.
    InProgress,
    /// Between rounds.
    RoundOver,
    /// Game finished.
    Finished,
}

impl Phase {
    /// All phases in schema order (`Waiting` … `Finished`).
    pub const ALL: [Self; PHASE_COUNT] = [
        Self::Waiting,
        Self::Ready,
        Self::InProgress,
        Self::RoundOver,
        Self::Finished,
    ];

    /// Phase for a one-hot index in `0..PHASE_COUNT`.
    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    /// Zero-based one-hot index of this phase.
    pub fn index(self) -> usize {
        match self {
            Self::Waiting => 0,
            Self::Ready => 1,
            Self::InProgress => 2,
            Self::RoundOver => 3,
            Self::Finished => 4,
        }
    }

    /// Stable lowercase name used as a metrics key.
    pub fn name(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Ready => "ready",
            Self::InProgress => "in_progress",
            Self::RoundOver => "round_over",
            Self::Finished => "finished",
        }
    }

    /// Recover the phase from a compact record's binary vector.
    ///
    /// Feature schema v1 stores 100 player binary slots followed by 32 Dutch
    /// binary slots; the next five slots are the phase one-hot. Returns `None`
    /// when the vector is too short or none of the five slots is active.
    pub fn from_binary(binary: &[f32]) -> Option<Self> {
        let slots = binary.get(PHASE_BINARY_OFFSET..PHASE_BINARY_OFFSET + PHASE_COUNT)?;
        let mut best = 0usize;
        for (index, &value) in slots.iter().enumerate() {
            if value > slots[best] {
                best = index;
            }
        }
        if slots[best] <= 0.5 {
            return None;
        }
        Self::from_index(best)
    }
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Coarse round-progress bucket relative to the maximum round in a split.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoundBucket {
    /// First third of the rounds.
    Early,
    /// Middle third of the rounds.
    Middle,
    /// Final third of the rounds (plus any rounds beyond the observed max).
    Late,
}

impl RoundBucket {
    /// All buckets in chronological order.
    pub const ALL: [Self; 3] = [Self::Early, Self::Middle, Self::Late];

    /// Stable lowercase name used as a metrics key.
    pub fn name(self) -> &'static str {
        match self {
            Self::Early => "early",
            Self::Middle => "middle",
            Self::Late => "late",
        }
    }

    /// Assign `round` to a bucket using thirds of `max_round`.
    pub fn from_round(round: u32, max_round: u32) -> Self {
        if max_round == 0 {
            return Self::Early;
        }
        let third = max_round.div_ceil(3).max(1);
        if round < third {
            Self::Early
        } else if round < third * 2 {
            Self::Middle
        } else {
            Self::Late
        }
    }
}

impl fmt::Display for RoundBucket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

// ---------------------------------------------------------------------------
// Per-sample evaluation metrics and sliced aggregates (ticket 10).
// ---------------------------------------------------------------------------

/// Reconstruction metrics for one compact record.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct SampleMetrics {
    /// Weighted total loss.
    pub total: f32,
    /// Card-location cross-entropy.
    pub card: f32,
    /// Binary BCE-with-logits.
    pub binary: f32,
    /// Numeric MSE.
    pub numeric: f32,
    /// Fraction of the 160 cards whose location class is predicted exactly.
    pub card_top1_accuracy: f32,
    /// Fraction of binary features whose sign matches the target.
    pub binary_accuracy: f32,
    /// Mean absolute error over numeric features.
    pub numeric_mae: f32,
}

/// Aggregated metrics over a set of samples (overall or one slice).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct SliceMetrics {
    /// Mean weighted total loss.
    pub total: f32,
    /// Mean card-location cross-entropy.
    pub card: f32,
    /// Mean binary BCE-with-logits.
    pub binary: f32,
    /// Mean numeric MSE.
    pub numeric: f32,
    /// Card top-1 accuracy.
    pub card_top1_accuracy: f32,
    /// Binary accuracy.
    pub binary_accuracy: f32,
    /// Numeric mean absolute error.
    pub numeric_mae: f32,
    /// Samples in this slice.
    pub samples: usize,
}

/// Compact test-metric summary stored in `RunManifest`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct TestMetricSummary {
    /// Mean weighted total loss on the test split.
    pub total: f32,
    /// Mean card loss.
    pub card: f32,
    /// Mean binary loss.
    pub binary: f32,
    /// Mean numeric loss.
    pub numeric: f32,
    /// Card top-1 accuracy.
    pub card_top1_accuracy: f32,
    /// Binary accuracy.
    pub binary_accuracy: f32,
    /// Numeric MAE.
    pub numeric_mae: f32,
    /// Test samples evaluated.
    pub samples: usize,
}

impl From<SliceMetrics> for TestMetricSummary {
    fn from(value: SliceMetrics) -> Self {
        Self {
            total: value.total,
            card: value.card,
            binary: value.binary,
            numeric: value.numeric,
            card_top1_accuracy: value.card_top1_accuracy,
            binary_accuracy: value.binary_accuracy,
            numeric_mae: value.numeric_mae,
            samples: value.samples,
        }
    }
}

/// Sample-weighted accumulator for [`SliceMetrics`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SliceAccumulator {
    total: f64,
    card: f64,
    binary: f64,
    numeric: f64,
    card_top1: f64,
    binary_accuracy: f64,
    numeric_mae: f64,
    samples: usize,
}

impl SliceAccumulator {
    /// Create an empty accumulator.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add one sample's metrics.
    pub fn add(&mut self, metrics: SampleMetrics) {
        self.total += f64::from(metrics.total);
        self.card += f64::from(metrics.card);
        self.binary += f64::from(metrics.binary);
        self.numeric += f64::from(metrics.numeric);
        self.card_top1 += f64::from(metrics.card_top1_accuracy);
        self.binary_accuracy += f64::from(metrics.binary_accuracy);
        self.numeric_mae += f64::from(metrics.numeric_mae);
        self.samples += 1;
    }

    /// Number of samples accumulated.
    pub fn samples(&self) -> usize {
        self.samples
    }

    /// Compute the unweighted means over the accumulated samples.
    pub fn finish(&self) -> SliceMetrics {
        if self.samples == 0 {
            return SliceMetrics::default();
        }
        let n = self.samples as f64;
        SliceMetrics {
            total: (self.total / n) as f32,
            card: (self.card / n) as f32,
            binary: (self.binary / n) as f32,
            numeric: (self.numeric / n) as f32,
            card_top1_accuracy: (self.card_top1 / n) as f32,
            binary_accuracy: (self.binary_accuracy / n) as f32,
            numeric_mae: (self.numeric_mae / n) as f32,
            samples: self.samples,
        }
    }
}

/// Full test-split evaluation: overall, by phase, and by round bucket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalMetrics {
    /// Metrics over every evaluated sample.
    pub overall: SliceMetrics,
    /// Metrics grouped by the phase recovered from each record.
    pub by_phase: BTreeMap<String, SliceMetrics>,
    /// Metrics grouped by early/middle/late round.
    pub by_round_bucket: BTreeMap<String, SliceMetrics>,
    /// Largest round seen in the split (defines bucket boundaries).
    pub max_round: u32,
    /// Split evaluated (`test` for ticket 10).
    pub split: String,
    /// Seed used to order the batches.
    pub seed: u64,
    /// Batch size used during evaluation.
    pub batch_size: usize,
}

/// A tensor that was expected to hold `f32` elements did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("tensor data for {context} is not f32")]
pub struct TensorDataError {
    /// Call site that requested the conversion, for a actionable error message.
    pub context: &'static str,
}

/// Read a tensor's elements as `f32`, failing instead of panicking on a dtype
/// mismatch (for example if a backend ever returns a half-precision output).
pub fn tensor_f32_data<const D: usize, K: Basic>(
    tensor: Tensor<D, K>,
    context: &'static str,
) -> Result<Vec<f32>, TensorDataError> {
    let data = tensor
        .try_into_data()
        .map_err(|_| TensorDataError { context })?;
    data.as_slice::<f32>()
        .map(<[f32]>::to_vec)
        .map_err(|_| TensorDataError { context })
}

/// Compute per-sample reconstruction metrics for one batch.
///
/// The card cross-entropy, binary BCE-with-logits, and numeric MSE formulas
/// mirror [`composite_loss`] element-for-element; reducing each element over a
/// row yields the same group means while also exposing accuracy and MAE.
fn per_sample_metrics(
    model: &Autoencoder,
    batch: &Batch,
    device: &Device,
    weights: &LossWeights,
) -> Result<Vec<SampleMetrics>, TensorDataError> {
    let rows = batch.batch_size;
    let groups = split_output(model.forward(batch_input(batch, device)));
    let [_, binary_len] = groups.binary_logits.dims();
    let [_, numeric_len] = groups.numeric.dims();

    // Card group: categorical cross-entropy and top-1 over location classes.
    let card_flat = groups
        .card_logits
        .reshape([rows * CARD_COUNT, LOCATION_CLASSES]);
    let card_targets = Tensor::<1, Int>::from_data(
        TensorData::new(
            batch
                .card_targets
                .iter()
                .copied()
                .map(|class| class as i32)
                .collect::<Vec<_>>(),
            [rows * CARD_COUNT],
        ),
        device,
    );
    let log_probs = log_softmax(card_flat.clone(), 1);
    let card = log_probs
        .gather(1, card_targets.clone().reshape([rows * CARD_COUNT, 1]))
        .reshape([rows, CARD_COUNT])
        .mean_dim(1)
        .reshape([rows])
        .neg();
    let card_top1 = card_flat
        .argmax(1)
        .reshape([rows, CARD_COUNT])
        .equal(card_targets.reshape([rows, CARD_COUNT]))
        .float()
        .mean_dim(1)
        .reshape([rows]);

    // Binary group: BCE-with-logits and sign accuracy.
    let binary_targets = Tensor::<2>::from_data(
        TensorData::new(
            batch
                .binary_targets
                .iter()
                .map(|&value| if value >= 0.5 { 1.0 } else { 0.0 })
                .collect::<Vec<_>>(),
            [rows, binary_len],
        ),
        device,
    );
    let binary = ((binary_targets.clone().neg() + 1.0) * groups.binary_logits.clone()
        - log_sigmoid(groups.binary_logits.clone()))
    .mean_dim(1)
    .reshape([rows]);
    let binary_accuracy = groups
        .binary_logits
        .clone()
        .greater_equal_elem(0.0)
        .equal(binary_targets.greater_equal_elem(0.5))
        .float()
        .mean_dim(1)
        .reshape([rows]);

    // Numeric group: MSE and mean absolute error.
    let numeric_targets = Tensor::<2>::from_data(
        TensorData::new(batch.numeric_targets.clone(), [rows, numeric_len]),
        device,
    );
    let difference = groups.numeric - numeric_targets;
    let numeric = (difference.clone() * difference.clone())
        .mean_dim(1)
        .reshape([rows]);
    let numeric_mae = difference.abs().mean_dim(1).reshape([rows]);

    let total = card.clone() * weights.card
        + binary.clone() * weights.binary
        + numeric.clone() * weights.numeric;

    let total = tensor_f32_data(total, "evaluation total")?;
    let card = tensor_f32_data(card, "evaluation card loss")?;
    let binary = tensor_f32_data(binary, "evaluation binary loss")?;
    let numeric = tensor_f32_data(numeric, "evaluation numeric loss")?;
    let card_top1 = tensor_f32_data(card_top1, "evaluation card top-1")?;
    let binary_accuracy = tensor_f32_data(binary_accuracy, "evaluation binary accuracy")?;
    let numeric_mae = tensor_f32_data(numeric_mae, "evaluation numeric MAE")?;

    Ok((0..rows)
        .map(|row| SampleMetrics {
            total: total[row],
            card: card[row],
            binary: binary[row],
            numeric: numeric[row],
            card_top1_accuracy: card_top1[row],
            binary_accuracy: binary_accuracy[row],
            numeric_mae: numeric_mae[row],
        })
        .collect())
}

/// Detailed reconstruction evaluation on one split, without gradients.
///
/// Extends [`evaluate`] with accuracy/MAE and phase/round breakdowns. The
/// model is temporarily put in validation mode; the caller's model is not
/// changed. `epoch` selects a deterministic batch order.
///
/// # Errors
/// Returns [`TensorDataError`] if a model output cannot be read as `f32`.
pub fn evaluate_detailed(
    model: &Autoencoder,
    batcher: &Batcher,
    device: &Device,
    weights: &LossWeights,
    epoch: u64,
) -> Result<EvalMetrics, TensorDataError> {
    let valid_model = model.valid();
    let max_round = batcher
        .samples()
        .iter()
        .map(|sample| sample.round)
        .max()
        .unwrap_or(0);

    let mut overall = SliceAccumulator::new();
    let mut by_phase: BTreeMap<String, SliceAccumulator> = BTreeMap::new();
    let mut by_round_bucket: BTreeMap<String, SliceAccumulator> = BTreeMap::new();

    for batch in batcher.batches(epoch) {
        if batch.is_empty() {
            continue;
        }
        let metrics = per_sample_metrics(&valid_model, &batch, device, weights)?;
        for (row, sample) in batch.samples.iter().enumerate() {
            let sample_metrics = metrics[row];
            overall.add(sample_metrics);
            let phase = Phase::from_binary(&sample.binary)
                .map(Phase::name)
                .unwrap_or("unknown");
            by_phase
                .entry(phase.to_owned())
                .or_default()
                .add(sample_metrics);
            let bucket = RoundBucket::from_round(sample.round, max_round).name();
            by_round_bucket
                .entry(bucket.to_owned())
                .or_default()
                .add(sample_metrics);
        }
    }

    Ok(EvalMetrics {
        overall: overall.finish(),
        by_phase: by_phase
            .into_iter()
            .map(|(key, acc)| (key, acc.finish()))
            .collect(),
        by_round_bucket: by_round_bucket
            .into_iter()
            .map(|(key, acc)| (key, acc.finish()))
            .collect(),
        max_round,
        split: batcher.split().as_str().to_owned(),
        seed: batcher.seed(),
        batch_size: batcher.batch_size(),
    })
}

/// One exported latent row (`latent.csv` in the run directory).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LatentRow {
    /// Game identifier (metadata only).
    pub game_id: String,
    /// State version within the game.
    pub state_version: u64,
    /// Round number.
    pub round: u32,
    /// Phase recovered from the compact binary vector.
    pub phase: String,
    /// Every latent dimension, in order.
    pub latent: Vec<f32>,
}

/// Export the encoder's latents for every sample, without running the decoder.
///
/// # Errors
/// Returns [`TensorDataError`] if the encoder output cannot be read as `f32`.
pub fn export_latents(
    model: &Autoencoder,
    batcher: &Batcher,
    device: &Device,
) -> Result<Vec<LatentRow>, TensorDataError> {
    let valid_model = model.valid();
    let dim = valid_model.latent_dim();
    let mut rows = Vec::with_capacity(batcher.len());
    for batch in batcher.batches(0) {
        if batch.is_empty() {
            continue;
        }
        let latent = valid_model.encode(batch_input(&batch, device));
        let values = tensor_f32_data(
            latent.reshape([batch.batch_size * dim]),
            "encoder latent export",
        )?;
        for (row, sample) in batch.samples.iter().enumerate() {
            rows.push(LatentRow {
                game_id: sample.game_id.clone(),
                state_version: sample.state_version,
                round: sample.round,
                phase: Phase::from_binary(&sample.binary)
                    .map(Phase::name)
                    .unwrap_or("unknown")
                    .to_owned(),
                latent: values[row * dim..(row + 1) * dim].to_vec(),
            });
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataset::loader::{binary_target_len, Sample};
    use crate::features::card_encoder::CARD_COUNT;
    use crate::model::autoencoder::{cpu_device, AutoencoderConfig};

    fn config() -> AutoencoderConfig {
        AutoencoderConfig::new(INPUT_DIM, 2, vec![8, 2, 8]).unwrap()
    }

    #[test]
    fn loss_accumulator_weights_by_sample_count() {
        let mut acc = LossAccumulator::new();
        acc.add(
            LossValues {
                total: 4.0,
                card: 1.0,
                binary: 2.0,
                numeric: 1.0,
            },
            3,
        );
        acc.add(
            LossValues {
                total: 2.0,
                card: 0.0,
                binary: 1.0,
                numeric: 1.0,
            },
            1,
        );
        assert_eq!(acc.samples(), 4);
        assert_eq!(acc.batches(), 2);
        assert_eq!(
            acc.finish(),
            LossMetrics {
                total: 3.5,
                card: 0.75,
                binary: 1.75,
                numeric: 1.0,
                samples: 4,
            }
        );
        assert_eq!(LossAccumulator::new().finish(), LossMetrics::default());
    }

    #[test]
    fn evaluate_uses_validation_mode_without_gradients() {
        let device = cpu_device();
        let model = Autoencoder::new(&config(), &device).unwrap().train();
        let samples = crate::dataset::loader::Sample {
            game_id: "g".to_owned(),
            state_version: 1,
            round: 1,
            card_classes: vec![0; CARD_COUNT],
            numeric: vec![0.0; crate::dataset::loader::numeric_target_len()],
            binary: vec![0.0; crate::dataset::loader::binary_target_len()],
        };
        let batcher = Batcher::new(
            vec![samples.clone(), samples],
            crate::dataset::loader::Split::Val,
            1,
            7,
        );
        let metrics = evaluate(&model, &batcher, &device, &LossWeights::default(), 0);

        assert_eq!(metrics.samples, 2);
        assert!(metrics.total.is_finite());
        assert!(
            metrics.card.is_finite() && metrics.binary.is_finite() && metrics.numeric.is_finite()
        );

        // Two evaluations of the same weights must agree.
        let again = evaluate(&model, &batcher, &device, &LossWeights::default(), 0);
        assert_eq!(metrics, again);
    }

    fn sample(phase: Phase, round: u32, index: usize) -> Sample {
        let mut binary = vec![0.0; crate::dataset::loader::binary_target_len()];
        binary[PHASE_BINARY_OFFSET + phase.index()] = 1.0;
        Sample {
            game_id: format!("g{index}"),
            state_version: index as u64,
            round,
            card_classes: vec![(index % LOCATION_CLASSES) as u8; CARD_COUNT],
            numeric: vec![0.25; crate::dataset::loader::numeric_target_len()],
            binary,
        }
    }

    #[test]
    fn tensor_data_conversion_reports_dtype_mismatch() {
        let device = cpu_device();
        let floats = Tensor::<1>::from_floats([1.0, 2.0], &device);
        assert_eq!(
            tensor_f32_data(floats, "test floats").unwrap(),
            vec![1.0, 2.0]
        );
        let ints = Tensor::<1, Int>::from_data(TensorData::new(vec![1i32], [1]), &device);
        let err = tensor_f32_data(ints, "test ints").unwrap_err();
        assert_eq!(
            err,
            TensorDataError {
                context: "test ints"
            }
        );
    }

    #[test]
    fn phase_recovered_from_compact_binary_offset() {
        for phase in Phase::ALL {
            let mut binary = vec![0.0; binary_target_len()];
            binary[PHASE_BINARY_OFFSET + phase.index()] = 1.0;
            assert_eq!(Phase::from_binary(&binary), Some(phase));
        }
        assert_eq!(Phase::from_binary(&[]), None);
        assert_eq!(Phase::from_binary(&vec![0.0; binary_target_len()]), None);
    }

    #[test]
    fn round_buckets_partition_observed_range() {
        assert_eq!(RoundBucket::from_round(0, 0), RoundBucket::Early);
        assert_eq!(RoundBucket::from_round(0, 10), RoundBucket::Early);
        assert_eq!(RoundBucket::from_round(3, 10), RoundBucket::Early);
        assert_eq!(RoundBucket::from_round(4, 10), RoundBucket::Middle);
        assert_eq!(RoundBucket::from_round(7, 10), RoundBucket::Middle);
        assert_eq!(RoundBucket::from_round(8, 10), RoundBucket::Late);
        assert_eq!(RoundBucket::from_round(10, 10), RoundBucket::Late);
    }

    #[test]
    fn detailed_evaluation_reports_slices_and_encoder_only_latents() {
        let device = cpu_device();
        let model = Autoencoder::new(&config(), &device).unwrap();
        let samples = vec![
            sample(Phase::Waiting, 0, 0),
            sample(Phase::Ready, 2, 1),
            sample(Phase::InProgress, 4, 2),
            sample(Phase::InProgress, 6, 3),
            sample(Phase::RoundOver, 8, 4),
            sample(Phase::Finished, 10, 5),
        ];
        let batcher = Batcher::new(&samples, crate::dataset::loader::Split::Test, 4, 7);
        let metrics = evaluate_detailed(&model, &batcher, &device, &LossWeights::default(), 0)
            .expect("f32 tensor data");

        assert_eq!(metrics.overall.samples, 6);
        assert_eq!(metrics.split, "test");
        assert_eq!(metrics.max_round, 10);
        assert_eq!(metrics.by_phase.len(), 5);
        assert_eq!(metrics.by_round_bucket.len(), 3);
        assert_eq!(metrics.by_phase["in_progress"].samples, 2);
        assert_eq!(metrics.by_round_bucket["early"].samples, 2);
        assert_eq!(metrics.by_round_bucket["middle"].samples, 2);
        assert_eq!(metrics.by_round_bucket["late"].samples, 2);
        for slice in metrics
            .by_phase
            .values()
            .chain(metrics.by_round_bucket.values())
        {
            assert!(slice.total.is_finite() && slice.card_top1_accuracy.is_finite());
            assert!(slice.binary_accuracy.is_finite() && slice.numeric_mae.is_finite());
        }

        // The detailed losses must agree with the original evaluate helper.
        let plain = evaluate(&model, &batcher, &device, &LossWeights::default(), 0);
        for (name, detailed, original) in [
            ("total", metrics.overall.total, plain.total),
            ("card", metrics.overall.card, plain.card),
            ("binary", metrics.overall.binary, plain.binary),
            ("numeric", metrics.overall.numeric, plain.numeric),
        ] {
            assert!(
                (detailed - original).abs() <= 1e-4,
                "{name} differs: {detailed} vs {original}"
            );
        }

        let latents = export_latents(&model, &batcher, &device).expect("f32 tensor data");
        assert_eq!(latents.len(), 6);
        assert!(latents.iter().all(|row| row.latent.len() == 2));
        let waiting = latents.iter().find(|row| row.game_id == "g0").unwrap();
        assert_eq!(waiting.phase, "waiting");
        let finished = latents.iter().find(|row| row.game_id == "g5").unwrap();
        assert_eq!(finished.phase, "finished");
        assert_eq!(finished.round, 10);
    }
}
