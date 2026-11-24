//! Burn candidate-scoring policy (ticket 11).
//!
//! The policy reuses the ticket-10 [`Encoder`] (optionally frozen during
//! training) and scores a variable-length candidate list without padding: the
//! state is encoded once, its latent vector is repeated for each candidate,
//! concatenated with that candidate's fixed-width features, and pushed through
//! a small MLP that emits exactly one logit per candidate. A softmax/listwise
//! cross-entropy then targets the recorded choice.
//!
//! Burn types stay inside this module and [`crate::train::policy`]. Ticket 12
//! should call the protocol-typed API on [`crate::train::PolicyArtifact`].

use burn::module::Module;
use burn::nn::loss::CrossEntropyLossConfig;
use burn::nn::{Linear, LinearConfig};
use burn::tensor::activation::relu;
use burn::tensor::{Device, Int, Tensor, TensorData};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::dataset::loader::INPUT_DIM;
use crate::features::candidate_encoder::CANDIDATE_DIM;
use crate::model::autoencoder::{cpu_device, Encoder};

/// Errors from configuring or executing the candidate-scoring model.
#[derive(Debug, Error)]
pub enum PolicyModelError {
    /// The architecture configuration is inconsistent.
    #[error("policy model configuration: {0}")]
    InvalidConfig(String),
    /// A candidate list was empty; listwise scoring needs a target.
    #[error("candidate list is empty")]
    EmptyCandidates,
    /// Candidate features were not a whole number of rows.
    #[error("candidate feature length {got} is not a multiple of {expected}")]
    CandidateLength {
        /// Expected per-row width.
        expected: usize,
        /// Actual flat length.
        got: usize,
    },
    /// A dense state vector had the wrong width.
    #[error("state length {got} != {expected}")]
    StateLength {
        /// Expected width.
        expected: usize,
        /// Actual width.
        got: usize,
    },
    /// A tensor did not contain `f32` values.
    #[error("policy tensor data: {0}")]
    TensorData(String),
}

/// Architecture of the candidate-scoring head.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyConfig {
    /// Width of the dense state vector (feature schema v1).
    pub state_dim: usize,
    /// Width of the base encoder's latent vector.
    pub latent_dim: usize,
    /// Width of one encoded candidate.
    pub candidate_dim: usize,
    /// Hidden widths of the scoring MLP (its output width is always 1).
    pub head_hidden: Vec<usize>,
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            state_dim: INPUT_DIM,
            latent_dim: 16,
            candidate_dim: CANDIDATE_DIM,
            head_hidden: vec![64],
        }
    }
}

impl PolicyConfig {
    /// Build and validate a configuration.
    pub fn new(
        state_dim: usize,
        latent_dim: usize,
        candidate_dim: usize,
        head_hidden: Vec<usize>,
    ) -> Result<Self, PolicyModelError> {
        let config = Self {
            state_dim,
            latent_dim,
            candidate_dim,
            head_hidden,
        };
        config.validate()?;
        Ok(config)
    }

    /// Validate every dimension.
    pub fn validate(&self) -> Result<(), PolicyModelError> {
        let invalid = |message: String| PolicyModelError::InvalidConfig(message);
        if self.state_dim != INPUT_DIM {
            return Err(invalid(format!(
                "state dimension {} != {INPUT_DIM}",
                self.state_dim
            )));
        }
        if self.latent_dim == 0 {
            return Err(invalid("latent_dim must be greater than zero".to_owned()));
        }
        if self.candidate_dim != CANDIDATE_DIM {
            return Err(invalid(format!(
                "candidate dimension {} != {CANDIDATE_DIM}",
                self.candidate_dim
            )));
        }
        if self.head_hidden.is_empty() {
            return Err(invalid("head_hidden must not be empty".to_owned()));
        }
        if self.head_hidden.contains(&0) {
            return Err(invalid("head_hidden widths must be positive".to_owned()));
        }
        Ok(())
    }

    /// Width of the vector fed to the scoring MLP.
    pub fn head_input_dim(&self) -> usize {
        self.latent_dim + self.candidate_dim
    }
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

/// Scoring MLP: `[latent + candidate, …hidden…, 1]`.
#[derive(Module, Debug)]
pub struct ScoringHead {
    layers: Vec<Linear>,
}

impl ScoringHead {
    /// Initialize the head for `config` on `device`.
    pub fn new(config: &PolicyConfig, device: &Device) -> Result<Self, PolicyModelError> {
        config.validate()?;
        let mut sizes = Vec::with_capacity(config.head_hidden.len() + 2);
        sizes.push(config.head_input_dim());
        sizes.extend_from_slice(&config.head_hidden);
        sizes.push(1);
        let layers = sizes
            .windows(2)
            .map(|pair| LinearConfig::new(pair[0], pair[1]).init(device))
            .collect();
        Ok(Self { layers })
    }

    /// Emit one scalar logit per input row.
    pub fn forward(&self, input: Tensor<2>) -> Tensor<2> {
        forward_mlp(&self.layers, input)
    }

