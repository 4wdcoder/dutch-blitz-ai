//! Feature schema descriptor for schema version 1.

use serde::{Deserialize, Serialize};

/// Describes the fixed layout of a feature vector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureSchema {
    /// Schema version string.
    pub version: String,
    /// Total dense vector length.
    pub input_dim: usize,
    /// Offset and length of each feature group.
    pub groups: Vec<FeatureGroup>,
}

/// A named contiguous slice of a feature vector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureGroup {
    /// Group name.
    pub name: String,
    /// Start offset.
    pub offset: usize,
    /// Number of features.
    pub len: usize,
}

impl FeatureSchema {
    /// Schema version used by this implementation.
    pub const VERSION: &'static str = "ml-feature-schema-v1";

    /// Alias for [`VERSION`].
    pub const SCHEMA_VERSION: &'static str = Self::VERSION;

    /// Total dense dimension for schema v1.
    pub const V1_INPUT_DIM: usize = 3745;

    /// Build the canonical v1 schema descriptor.
    pub fn v1() -> Self {
        Self {
            version: Self::VERSION.to_owned(),
            input_dim: Self::V1_INPUT_DIM,
            groups: vec![
                FeatureGroup {
                    name: "card_location".to_owned(),
                    offset: 0,
                    len: 3520,
                },
                FeatureGroup {
                    name: "player".to_owned(),
                    offset: 3520,
                    len: 152,
                },
                FeatureGroup {
                    name: "central_dutch".to_owned(),
                    offset: 3672,
                    len: 64,
                },
                FeatureGroup {
                    name: "context".to_owned(),
                    offset: 3736,
                    len: 9,
                },
            ],
        }
    }

    /// Alias for [`v1`].
    pub fn new() -> Self {
        Self::v1()
    }

    /// Alias for [`v1`].
    pub fn default_schema() -> Self {
        Self::v1()
    }
}

impl Default for FeatureSchema {
    fn default() -> Self {
        Self::v1()
    }
}
