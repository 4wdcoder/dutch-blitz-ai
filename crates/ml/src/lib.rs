//! Machine-learning support for Dutch Blitz: feature extraction, datasets, models, and training.

pub mod dataset;
pub mod features;
pub mod model;
pub mod train;

pub use dataset::loader::{Batch, Batcher, Sample, Shards, Split};
pub use dataset::policy::{
    load_policy_dataset, PolicyDataset, PolicyFilterCounts, PolicySample, RawCandidate,
    RawTransition, TeacherSelection,
};
pub use features::candidate_encoder::{
    encode_candidate, encode_candidates, ActionType, CandidateEncoder, CANDIDATE_DIM,
    CANDIDATE_SCHEMA_VERSION,
};
pub use features::card_encoder::CardLocationFeatures;
pub use features::schema::FeatureSchema;
pub use features::state_encoder::{EncodedState, Normalization, StateEncoder};

// Ticket-12 inference entry point. Burn stays behind `PolicyArtifact`:
// `PolicyArtifact::load(dir)` followed by `score_candidates(&PublicGameView,
// &[GameAction])` (or `choose_action`) needs only protocol types and plain
// `Vec<f32>` / `GameAction` values. See `train::policy` for the full API.
pub use train::policy::{
    compiled_normalization, validate_compiled_normalization, PolicyArtifact, PolicyArtifactError,
    PolicyTrainConfig, PolicyTrainError, PolicyTrainReport,
};
// Ticket 14: `train_selfplay` starts from a supervised artifact and writes a
// new one. Burn still never crosses the `PolicyArtifact` / `PolicyManifest` API.
pub use train::selfplay::{
    train_selfplay, RewardConfig, RlManifest, SelfPlayConfig, SelfPlayError, SelfPlayMetrics,
    SelfPlayReport, SelfPlayTerminal, SelfPlayTrajectory, SelfPlayTransition, ShapingMode,
    RL_ALGORITHM,
};

#[doc(hidden)]
pub use burn as _burn;
#[doc(hidden)]
pub use dutch_blitz_protocol as _protocol;
#[doc(hidden)]
pub use rand as _rand;
