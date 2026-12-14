//! Build a compact dataset from collector JSONL (ticket 06; plain
//! `.jsonl` and zstd `.jsonl.zst` since ticket 18).

use crate::dataset::integrity::{self, IntegrityError};
use crate::dataset::raw_io::{
    dedupe_raw_files, is_raw_jsonl, open_raw_jsonl, RawRecordError, RawRecordReader, RAW_FORMAT_V0,
};
use crate::dataset::split;
use crate::dataset::store::{write_jsonl, CompactRecord, DatasetManifest};
use crate::features::snapshot::RawRecord;
use crate::features::state_encoder::StateEncoder;
use crate::features::validation;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct BuildDatasetConfig {
    pub inputs: Vec<PathBuf>,
    pub output: PathBuf,
    pub seed: u64,
    pub dataset_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BuildDatasetReport {
    pub dataset_id: String,
    pub source_files: Vec<String>,
    pub game_count: usize,
    pub train_games: usize,
    pub val_games: usize,
    pub test_games: usize,
    pub train_samples: usize,
    pub val_samples: usize,
    pub test_samples: usize,
    pub total_samples: usize,
    pub excluded_records: usize,
    pub excluded_by_reason: BTreeMap<String, usize>,
    pub skipped_games: usize,
    pub duplicate_records: usize,
    /// Ticket 19 provenance: sorted set of raw format versions seen
    /// across all inputs (empty when no records were seen; see
    /// `DatasetManifest::raw_format_versions` aggregate-set contract).
    pub raw_format_versions: Vec<u32>,
}

#[derive(Debug, thiserror::Error)]
pub enum BuildDatasetError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// A raw input file could not be opened/read/decoded (ticket 18 round-1
    /// item 10); `path` names the offending file, mirroring `policy.rs`.
    #[error("io error at {path}: {source}")]
    IoAt {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("integrity error: {0}")]
    Integrity(#[from] IntegrityError),
    #[error("{0}")]
    Other(String),
}

pub fn build_dataset(config: BuildDatasetConfig) -> Result<BuildDatasetReport, BuildDatasetError> {
    // Collect input files.
    let files = collect_files(&config.inputs)?;
    if files.is_empty() {
        return Err(BuildDatasetError::Other("no input files found".to_owned()));
    }
    let source_files: Vec<String> = files.iter().map(|p| p.display().to_string()).collect();

    let dataset_id = config
        .dataset_id
        .clone()
        .unwrap_or_else(|| format!("dataset-{}", config.seed));

    // Processing state.
    let mut excluded_total: usize = 0;
    let mut excluded_by_reason: BTreeMap<String, usize> = BTreeMap::new();
    let mut duplicate_records: usize = 0;
    let mut seen_games: HashSet<String> = HashSet::new();
    let mut valid_games: HashSet<String> = HashSet::new();
    let mut records_by_game: BTreeMap<String, Vec<CompactRecord>> = BTreeMap::new();
    let mut dedup: HashSet<(String, u64)> = HashSet::new();
    // Ticket 19: per-file raw format detection for manifest provenance.
    let mut input_formats: HashSet<u32> = HashSet::new();

    for file in &files {
        // Stream decoded records (plain or zstd by extension; v0 or v1
        // raw format by the file's header record, ticket 19). A
        // decompression or UTF-8 failure aborts the build rather than
        // silently dropping the tail of a game file; invalid JSON/format
        // *lines* are still counted as excluded below. Decoding (header
        // seat map, card tuples, observation_after backfill) happens
        // BEFORE validation/dedupe, so owner/card-identity validation
        // always sees the reconstructed v0 records.
        let io_at = |source: std::io::Error| BuildDatasetError::IoAt {
            path: file.display().to_string(),
            source,
        };
        let mut reader = RawRecordReader::new(BufReader::new(open_raw_jsonl(file).map_err(io_at)?));
        for item in &mut reader {
            let value = match item {
                Ok(value) => value,
                Err(RawRecordError::Io { source, .. }) => return Err(io_at(source)),
                // Round-1 item 11: raw-format decode failures get their
                // own exclusion bucket, distinct from malformed JSON.
                Err(e @ RawRecordError::Format { .. }) => {
                    excluded_total += 1;
                    *excluded_by_reason
                        .entry(format!("invalid_raw_format: {}", e))
                        .or_insert(0) += 1;
                    continue;
                }
                Err(e) => {
                    excluded_total += 1;
                    *excluded_by_reason
                        .entry(format!("invalid_json: {}", e))
                        .or_insert(0) += 1;
                    continue;
                }
            };
            let rec: RawRecord = match serde_json::from_value(value) {
                Ok(r) => r,
                Err(e) => {
                    excluded_total += 1;
                    *excluded_by_reason
                        .entry(format!("invalid_json: {}", e))
                        .or_insert(0) += 1;
                    continue;
                }
            };
            // Only transitions produce dataset samples.
            let (game_id, round, state_version, view) = match rec {
                RawRecord::Transition {
                    game_id,
                    round,
                    observation_before,
                    ..
                } => (
                    game_id,
                    round,
                    observation_before.state_version,
                    observation_before,
                ),
                RawRecord::GameEnd { .. } => continue,
            };

            seen_games.insert(game_id.clone());

            // Validate.
            if let Err(e) = validation::validate(&view) {
                excluded_total += 1;
                *excluded_by_reason
                    .entry(format!("validation: {}", e))
                    .or_insert(0) += 1;
                continue;
            }

            // Encode.
            let encoded = StateEncoder::encode(&view);
            // Integrity check encoded record shape.
            let compact = CompactRecord {
                game_id: game_id.clone(),
                state_version,
                round,
                card_classes: encoded.card_classes.clone(),
                numeric: encoded.numeric.clone(),
                binary: encoded.binary.clone(),
            };
            if let Err(e) = integrity::check_record(&compact) {
                excluded_total += 1;
                *excluded_by_reason
                    .entry(format!("integrity: {}", e))
                    .or_insert(0) += 1;
                continue;
            }

            // Dedup by (game_id, state_version).
            let key = (game_id.clone(), state_version);
            if !dedup.insert(key) {
                duplicate_records += 1;
                continue;
            }

            records_by_game
                .entry(game_id.clone())
                .or_default()
                .push(compact);
            valid_games.insert(game_id);
        }
        // Read after exhaustion (the reader's format tracking is only
        // complete once the file has been fully consumed).
        input_formats.extend(reader.format_versions_seen());
    }

    // Ticket 19 provenance (round-1 item 13): the sorted aggregate set
    // of raw format versions seen across all inputs. A pure-v0 build
    // records the empty set (field skipped in JSON) so legacy all-v0
    // dataset manifests keep their exact bytes — the ticket-17
    // byte-compare guardrail. Pure-v1 records `[1]`; mixed `[0, 1]`.
    let mut raw_format_versions: Vec<u32> = input_formats.iter().copied().collect();
    raw_format_versions.sort_unstable();
    let raw_format_versions = if raw_format_versions == [RAW_FORMAT_V0] {
        Vec::new()
    } else {
        raw_format_versions
    };

    let skipped_games = seen_games.difference(&valid_games).count();

    // Game ids for splitting (only games with at least one valid state).
    let mut game_ids: Vec<String> = records_by_game.keys().cloned().collect();
    game_ids.sort();

    let split = split::split_game_ids(&game_ids, config.seed);
    integrity::check_split_disjoint(&split)?;
    integrity::check_split_nonempty(&split)?;

    // Collect records per split preserving game order.
    let mut train_records: Vec<CompactRecord> = Vec::new();
    let mut val_records: Vec<CompactRecord> = Vec::new();
    let mut test_records: Vec<CompactRecord> = Vec::new();
    for g in &split.train {
        if let Some(rs) = records_by_game.get(g) {
            train_records.extend(rs.clone());
        }
    }
    for g in &split.val {
        if let Some(rs) = records_by_game.get(g) {
            val_records.extend(rs.clone());
        }
    }
    for g in &split.test {
        if let Some(rs) = records_by_game.get(g) {
            test_records.extend(rs.clone());
        }
    }

    // Integrity check whole dataset.
    integrity::check_dataset(&train_records, &val_records, &test_records, &split)?;

    // Write outputs.
    fs::create_dir_all(&config.output)?;
    write_jsonl(&config.output.join("train.jsonl"), &train_records)?;
    write_jsonl(&config.output.join("val.jsonl"), &val_records)?;
    write_jsonl(&config.output.join("test.jsonl"), &test_records)?;

    let mut manifest = DatasetManifest::new(
        dataset_id.clone(),
        config.seed,
        source_files.clone(),
        &split,
        train_records.len(),
        val_records.len(),
        test_records.len(),
        excluded_total,
        excluded_by_reason.clone(),
        skipped_games,
        duplicate_records,
    );
    manifest.raw_format_versions = raw_format_versions.clone();
    let manifest_json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| BuildDatasetError::Other(e.to_string()))?;
    fs::write(config.output.join("manifest.json"), manifest_json)?;

    Ok(BuildDatasetReport {
        dataset_id,
        source_files,
        game_count: game_ids.len(),
        train_games: split.train.len(),
        val_games: split.val.len(),
        test_games: split.test.len(),
        train_samples: train_records.len(),
        val_samples: val_records.len(),
        test_samples: test_records.len(),
        total_samples: train_records.len() + val_records.len() + test_records.len(),
        excluded_records: excluded_total,
        excluded_by_reason,
        skipped_games,
        duplicate_records,
        raw_format_versions,
    })
}

fn collect_files(inputs: &[PathBuf]) -> Result<Vec<PathBuf>, std::io::Error> {
    let mut files = Vec::new();
    for input in inputs {
        if input.is_dir() {
            walk_dir(input, &mut files)?;
        } else if input.is_file() && is_raw_jsonl(input) {
            files.push(input.clone());
        }
    }
    // Sort + exact dedupe + logical (plain/zstd twin) dedupe, ticket 18 round-1 item 9.
    Ok(dedupe_raw_files(files))
}

fn walk_dir(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), std::io::Error> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            walk_dir(&path, out)?;
        } else if path.is_file() && is_raw_jsonl(&path) {
            out.push(path);
        }
    }
    Ok(())
}