    /// Number of parameters in the final layer's output (always one).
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

/// The full candidate-scoring policy: base encoder plus scoring head.
#[derive(Module, Debug)]
pub struct CandidateScoringPolicy {
    /// Reused ticket-10 encoder (initially loaded from the base artifact).
    pub encoder: Encoder,
    /// Trainable scoring head; also used to freeze the encoder by grad filtering.
    pub head: ScoringHead,
    /// Non-trainable architecture description.
    #[module(skip)]
    pub config: PolicyConfig,
}

impl CandidateScoringPolicy {
    /// Assemble a policy from an already-built base encoder.
    ///
    /// # Errors
    /// Fails when `config` is invalid or the encoder width disagrees with it.
    pub fn new(
        encoder: Encoder,
        config: &PolicyConfig,
        device: &Device,
    ) -> Result<Self, PolicyModelError> {
        config.validate()?;
        if encoder.output_dim() != config.latent_dim {
            return Err(PolicyModelError::InvalidConfig(format!(
                "encoder output {} != configured latent dimension {}",
                encoder.output_dim(),
                config.latent_dim
            )));
        }
        let head = ScoringHead::new(config, device)?;
        Ok(Self {
            encoder,
            head,
            config: config.clone(),
        })
    }

    /// Score one decision, returning one logit per candidate.
    ///
    /// `state` must be a dense state vector of width `config.state_dim` and
    /// `candidate_features` a row-major `[n, config.candidate_dim]` vector with
    /// `n > 0`. Empty lists and partial rows are rejected, never padded.
    pub fn score(
        &self,
        state: &[f32],
        candidate_features: &[f32],
        device: &Device,
    ) -> Result<Vec<f32>, PolicyModelError> {
        if candidate_features.is_empty() {
            return Err(PolicyModelError::EmptyCandidates);
        }
        if !candidate_features
            .len()
            .is_multiple_of(self.config.candidate_dim)
        {
            return Err(PolicyModelError::CandidateLength {
                expected: self.config.candidate_dim,
                got: candidate_features.len(),
            });
        }
        if state.len() != self.config.state_dim {
            return Err(PolicyModelError::StateLength {
                expected: self.config.state_dim,
                got: state.len(),
            });
        }
        let candidates = candidate_features.len() / self.config.candidate_dim;
        let state_tensor = Tensor::<2>::from_data(
            TensorData::new(state.to_vec(), [1, self.config.state_dim]),
            device,
        );
        let candidate_tensor = Tensor::<2>::from_data(
            TensorData::new(
                candidate_features.to_vec(),
                [candidates, self.config.candidate_dim],
            ),
            device,
        );
        let logits = self.forward(state_tensor, candidate_tensor)?;
        let data = logits.to_data();
        let values = data
            .as_slice::<f32>()
            .map_err(|err| PolicyModelError::TensorData(format!("expected f32 logits: {err:?}")))?;
        Ok(values.to_vec())
    }

    /// Forward pass: `[1, state_dim]` + `[n, candidate_dim]` → `[n, 1]`.
    ///
    /// # Errors
    /// Rejects empty candidate lists and inconsistent tensor widths.
    pub fn forward(
        &self,
        state: Tensor<2>,
        candidates: Tensor<2>,
    ) -> Result<Tensor<2>, PolicyModelError> {
        let [state_rows, state_dim] = state.dims();
        let [candidate_rows, candidate_dim] = candidates.dims();
        if state_rows != 1 || state_dim != self.config.state_dim {
            return Err(PolicyModelError::StateLength {
                expected: self.config.state_dim,
                got: state_dim,
            });
        }
        if candidate_rows == 0 {
            return Err(PolicyModelError::EmptyCandidates);
        }
        if candidate_dim != self.config.candidate_dim {
            return Err(PolicyModelError::CandidateLength {
                expected: self.config.candidate_dim,
                got: candidate_dim,
            });
        }

        let latent = self.encoder.forward(state);
        let [_, latent_dim] = latent.dims();
        let repeated = latent.repeat_dim(0, candidate_rows);
        let joined = Tensor::cat(vec![repeated, candidates], 1);
        debug_assert_eq!(joined.dims(), [candidate_rows, latent_dim + candidate_dim]);
        Ok(self.head.forward(joined))
    }

