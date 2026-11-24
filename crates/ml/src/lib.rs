//! Machine-learning support for Dutch Blitz: feature extraction, datasets, models, and training.

pub mod dataset;
pub mod features;
pub mod model;
pub mod train;

pub use dataset::loader::{Batch, Batcher, Sample, Shards, Split};
pub use features::card_encoder::CardLocationFeatures;
pub use features::schema::FeatureSchema;
pub use features::state_encoder::{EncodedState, Normalization, StateEncoder};

#[doc(hidden)]
pub use burn as _burn;
#[doc(hidden)]
pub use dutch_blitz_protocol as _protocol;
#[doc(hidden)]
pub use rand as _rand;
