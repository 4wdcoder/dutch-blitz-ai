//! Training loops and evaluation.

pub mod artifact;
pub mod eval;
pub mod policy;
pub mod runner;
pub mod selfplay;

pub use eval::{
    batch_input, evaluate, evaluate_detailed, export_latents, tensor_f32_data, LatentRow,
    LossAccumulator, LossMetrics, LossValues, Phase, RoundBucket, SampleMetrics, SliceAccumulator,
    SliceMetrics, TensorDataError, TestMetricSummary, DUTCH_BINARY_SLOTS, PHASE_BINARY_OFFSET,
    PHASE_COUNT, PLAYER_BINARY_SLOTS,
};

pub use artifact::{
    read_eval_json, read_latent_csv, read_manifest, summarize, validate_dataset, validate_manifest,
    write_eval_json, write_latent_csv, write_manifest_json, Artifact, ArtifactError, EvalRecord,
    EVAL_FILE, LATENT_FILE,
};

pub use runner::{
    hidden_sizes_for, load_checkpoint, load_model_from_checkpoint, model_config, save_checkpoint,
    train_autoencoder, EpochMetric, MetricAliases, RunManifest, TrainError, TrainReport,
    TrainingConfig, ARTIFACT_VERSION, BEST_CHECKPOINT, BEST_OPTIMIZER, CONFIG_FILE,
    LAST_CHECKPOINT, LAST_OPTIMIZER, LEGACY_MODEL_CHECKPOINT, MANIFEST_FILE, METRICS_FILE,
    MODEL_CHECKPOINT, MODEL_VERSION,
};

// `PolicyArtifact` is the deliberate inference boundary: it takes protocol
// types and returns plain values, so ticket 12's bot crate needs no Burn.
pub use policy::{
    build_policy, compiled_normalization, evaluate_policy, load_policy_checkpoint,
    read_manifest as read_policy_manifest, save_policy_checkpoint, train_policy,
    validate_compiled_normalization, validate_dataset as validate_policy_dataset,
    validate_manifest as validate_policy_manifest, write_manifest_json as write_policy_manifest,
    ActionTypeBreakdown, ActionTypeMetric, BaseEncoderRef, PolicyArtifact, PolicyArtifactError,
    PolicyConfig, PolicyEpochMetric, PolicyEvalMetrics, PolicyManifest, PolicyMetrics,
    PolicyTrainConfig, PolicyTrainError, PolicyTrainReport, POLICY_ARTIFACT_VERSION,
    POLICY_BEST_CHECKPOINT, POLICY_BEST_OPTIMIZER, POLICY_CONFIG_FILE, POLICY_LAST_CHECKPOINT,
    POLICY_LAST_OPTIMIZER, POLICY_LEGACY_MODEL_CHECKPOINT, POLICY_MANIFEST_FILE,
    POLICY_METRICS_FILE, POLICY_MODEL_CHECKPOINT, POLICY_MODEL_VERSION,
};

// Ticket 14: experimental self-play fine-tuning. The supervised artifact stays
// loadable by the same `PolicyArtifact` API; RL provenance lives in `RlManifest`.
pub use selfplay::{
    episode_reward, legal_actions, outcome_reward, shaping_delta, train_selfplay, RewardConfig,
    RlManifest, SelfPlayConfig, SelfPlayError, SelfPlayMetrics, SelfPlayReport, SelfPlayTerminal,
    SelfPlayTrajectory, SelfPlayTransition, ShapingMode, RL_ALGORITHM, RL_CONFIG_FILE,
    RL_MANIFEST_FILE, RL_TRAJECTORIES_FILE,
};
