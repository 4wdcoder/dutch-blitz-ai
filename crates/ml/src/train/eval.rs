//! Reconstruction evaluation helpers used by the training loop.
//!
//! Evaluation runs the autoencoder in [`Module::valid`](burn::module::Module::valid)
//! mode, so parameters do not require gradients and no backward pass is ever
//! created. Group losses are accumulated as sample-weighted means, matching how
//! [`composite_loss`](crate::model::autoencoder::composite_loss) weights batches.

use burn::module::Module;
use burn::tensor::{Device, Tensor, TensorData};
use serde::{Deserialize, Serialize};

use crate::dataset::loader::{Batch, Batcher, INPUT_DIM};
use crate::model::autoencoder::{composite_loss, Autoencoder, LossBreakdown, LossWeights};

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

#[cfg(test)]
mod tests {
    use super::*;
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
}
