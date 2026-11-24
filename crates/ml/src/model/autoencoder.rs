//! Fully connected Burn autoencoder and composite reconstruction loss.
//!
//! The model reconstructs the *dense* feature vector of schema v1. Its output is
//! split back into the three target groups used by the compact dataset:
//! card-location logits, binary logits, and numeric outputs. The three groups
//! are scored with categorical cross-entropy, BCE-with-logits, and MSE
//! respectively, and the weighted sum (plus a breakdown) is returned by
//! [`composite_loss`].
//!
//! All dimensions come from the feature schema / compact loader constants; no
//! magic numbers are used for group sizes. Only a CPU backend is used.

use std::sync::LazyLock;

use burn::module::Module;
use burn::nn::loss::{BinaryCrossEntropyLossConfig, CrossEntropyLossConfig, MseLoss, Reduction};
use burn::nn::{Linear, LinearConfig};
use burn::tensor::activation::relu;
use burn::tensor::{Device, Int, Tensor, TensorData};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::dataset::loader::{binary_target_len, numeric_target_len, Batch, CARD_DIM};
use crate::features::card_encoder::{CARD_COUNT, LOCATION_CLASSES};
use crate::features::schema::FeatureSchema;
use crate::features::state_encoder::noncard_is_binary;

// ---------------------------------------------------------------------------
// CPU device.
// ---------------------------------------------------------------------------

/// The CPU-with-autodiff device type used by every model op in this crate.
///
/// Burn 0.22 carries the backend on [`Device`] rather than as a generic tensor
/// parameter, so the historical `Autodiff<NdArray>` backend alias is expressed
/// as a device value: [`cpu_device`] returns a `CpuAutodiffDevice`. No GPU
/// backend is configured.
pub type CpuAutodiffDevice = Device;

/// Return the CPU autodiff device used by the autoencoder.
///
/// `Device::flex().autodiff()` is Burn 0.22.1's supported pure-Rust CPU backend
/// with autodiff; `Device::ndarray()` is deprecated and no GPU backend is used.
pub fn cpu_device() -> CpuAutodiffDevice {
    Device::flex().autodiff()
}

/// Alias for [`cpu_device`].
pub fn autodiff_cpu_device() -> CpuAutodiffDevice {
    cpu_device()
}

// ---------------------------------------------------------------------------
// Configuration.
// ---------------------------------------------------------------------------

/// Errors returned when an [`AutoencoderConfig`] is invalid.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum AutoencoderConfigError {
    /// The input width must be positive.
    #[error("input_dim must be greater than zero")]
    ZeroInputDim,
    /// The latent width must be positive.
    #[error("latent_dim must be greater than zero")]
    ZeroLatentDim,
    /// At least one hidden layer is required.
    #[error("hidden_sizes must not be empty")]
    EmptyHiddenSizes,
    /// The hidden sequence must have a single centre element.
    #[error("hidden_sizes must have an odd length with one centre layer")]
    EvenHiddenSizes,
    /// Hidden widths must be positive.
    #[error("hidden_sizes[{index}] must be greater than zero")]
    ZeroHiddenSize {
        /// Offending index.
        index: usize,
    },
    /// The centre hidden layer is the latent projection.
    #[error("centre hidden width {centre} must equal latent_dim {latent_dim}")]
    CentreMismatch {
        /// Width of the centre hidden layer.
        centre: usize,
        /// Configured latent width.
        latent_dim: usize,
    },
    /// The decoder mirrors the encoder.
    #[error("hidden_sizes must be symmetric around the centre (mismatch at index {index})")]
    AsymmetricHiddenSizes {
        /// First mismatching index.
        index: usize,
    },
}

/// Architecture of the [`Autoencoder`].
///
/// `hidden_sizes` is the full encoder-then-decoder sequence of hidden widths;
/// its centre element is the latent width and the decoder mirrors the encoder.
/// The default `256 → 64 → 16 → 64 → 256` with `latent_dim = 16` therefore
/// builds `3745 → 256 → 64 → 16 (latent) → 64 → 256 → 3745`. ReLU is applied
/// after every hidden layer; the latent projection and the output layer are
/// linear.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoencoderConfig {
    /// Width of the dense input / reconstruction.
    pub input_dim: usize,
    /// Width of the latent vector.
    pub latent_dim: usize,
    /// Hidden widths, encoder half followed by the mirrored decoder half.
    pub hidden_sizes: Vec<usize>,
}

