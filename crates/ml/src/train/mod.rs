//! Training loops and evaluation.

pub mod eval;
pub mod runner;

pub use eval::{batch_input, evaluate, LossAccumulator, LossMetrics, LossValues};

pub use runner::{
    hidden_sizes_for, load_checkpoint, load_model_from_checkpoint, model_config, save_checkpoint,
    train_autoencoder, EpochMetric, MetricAliases, RunManifest, TrainError, TrainReport,
    TrainingConfig, ARTIFACT_VERSION, BEST_CHECKPOINT, BEST_OPTIMIZER, CONFIG_FILE,
    LAST_CHECKPOINT, LAST_OPTIMIZER, LEGACY_MODEL_CHECKPOINT, MANIFEST_FILE, METRICS_FILE,
    MODEL_CHECKPOINT,
};
