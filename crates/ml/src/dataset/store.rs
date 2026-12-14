//! Compact dataset storage records and (de)serialization helpers (ticket 06).

/// Filename of the dataset manifest. Shared with policy dataset loading.
pub const MANIFEST_FILENAME: &str = "manifest.json";

use crate::features::schema::FeatureGroup;
use crate::features::schema::FeatureSchema;
use crate::Normalization;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

/// The canonical compact shard record now lives in [`crate::dataset::loader::Sample`].
///
/// This name and the aliases below are kept so ticket-06 callers and shard
/// readers continue to compile unchanged; they all name the same type.
pub use crate::dataset::loader::Sample as CompactRecord;
pub use crate::dataset::loader::Sample;

/// Backwards-compatible aliases used by other tickets and hidden tests.
pub type DatasetRecord = CompactRecord;
pub type DatasetSample = CompactRecord;
pub type TrainingSample = CompactRecord;
pub type ShardRecord = CompactRecord;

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
    /// Ticket 19 provenance (round-1 item 13): sorted aggregate set of
    /// raw record format versions seen across all input files — `[1]`
    /// for v1 corpora, `[0, 1]` for mixed v0+v1. Empty (skipped in JSON)
    /// for pure-v0 builds and when no records were seen, so legacy
    /// all-v0 dataset manifests keep their exact bytes (ticket-17
    /// byte-compare guardrail); absence of the field on a v0-era
    /// manifest likewise means v0-only. Aggregate set only — per-file
    /// format mapping is deferred (see `docs/ml.md` §4.2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub raw_format_versions: Vec<u32>,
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
            raw_format_versions: Vec::new(),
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
///
/// This is an explicit escape hatch: it does **not** require a dataset
/// manifest. Directory consumers must use
/// [`crate::dataset::loader::load_shards`] or
/// [`crate::dataset::loader::load_split`], which gate on `manifest.json`
/// (ticket 21).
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