impl Default for AutoencoderConfig {
    fn default() -> Self {
        Self {
            input_dim: FeatureSchema::V1_INPUT_DIM,
            latent_dim: 16,
            hidden_sizes: vec![256, 64, 16, 64, 256],
        }
    }
}

impl AutoencoderConfig {
    /// Build and validate a configuration.
    pub fn new(
        input_dim: usize,
        latent_dim: usize,
        hidden_sizes: Vec<usize>,
    ) -> Result<Self, AutoencoderConfigError> {
        let config = Self {
            input_dim,
            latent_dim,
            hidden_sizes,
        };
        config.validate()?;
        Ok(config)
    }

    /// Validate the configuration.
    pub fn validate(&self) -> Result<(), AutoencoderConfigError> {
        use AutoencoderConfigError::*;

        if self.input_dim == 0 {
            return Err(ZeroInputDim);
        }
        if self.latent_dim == 0 {
            return Err(ZeroLatentDim);
        }
        if self.hidden_sizes.is_empty() {
            return Err(EmptyHiddenSizes);
        }
        if self.hidden_sizes.len().is_multiple_of(2) {
            return Err(EvenHiddenSizes);
        }
        for (index, &width) in self.hidden_sizes.iter().enumerate() {
            if width == 0 {
                return Err(ZeroHiddenSize { index });
            }
        }
        let mid = self.hidden_sizes.len() / 2;
        if self.hidden_sizes[mid] != self.latent_dim {
            return Err(CentreMismatch {
                centre: self.hidden_sizes[mid],
                latent_dim: self.latent_dim,
            });
        }
        for index in 0..mid {
            let mirror = self.hidden_sizes.len() - 1 - index;
            if self.hidden_sizes[index] != self.hidden_sizes[mirror] {
                return Err(AsymmetricHiddenSizes { index });
            }
        }
        Ok(())
    }

    /// Hidden widths used by the encoder (everything before the centre).
    pub fn encoder_hidden(&self) -> &[usize] {
        &self.hidden_sizes[..self.hidden_sizes.len() / 2]
    }

    /// Hidden widths used by the decoder (everything after the centre).
    pub fn decoder_hidden(&self) -> &[usize] {
        &self.hidden_sizes[self.hidden_sizes.len() / 2 + 1..]
    }

    /// Initialize the matching [`Autoencoder`] on `device`.
    ///
    /// # Errors
    /// Returns [`AutoencoderConfigError`] when this configuration is invalid.
    pub fn init(&self, device: &Device) -> Result<Autoencoder, AutoencoderConfigError> {
        self.validate()?;
        Ok(Autoencoder::from_validated(self, device))
    }
}

// ---------------------------------------------------------------------------
// Modules.
// ---------------------------------------------------------------------------

/// Build a stack of linear layers with ReLU between them.
fn mlp(sizes: &[usize], device: &Device) -> Vec<Linear> {
    sizes
        .windows(2)
        .map(|pair| LinearConfig::new(pair[0], pair[1]).init(device))
        .collect()
}

/// Apply a linear stack with ReLU on every layer except the last.
fn forward_mlp(layers: &[Linear], input: Tensor<2>) -> Tensor<2> {
    let last = layers.len().saturating_sub(1);
    let mut x = input;
    for (index, layer) in layers.iter().enumerate() {
        x = layer.forward(x);
        if index < last {
            x = relu(x);
        }
    }
    x
}

/// Encoder half of the autoencoder. Usable on its own.
#[derive(Module, Debug)]
pub struct Encoder {
    layers: Vec<Linear>,
}

impl Encoder {
    /// Initialize an encoder mapping `input_dim` to `latent_dim`.
    ///
    /// # Errors
    /// Returns [`AutoencoderConfigError`] when `config` is invalid.
    pub fn new(
        config: &AutoencoderConfig,
        device: &Device,
    ) -> Result<Self, AutoencoderConfigError> {
        config.validate()?;
        Ok(Self::from_validated(config, device))
    }