    /// Convenience wrapper using the crate's CPU device.
    pub fn score_cpu(
        &self,
        state: &[f32],
        candidate_features: &[f32],
    ) -> Result<Vec<f32>, PolicyModelError> {
        self.score(state, candidate_features, &cpu_device())
    }
}

/// Softmax/listwise cross-entropy of one logit vector toward `chosen_index`.
///
/// `logits` has shape `[1, n]`; the returned scalar is the negative
/// log-likelihood of the recorded choice.
pub fn policy_nll(logits: Tensor<2>, chosen_index: usize, device: &Device) -> Tensor<1> {
    let [rows, n] = logits.dims();
    assert_eq!(rows, 1, "policy_nll expects one decision per call");
    assert!(chosen_index < n, "chosen index outside candidate list");
    let target =
        Tensor::<1, Int>::from_data(TensorData::new(vec![chosen_index as i32], [1]), device);
    CrossEntropyLossConfig::new()
        .with_logits(true)
        .init(device)
        .forward(logits, target)
}

/// Scalar NLL computed from already-materialised logits (metrics only).
pub fn nll_from_logits(logits: &[f32], chosen_index: usize) -> f32 {
    assert!(!logits.is_empty(), "empty candidate list");
    assert!(
        chosen_index < logits.len(),
        "chosen index outside candidate list"
    );
    let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sum_exp: f32 = logits.iter().map(|&value| (value - max).exp()).sum();
    max + sum_exp.ln() - logits[chosen_index]
}

/// Index of the largest logit; ties resolve to the earliest candidate.
pub fn argmax(logits: &[f32]) -> Option<usize> {
    logits
        .iter()
        .enumerate()
        .reduce(|best, current| if current.1 > best.1 { current } else { best })
        .map(|(index, _)| index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::autoencoder::{Autoencoder, AutoencoderConfig};

    fn model(latent_dim: usize, hidden: Vec<usize>) -> CandidateScoringPolicy {
        let device = cpu_device();
        let config = AutoencoderConfig::new(INPUT_DIM, latent_dim, vec![8, latent_dim, 8]).unwrap();
        let autoencoder = Autoencoder::new(&config, &device).unwrap();
        let policy_config =
            PolicyConfig::new(INPUT_DIM, latent_dim, CANDIDATE_DIM, hidden).unwrap();
        CandidateScoringPolicy::new(autoencoder.encoder, &policy_config, &device).unwrap()
    }

    fn state() -> Vec<f32> {
        vec![0.25f32; INPUT_DIM]
    }

    fn candidate_rows(n: usize) -> Vec<f32> {
        vec![0.5f32; n * CANDIDATE_DIM]
    }

    #[test]
    fn config_validation() {
        let default = PolicyConfig::default();
        assert_eq!(default.state_dim, INPUT_DIM);
        assert_eq!(default.candidate_dim, CANDIDATE_DIM);
        default.validate().unwrap();
        assert!(PolicyConfig::new(3, 2, CANDIDATE_DIM, vec![4]).is_err());
        assert!(PolicyConfig::new(INPUT_DIM, 0, CANDIDATE_DIM, vec![4]).is_err());
        assert!(PolicyConfig::new(INPUT_DIM, 2, 3, vec![4]).is_err());
        assert!(PolicyConfig::new(INPUT_DIM, 2, CANDIDATE_DIM, vec![]).is_err());
        assert_eq!(default.head_input_dim(), default.latent_dim + CANDIDATE_DIM);
    }

    #[test]
    fn one_logit_per_candidate_and_deterministic() {
        let policy = model(2, vec![8]);
        for n in 1..=5 {
            let logits = policy.score_cpu(&state(), &candidate_rows(n)).unwrap();
            assert_eq!(logits.len(), n);
            assert!(logits.iter().all(|value| value.is_finite()));
            assert_eq!(
                logits,
                policy.score_cpu(&state(), &candidate_rows(n)).unwrap()
            );
        }
    }

    #[test]
    fn rejects_empty_lists_and_partial_rows() {
        let policy = model(2, vec![8]);
        assert!(matches!(
            policy.score_cpu(&state(), &[]),
            Err(PolicyModelError::EmptyCandidates)
        ));
        assert!(matches!(
            policy.score_cpu(&state(), &[0.0; CANDIDATE_DIM - 1]),
            Err(PolicyModelError::CandidateLength { .. })
        ));
        assert!(matches!(
            policy.score_cpu(&[], &candidate_rows(1)),
            Err(PolicyModelError::StateLength { .. })
        ));
    }

    #[test]
    fn nll_and_argmax_tie_breaking() {
        let logits = [1.0f32, 2.0, 3.0];
        // log(e^1 + e^2 + e^3) - 3 = log(1 + e^-1 + e^-2) ~= 0.407606.
        let expected = 0.40760596f32;
        assert!(
            (nll_from_logits(&logits, 2) - expected).abs() < 1e-6,
            "nll {} != expected {expected}",
            nll_from_logits(&logits, 2)
        );
        assert!(nll_from_logits(&logits, 2) < nll_from_logits(&logits, 0));
        assert_eq!(argmax(&logits), Some(2));
        assert_eq!(argmax(&[1.0, 1.0]), Some(0));
        assert_eq!(argmax(&[]), None);
    }

    #[test]
    fn burn_cross_entropy_matches_reference_nll() {
        let device = cpu_device();
        let logits = vec![0.1f32, 1.2, -0.4, 2.0];
        let tensor =
            Tensor::<2>::from_data(TensorData::new(logits.clone(), [1, logits.len()]), &device);
        let burn_nll: f32 = policy_nll(tensor, 1, &device).into_scalar();
        let reference = nll_from_logits(&logits, 1);
        assert!(
            (burn_nll - reference).abs() < 1e-5,
            "burn {burn_nll} vs reference {reference}"
        );
    }
}
