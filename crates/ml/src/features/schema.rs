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
}