    fn from_validated(config: &AutoencoderConfig, device: &Device) -> Self {
        let mut sizes = Vec::with_capacity(config.encoder_hidden().len() + 2);
        sizes.push(config.input_dim);
        sizes.extend_from_slice(config.encoder_hidden());
        sizes.push(config.latent_dim);
        Self {
            layers: mlp(&sizes, device),
        }
    }

    /// Map a dense input batch to its latent representation.
    pub fn forward(&self, input: Tensor<2>) -> Tensor<2> {
        forward_mlp(&self.layers, input)
    }

    /// Width of the latent output.
    pub fn output_dim(&self) -> usize {
        self.layers
            .last()
            .map(|layer| {
                let [_, out] = layer.weight.val().dims();
                out
            })
            .unwrap_or(0)
    }
}

/// Decoder half of the autoencoder. Usable on its own.
#[derive(Module, Debug)]
pub struct Decoder {
    layers: Vec<Linear>,
}

impl Decoder {
    /// Initialize a decoder mapping `latent_dim` back to `input_dim`.
    ///
    /// # Errors
    /// Returns [`AutoencoderConfigError`] when `config` is invalid.
    pub fn new(
        config: &AutoencoderConfig,
        device: &Device,
    ) -> Result<Self, AutoencoderConfigError> {
        config.validate()?;
        Ok(Self::from_validated(config, device))
    }

    fn from_validated(config: &AutoencoderConfig, device: &Device) -> Self {
        let mut sizes = Vec::with_capacity(config.decoder_hidden().len() + 2);
        sizes.push(config.latent_dim);
        sizes.extend_from_slice(config.decoder_hidden());
        sizes.push(config.input_dim);
        Self {
            layers: mlp(&sizes, device),
        }
    }

    /// Map a latent batch back to a dense reconstruction.
    pub fn forward(&self, latent: Tensor<2>) -> Tensor<2> {
        forward_mlp(&self.layers, latent)
    }

    /// Width of the reconstruction output.
    pub fn output_dim(&self) -> usize {
        self.layers
            .last()
            .map(|layer| {
                let [_, out] = layer.weight.val().dims();
                out
            })
            .unwrap_or(0)
    }
}

/// Schema-v1 autoencoder with independently callable encoder and decoder.
#[derive(Module, Debug)]
pub struct Autoencoder {
    /// Encoder module (can be used without the decoder).
    pub encoder: Encoder,
    /// Decoder module (accepts any latent tensor of the right width).
    pub decoder: Decoder,
    /// Configuration used to build this model.
    #[module(skip)]
    pub config: AutoencoderConfig,
}

impl Autoencoder {
    /// Build the model on `device` from `config`.
    ///
    /// # Errors
    /// Returns [`AutoencoderConfigError`] when `config` is invalid. Use
    /// [`AutoencoderConfig::new`] to construct an already-validated config, or
    /// [`AutoencoderConfig::init`] for the equivalent config-first entry point.
    pub fn new(
        config: &AutoencoderConfig,
        device: &Device,
    ) -> Result<Self, AutoencoderConfigError> {
        config.validate()?;
        Ok(Self::from_validated(config, device))
    }

    fn from_validated(config: &AutoencoderConfig, device: &Device) -> Self {
        Self {
            encoder: Encoder::from_validated(config, device),
            decoder: Decoder::from_validated(config, device),
            config: config.clone(),
        }
    }

    /// Encode dense inputs into latents.
    pub fn encode(&self, input: Tensor<2>) -> Tensor<2> {
        self.encoder.forward(input)
    }

    /// Decode latents into a dense reconstruction.
    pub fn decode(&self, latent: Tensor<2>) -> Tensor<2> {
        self.decoder.forward(latent)
    }

    /// Encode then decode, returning the dense reconstruction.
    pub fn forward(&self, input: Tensor<2>) -> Tensor<2> {
        self.decode(self.encode(input))
    }

    /// The configuration this model was built from.
    pub fn config(&self) -> &AutoencoderConfig {
        &self.config
    }

    /// Dense input / reconstruction width.
    pub fn input_dim(&self) -> usize {
        self.config.input_dim
    }

    /// Latent width.
    pub fn latent_dim(&self) -> usize {
        self.config.latent_dim
    }
}

// ---------------------------------------------------------------------------
// Output groups.
// ---------------------------------------------------------------------------

