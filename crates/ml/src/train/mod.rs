//! Training loops and evaluation.

pub mod artifact;
pub mod eval;
pub mod runner;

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
