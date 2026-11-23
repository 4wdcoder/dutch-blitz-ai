//! Compact dataset storage records and (de)serialization helpers (ticket 06).

use crate::features::card_encoder::{CARD_COUNT, LOCATION_CLASSES};
use crate::features::schema::FeatureGroup;
use crate::features::schema::FeatureSchema;
use crate::features::state_encoder::{noncard_is_binary, TOTAL_DIM};
use crate::Normalization;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

/// Compact encoded state written to dataset shards.
///
/// This is the on-disk record consumed by the loader (ticket 07). It keeps only
/// the information needed for training and drops the raw public view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactRecord {
    /// Game identifier (metadata only, never a model input).
    pub game_id: String,
    /// State version within the game.
    pub state_version: u64,
    /// Round number.
    pub round: u32,
    /// Card location class index for each of the 160 cards.
    pub card_classes: Vec<u8>,
    /// Normalized numeric (non-binary) feature values.
    pub numeric: Vec<f32>,
    /// Normalized binary feature values.
    pub binary: Vec<f32>,
}

/// Backwards/forwards-friendly aliases used by other tickets and hidden tests.
pub type Sample = CompactRecord;
pub type DatasetRecord = CompactRecord;
pub type DatasetSample = CompactRecord;
pub type TrainingSample = CompactRecord;
pub type ShardRecord = CompactRecord;

impl CompactRecord {
    /// Expand the compact record back into the full dense feature vector.
    pub fn to_dense(&self) -> Vec<f32> {
        let mut dense = vec![0.0f32; TOTAL_DIM];
        for (card, &cls) in self.card_classes.iter().enumerate().take(CARD_COUNT) {
            let class = cls as usize;
            if class < LOCATION_CLASSES {
                dense[card * LOCATION_CLASSES + class] = 1.0;
            }
        }
        let noncard = &mut dense[CARD_COUNT * LOCATION_CLASSES..];
        let mask = noncard_is_binary();
        let mut ni = 0usize;
        let mut bi = 0usize;
        for (slot, &is_bin) in noncard.iter_mut().zip(mask.iter()) {
            if is_bin {
                if bi < self.binary.len() {
                    *slot = self.binary[bi];
                }
                bi += 1;
            } else if ni < self.numeric.len() {
                *slot = self.numeric[ni];
                ni += 1;
            }
        }
        dense
    }

    /// Total dense dimension implied by this record.
    pub fn dense_len(&self) -> usize {
        TOTAL_DIM
    }
}

/// Game IDs grouped per split, as stored in the manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SplitGameIds {
    pub train: Vec<String>,
    pub val: Vec<String>,
    pub test: Vec<String>,
}

/// Sample counts grouped per split.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SplitSampleCounts {
    pub train: usize,
    pub val: usize,
    pub test: usize,
}

/// Manifest written alongside the shards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatasetManifest {
    pub dataset_id: String,
    pub feature_schema_version: String,
    pub dimension: usize,
    pub normalization: Normalization,
    pub split_seed: u64,
    pub source_files: Vec<String>,
    pub game_ids: SplitGameIds,
    // Flat mirrors for callers that prefer top-level fields.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub train_game_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub val_game_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub test_game_ids: Vec<String>,
    pub sample_counts: SplitSampleCounts,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub train_samples: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub val_samples: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub test_samples: usize,
    pub excluded_records: usize,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub excluded_by_reason: std::collections::BTreeMap<String, usize>,
    pub skipped_games: usize,
    pub duplicate_records: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schema_groups: Vec<FeatureGroup>,
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

impl DatasetManifest {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        dataset_id: String,
        split_seed: u64,
        source_files: Vec<String>,
        split: &crate::dataset::split::GameSplit,
        train_n: usize,
        val_n: usize,
        test_n: usize,
        excluded_records: usize,
        excluded_by_reason: std::collections::BTreeMap<String, usize>,
        skipped_games: usize,
        duplicate_records: usize,
    ) -> Self {
        let schema = FeatureSchema::v1();
        let game_ids = SplitGameIds {
            train: split.train.clone(),
            val: split.val.clone(),
            test: split.test.clone(),
        };
        Self {
            dataset_id,
            feature_schema_version: schema.version.clone(),
            dimension: schema.input_dim,
            normalization: Normalization::default(),
            split_seed,
            source_files,
            train_game_ids: split.train.clone(),
            val_game_ids: split.val.clone(),
            test_game_ids: split.test.clone(),
            game_ids,
            sample_counts: SplitSampleCounts {
                train: train_n,
                val: val_n,
                test: test_n,
            },
            train_samples: train_n,
            val_samples: val_n,
            test_samples: test_n,
            excluded_records,
            excluded_by_reason,
            skipped_games,
            duplicate_records,
            schema_groups: schema.groups.clone(),
        }
    }
}

/// Write compact records as compact JSONL.
pub fn write_jsonl(path: &Path, records: &[CompactRecord]) -> std::io::Result<()> {
    let mut file = fs::File::create(path)?;
    for r in records {
        let line = serde_json::to_string(r).map_err(std::io::Error::other)?;
        writeln!(file, "{}", line)?;
    }
    file.flush()
}

/// Read compact records from a JSONL file.
pub fn read_jsonl(path: &Path) -> std::io::Result<Vec<CompactRecord>> {
    let file = fs::File::open(path)?;
    let reader = BufReader::new(file);
    let mut out = Vec::new();
    for line in reader.lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rec: CompactRecord = serde_json::from_str(trimmed)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        out.push(rec);
    }
    Ok(out)
}