/// The reconstruction split into its three schema groups.
#[derive(Debug, Clone)]
pub struct OutputGroups {
    /// Card-location logits, shape `[batch, CARD_COUNT, LOCATION_CLASSES]`.
    pub card_logits: Tensor<3>,
    /// Binary logits, shape `[batch, binary_target_len()]`.
    pub binary_logits: Tensor<2>,
    /// Numeric outputs, shape `[batch, numeric_target_len()]`.
    pub numeric: Tensor<2>,
}

/// Group widths `(card, binary, numeric)` derived from schema constants.
pub fn group_widths() -> (usize, usize, usize) {
    (CARD_DIM, binary_target_len(), numeric_target_len())
}

/// Absolute column offsets of the binary features in the dense vector.
fn binary_columns() -> &'static [usize] {
    static COLUMNS: LazyLock<Vec<usize>> = LazyLock::new(|| {
        noncard_is_binary()
            .iter()
            .enumerate()
            .filter_map(|(offset, &is_binary)| is_binary.then_some(CARD_DIM + offset))
            .collect()
    });
    &COLUMNS
}

/// Absolute column offsets of the numeric features in the dense vector.
fn numeric_columns() -> &'static [usize] {
    static COLUMNS: LazyLock<Vec<usize>> = LazyLock::new(|| {
        noncard_is_binary()
            .iter()
            .enumerate()
            .filter_map(|(offset, &is_binary)| (!is_binary).then_some(CARD_DIM + offset))
            .collect()
    });
    &COLUMNS
}

fn index_tensor(columns: &[usize], device: &Device) -> Tensor<1, Int> {
    let values: Vec<i32> = columns.iter().map(|&column| column as i32).collect();
    Tensor::from_data(TensorData::new(values, [columns.len()]), device)
}

/// Split a dense reconstruction into card, binary, and numeric outputs.
///
/// Uses the card offset/width from the feature schema and the binary/numeric
/// interleaving from [`noncard_is_binary`].
///
/// # Panics
/// Panics if `output` is not `[batch, FeatureSchema::V1_INPUT_DIM]`.
pub fn split_output(output: Tensor<2>) -> OutputGroups {
    let [batch, width] = output.dims();
    assert_eq!(
        width,
        FeatureSchema::V1_INPUT_DIM,
        "reconstruction width must match feature schema v1"
    );

    let card_logits = output.clone().slice([0..batch, 0..CARD_DIM]).reshape([
        batch,
        CARD_COUNT,
        LOCATION_CLASSES,
    ]);

    let device = output.device();
    let binary_logits = output
        .clone()
        .select(1, index_tensor(binary_columns(), &device));
    let numeric = output.select(1, index_tensor(numeric_columns(), &device));

    OutputGroups {
        card_logits,
        binary_logits,
        numeric,
    }
}

// ---------------------------------------------------------------------------
// Composite loss.
// ---------------------------------------------------------------------------

/// Relative weights of the three reconstruction-loss groups.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LossWeights {
    /// Weight of categorical cross-entropy over card locations.
    pub card: f32,
    /// Weight of BCE-with-logits over binary features.
    pub binary: f32,
    /// Weight of MSE over numeric features.
    pub numeric: f32,
}

impl Default for LossWeights {
    fn default() -> Self {
        Self {
            card: 1.0,
            binary: 1.0,
            numeric: 1.0,
        }
    }
}

/// The weighted total plus the individual (unweighted) group losses.
#[derive(Debug, Clone)]
pub struct LossBreakdown {
    /// Weighted sum of all three groups.
    pub total: Tensor<1>,
    /// Categorical cross-entropy over card locations.
    pub card: Tensor<1>,
    /// BCE-with-logits over binary features.
    pub binary: Tensor<1>,
    /// Mean squared error over numeric features.
    pub numeric: Tensor<1>,
}

impl LossBreakdown {
    /// Scalar value of the weighted total.
    pub fn total_scalar(&self) -> f32 {
        self.total.clone().into_scalar()
    }

    /// Scalar value of the card group loss.
    pub fn card_scalar(&self) -> f32 {
        self.card.clone().into_scalar()
    }

    /// Scalar value of the binary group loss.
    pub fn binary_scalar(&self) -> f32 {
        self.binary.clone().into_scalar()
    }

    /// Scalar value of the numeric group loss.
    pub fn numeric_scalar(&self) -> f32 {
        self.numeric.clone().into_scalar()
    }
}

/// Compute the composite reconstruction loss for a batch.
///
/// - card group: categorical cross-entropy for each of the 160 card locations,
/// - binary group: BCE-with-logits for each binary feature,
/// - numeric group: mean squared error for each numeric feature.
///
/// Each group is a mean over its own elements, so the three terms stay
/// comparable and the default [`LossWeights`] gives them equal influence.
///
/// # Panics
/// Panics if the reconstruction shape or batch target widths are inconsistent.
pub fn composite_loss(
    reconstruction: Tensor<2>,
    batch: &Batch,
    weights: &LossWeights,
) -> LossBreakdown {
    let [rows, width] = reconstruction.dims();
    assert_eq!(rows, batch.batch_size, "reconstruction row count mismatch");
    assert_eq!(width, batch.input_dim, "reconstruction width mismatch");
    assert_eq!(width, FeatureSchema::V1_INPUT_DIM, "wrong feature schema");

    let (card_dim, binary_len, numeric_len) = group_widths();
    assert_eq!(batch.card_targets.len(), rows * CARD_COUNT, "card targets");
    assert_eq!(
        batch.binary_targets.len(),
        rows * binary_len,
        "binary targets"
    );
    assert_eq!(
        batch.numeric_targets.len(),
        rows * numeric_len,
        "numeric targets"
    );
    assert_eq!(card_dim, CARD_COUNT * LOCATION_CLASSES);

    let device = reconstruction.device();
    let groups = split_output(reconstruction);

    // Categorical cross-entropy over each card's location class.
    let card_targets = Tensor::<1, Int>::from_data(
        TensorData::new(
            batch
                .card_targets
                .iter()
                .map(|&class| class as i32)
                .collect::<Vec<_>>(),
            [rows * CARD_COUNT],
        ),
        &device,
    );
    let cross_entropy = CrossEntropyLossConfig::new()
        .with_logits(true)
        .init(&device);
    let card_loss = cross_entropy.forward(
        groups
            .card_logits
            .reshape([rows * CARD_COUNT, LOCATION_CLASSES]),
        card_targets,
    );

    // Binary cross-entropy with logits over the binary indicators.
    let binary_targets = Tensor::<2, Int>::from_data(
        TensorData::new(
            batch
                .binary_targets
                .iter()
                .map(|&value| i32::from(value >= 0.5))
                .collect::<Vec<_>>(),
            [rows, binary_len],
        ),
        &device,
    );
    let binary_entropy = BinaryCrossEntropyLossConfig::new()
        .with_logits(true)
        .init(&device);
    let binary_loss = binary_entropy.forward(groups.binary_logits, binary_targets);

    // Mean squared error over the numeric features.
    let numeric_targets = Tensor::<2>::from_data(
        TensorData::new(batch.numeric_targets.clone(), [rows, numeric_len]),
        &device,
    );
    let numeric_loss = MseLoss::new().forward(groups.numeric, numeric_targets, Reduction::Mean);

    let total = card_loss.clone() * weights.card
        + binary_loss.clone() * weights.binary
        + numeric_loss.clone() * weights.numeric;

    LossBreakdown {
        total,
        card: card_loss,
        binary: binary_loss,
        numeric: numeric_loss,
    }
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use burn::module::{ModuleVisitor, Param};
    use burn::optim::{AdamConfig, GradientsParams};
    use burn::tensor::{Gradients, Shape};

    use crate::dataset::loader::{Batcher, Sample, Split, INPUT_DIM};

    fn small_config() -> AutoencoderConfig {
        AutoencoderConfig::new(INPUT_DIM, 2, vec![16, 8, 2, 8, 16]).unwrap()
    }

    fn sample(row: usize) -> Sample {
        let mut card_classes = vec![0u8; CARD_COUNT];
        card_classes[0] = (1 + row % 21) as u8;
        Sample {
            game_id: format!("g{row}"),
            state_version: row as u64,
            round: 1,
            card_classes,
            numeric: (0..numeric_target_len())
                .map(|index| ((row * 3 + index) % 7) as f32 / 7.0)
                .collect(),
            binary: (0..binary_target_len())
                .map(|index| ((row + index) % 2) as f32)
                .collect(),
        }
    }

    fn batch(rows: usize) -> Batch {
        let samples: Vec<Sample> = (0..rows).map(sample).collect();
        Batcher::new(&samples, Split::Train, rows, 0)
            .batches(0)
            .remove(0)
    }

    fn input(batch: &Batch, device: &Device) -> Tensor<2> {
        Tensor::from_data(
            TensorData::new(
                batch.dense_inputs.clone(),
                [batch.batch_size, batch.input_dim],
            ),
            device,
        )
    }

    #[derive(Default)]
    struct GradientProbe {
        grads: Option<Gradients>,
        visited: usize,
        nonzero: usize,
    }

    impl ModuleVisitor for GradientProbe {
        fn visit_float<const D: usize>(&mut self, param: &Param<Tensor<D>>) {
            let Some(grads) = &self.grads else {
                return;
            };
            let Some(gradient) = param.val().grad(grads) else {
                return;
            };
            let data = gradient.to_data();
            if let Ok(values) = data.as_slice::<f32>() {
                self.visited += 1;
                if values
                    .iter()
                    .any(|value| value.is_finite() && *value != 0.0)
                {
                    self.nonzero += 1;
                }
            }
        }
    }

    #[test]
    fn config_defaults_and_validation() {
        let default = AutoencoderConfig::default();
        assert_eq!(default.input_dim, FeatureSchema::V1_INPUT_DIM);
        assert_eq!(default.latent_dim, 16);
        assert_eq!(default.hidden_sizes, vec![256, 64, 16, 64, 256]);
        assert_eq!(default.encoder_hidden(), &[256, 64]);
        assert_eq!(default.decoder_hidden(), &[64, 256]);
        default.validate().unwrap();

        use AutoencoderConfigError::*;
        assert_eq!(
            AutoencoderConfig::new(0, 2, vec![4, 2, 4]),
            Err(ZeroInputDim)
        );
        assert_eq!(
            AutoencoderConfig::new(8, 0, vec![4, 0, 4]),
            Err(ZeroLatentDim)
        );
        assert_eq!(AutoencoderConfig::new(8, 2, vec![]), Err(EmptyHiddenSizes));
        assert_eq!(
            AutoencoderConfig::new(8, 2, vec![4, 4]),
            Err(EvenHiddenSizes)
        );
        assert_eq!(
            AutoencoderConfig::new(8, 2, vec![4, 0, 4]),
            Err(ZeroHiddenSize { index: 1 })
        );
        assert_eq!(
            AutoencoderConfig::new(8, 2, vec![4, 8, 4]),
            Err(CentreMismatch {
                centre: 8,
                latent_dim: 2
            })
        );
        assert_eq!(
            AutoencoderConfig::new(8, 2, vec![4, 2, 8]),
            Err(AsymmetricHiddenSizes { index: 0 })
        );

        let json = serde_json::to_string(&default).unwrap();
        let restored: AutoencoderConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(default, restored);
    }

    #[test]
    fn invalid_config_is_rejected_by_every_constructor() {
        let device = cpu_device();
        let invalid = AutoencoderConfig {
            input_dim: INPUT_DIM,
            latent_dim: 2,
            hidden_sizes: vec![4, 8, 4], // centre must equal latent_dim
        };
        let expected = AutoencoderConfigError::CentreMismatch {
            centre: 8,
            latent_dim: 2,
        };

        assert_eq!(invalid.init(&device).err(), Some(expected.clone()));
        assert_eq!(
            Autoencoder::new(&invalid, &device).err(),
            Some(expected.clone())
        );
        assert_eq!(
            Encoder::new(&invalid, &device).err(),
            Some(expected.clone())
        );
        assert_eq!(Decoder::new(&invalid, &device).err(), Some(expected));
    }

    #[test]
    fn encode_decode_forward_shapes() {
        let device = cpu_device();
        let model = Autoencoder::new(&small_config(), &device).unwrap();
        let batch = batch(3);
        let x = input(&batch, &device);

        let latent = model.encode(x.clone());
        assert_eq!(latent.dims(), [3, 2]);

        let reconstructed = model.decode(latent.clone());
        assert_eq!(reconstructed.dims(), [3, INPUT_DIM]);

        assert_eq!(model.forward(x.clone()).dims(), [3, INPUT_DIM]);
        assert_eq!(model.input_dim(), INPUT_DIM);
        assert_eq!(model.latent_dim(), 2);
    }

    #[test]
    fn encoder_is_usable_without_decoder() {
        let device = cpu_device();
        let config = small_config();
        let encoder = Encoder::new(&config, &device).unwrap();
        assert_eq!(encoder.output_dim(), 2);

        let x = Tensor::<2>::zeros(Shape::new([2, INPUT_DIM]), &device);
        let latent = encoder.forward(x);
        assert_eq!(latent.dims(), [2, 2]);

        // Decoder takes an arbitrary latent tensor, independently of the encoder.
        let decoder = Decoder::new(&config, &device).unwrap();
        assert_eq!(decoder.output_dim(), INPUT_DIM);
        let arbitrary_latent = Tensor::<2>::zeros(Shape::new([2, 2]), &device);
        assert_eq!(decoder.forward(arbitrary_latent).dims(), [2, INPUT_DIM]);
    }

    #[test]
    fn split_output_uses_schema_offsets() {
        let device = cpu_device();
        let output = Tensor::<2>::zeros(Shape::new([4, INPUT_DIM]), &device);
        let groups = split_output(output);

        assert_eq!(groups.card_logits.dims(), [4, CARD_COUNT, LOCATION_CLASSES]);
        assert_eq!(groups.binary_logits.dims(), [4, binary_target_len()]);
        assert_eq!(groups.numeric.dims(), [4, numeric_target_len()]);
        assert_eq!(group_widths(), (CARD_DIM, 137, 88));
        assert_eq!(binary_target_len(), 137);
        assert_eq!(numeric_target_len(), 88);
    }

    #[test]
    fn composite_loss_is_finite_and_weights_apply() {
        let device = cpu_device();
        let model = Autoencoder::new(&small_config(), &device).unwrap();
        let batch = batch(3);
        let loss = composite_loss(
            model.forward(input(&batch, &device)),
            &batch,
            &LossWeights::default(),
        );

        assert!(loss.total_scalar().is_finite());
        assert!(loss.card_scalar().is_finite() && loss.card_scalar() >= 0.0);
        assert!(loss.binary_scalar().is_finite() && loss.binary_scalar() >= 0.0);
        assert!(loss.numeric_scalar().is_finite() && loss.numeric_scalar() >= 0.0);

        let zero = LossWeights {
            card: 0.0,
            binary: 0.0,
            numeric: 0.0,
        };
        let zero_loss = composite_loss(model.forward(input(&batch, &device)), &batch, &zero);
        assert_eq!(zero_loss.total_scalar(), 0.0);
    }

    #[test]
    fn parameters_have_nonzero_gradients() {
        let device = cpu_device();
        let model = Autoencoder::new(&small_config(), &device).unwrap().train();
        let batch = batch(2);
        let reconstruction = model.forward(input(&batch, &device));
        let loss = composite_loss(reconstruction, &batch, &LossWeights::default());
        let grads = loss.total.backward();

        let mut probe = GradientProbe {
            grads: Some(grads),
            ..Default::default()
        };
        model.visit(&mut probe);
        assert!(probe.visited > 0, "no parameter gradients were inspected");
        assert!(probe.nonzero > 0, "all parameter gradients were zero");
    }

    #[test]
    fn tiny_synthetic_overfit_decreases_loss() {
        let device = cpu_device();
        let mut model = Autoencoder::new(&small_config(), &device).unwrap().train();
        let batch = batch(8);
        let x = input(&batch, &device);
        let weights = LossWeights::default();

        let initial = composite_loss(model.forward(x.clone()), &batch, &weights).total_scalar();
        assert!(initial.is_finite() && initial > 0.0);

        let mut optimizer = AdamConfig::new().init();
        for _ in 0..30 {
            let reconstruction = model.forward(x.clone());
            let loss = composite_loss(reconstruction, &batch, &weights).total;
            let grads = GradientsParams::from_grads(loss.backward(), &model);
            model = optimizer.step(0.02, model, grads);
        }
        let final_loss = composite_loss(model.forward(x), &batch, &weights).total_scalar();

        assert!(final_loss.is_finite());
        assert!(
            final_loss < initial,
            "loss did not decrease: initial {initial}, final {final_loss}"
        );
    }
}
