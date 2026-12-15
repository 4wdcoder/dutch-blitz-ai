//! Burn-independent loader and batcher for compact dataset shards (ticket 07).
//!
//! The shards written by [`crate::dataset::builder`] contain compact records:
//! one location class per physical card plus flat numeric and binary vectors.
//! [`Sample`] is the canonical typed view of such a record and can expand it to
//! the full dense feature vector **without re-running any game logic**. The
//! expansion is the exact inverse of the encoder's compaction, so
//! `Sample::to_dense()` equals `EncodedState::to_dense()` for the same state.
//!
//! [`Batcher`] selects a split, shuffles its samples once per epoch using a
//! seed, and yields [`Batch`] values with a fixed field layout. Shuffling is a
//! pure function of `(seed, epoch)`, which makes epochs reproducible without
//! mutable hidden state. The final (possibly short) batch is always yielded.
//!
//! This module deliberately has no dependency on Burn.

use crate::dataset::store::{read_jsonl, DatasetManifest, MANIFEST_FILENAME};
use crate::features::card_encoder::{CARD_COUNT, LOCATION_CLASSES};
use crate::features::schema::FeatureSchema;
use crate::features::state_encoder::noncard_is_binary;
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::SeedableRng;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

/// Mixer used to derive a distinct RNG seed for each epoch (golden ratio).
const EPOCH_MIX: u64 = 0x9E37_79B9_7F4A_7C15;

// ---------------------------------------------------------------------------
// Dimensions (derived from the feature schema, never hardcoded in logic).
// ---------------------------------------------------------------------------

/// Full dense input dimension of feature schema v1.
pub const INPUT_DIM: usize = FeatureSchema::V1_INPUT_DIM;

/// Dense dimension of the card-location group (`160 * 22`).
pub const CARD_DIM: usize = CARD_COUNT * LOCATION_CLASSES;

/// Alias for [`INPUT_DIM`].
pub const DENSE_DIM: usize = INPUT_DIM;

/// The dense input dimension for this schema.
///
/// Returns the [`INPUT_DIM`] constant (itself derived from
/// [`FeatureSchema::V1_INPUT_DIM`]) so callers such as `Sample::to_dense` do not
/// allocate a fresh [`FeatureSchema`] for every sample.
pub fn input_dim() -> usize {
    INPUT_DIM
}

/// Number of card-location target indices per sample (`CARD_COUNT`).
pub fn card_target_len() -> usize {
    CARD_COUNT
}

/// Number of numeric (non-binary) targets per sample.
pub fn numeric_target_len() -> usize {
    noncard_is_binary()
        .iter()
        .filter(|is_bin| !**is_bin)
        .count()
}

/// Number of binary targets per sample.
pub fn binary_target_len() -> usize {
    noncard_is_binary().iter().filter(|is_bin| **is_bin).count()
}

// ---------------------------------------------------------------------------
// Sample: the canonical compact shard record.
// ---------------------------------------------------------------------------

/// A single compact shard record, expanded on demand to the dense schema.
///
/// This is the canonical type previously known as `CompactRecord` in
/// `dataset::store`; that name and the other ticket-06 aliases now point here.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// Game identifier (metadata only, never a model input).
    pub game_id: String,
    /// State version within the game.
    pub state_version: u64,
    /// Round number.
    pub round: u32,
    /// Location class index for each of the `CARD_COUNT` cards.
    pub card_classes: Vec<u8>,
    /// Normalized numeric (non-binary) feature values.
    pub numeric: Vec<f32>,
    /// Normalized binary feature values.
    pub binary: Vec<f32>,
}

impl Sample {
    /// Parse one JSONL shard record.
    pub fn from_json(line: &str) -> serde_json::Result<Self> {
        serde_json::from_str(line)
    }

    /// Expand to the full dense feature vector in schema group order.
    ///
    /// Card classes become one-hots in the first [`CARD_DIM`] slots; numeric
    /// and binary values are interleaved into the remaining slots according to
    /// [`noncard_is_binary`]. No game state is inspected or recomputed.
    pub fn to_dense(&self) -> Vec<f32> {
        let mut dense = vec![0.0f32; input_dim()];
        for (card, &class) in self.card_classes.iter().enumerate().take(CARD_COUNT) {
            let class = class as usize;
            if class < LOCATION_CLASSES {
                dense[card * LOCATION_CLASSES + class] = 1.0;
            }
        }

        let noncard = &mut dense[CARD_DIM..];
        let mask = noncard_is_binary();
        debug_assert_eq!(noncard.len(), mask.len());
        let mut ni = 0usize;
        let mut bi = 0usize;
        for (slot, &is_binary) in noncard.iter_mut().zip(mask.iter()) {
            if is_binary {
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

    /// Alias for [`Self::to_dense`].
    pub fn to_dense_vec(&self) -> Vec<f32> {
        self.to_dense()
    }

    /// Alias for [`Self::to_dense`].
    pub fn dense(&self) -> Vec<f32> {
        self.to_dense()
    }

    /// Alias for [`Self::to_dense`].
    pub fn expand(&self) -> Vec<f32> {
        self.to_dense()
    }

    /// Dense length implied by the current feature schema.
    pub fn dense_len(&self) -> usize {
        input_dim()
    }

    /// The card-location class indices (one per card), as target indices.
    pub fn card_targets(&self) -> Vec<usize> {
        self.card_classes.iter().map(|&c| c as usize).collect()
    }

    /// The compact numeric values.
    pub fn numeric_targets(&self) -> &[f32] {
        &self.numeric
    }

    /// The compact binary values.
    pub fn binary_targets(&self) -> &[f32] {
        &self.binary
    }

    /// Validate vector lengths, class ranges, and finiteness.
    pub fn validate(&self) -> Result<(), crate::dataset::integrity::IntegrityError> {
        crate::dataset::integrity::check_record(self)
    }
}

// ---------------------------------------------------------------------------
// Split selection and shard loading.
// ---------------------------------------------------------------------------

/// Which game-level split a batcher draws from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Split {
    /// Training split (`train.jsonl`).
    #[default]
    Train,
    /// Validation split (`val.jsonl`).
    Val,
    /// Test split (`test.jsonl`).
    Test,
}

impl Split {
    /// All splits in canonical order.
    pub const ALL: [Self; 3] = [Self::Train, Self::Val, Self::Test];

    /// Alias for [`Split::Train`].
    pub const TRAIN: Self = Self::Train;
    /// Alias for [`Split::Val`].
    pub const VAL: Self = Self::Val;
    /// Alias for [`Split::Test`].
    pub const TEST: Self = Self::Test;

    /// Lowercase name used by the shard files and CLI flags.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Train => "train",
            Self::Val => "val",
            Self::Test => "test",
        }
    }

    /// Shard filename for this split.
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Train => "train.jsonl",
            Self::Val => "val.jsonl",
            Self::Test => "test.jsonl",
        }
    }

    /// Parse a split name, accepting `validation`/`valid` as aliases for val.
    ///
    /// Unknown names return `None` — there is deliberately no silent fallback
    /// to [`Split::Train`]. Use this or [`Self::from_str`] at call sites so a
    /// misspelled split name is reported instead of quietly selecting training.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "train" | "training" => Some(Self::Train),
            "val" | "valid" | "validation" => Some(Self::Val),
            "test" | "testing" => Some(Self::Test),
            _ => None,
        }
    }
}

impl FromStr for Split {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_name(s).ok_or_else(|| format!("unknown split: {s}"))
    }
}

/// Fallible conversion from a split name; unknown names are an error.
impl TryFrom<&str> for Split {
    type Error = String;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        s.parse()
    }
}

/// Fallible conversion from an owned split name; unknown names are an error.
impl TryFrom<String> for Split {
    type Error = String;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl std::fmt::Display for Split {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Alias for [`Split`].
pub type DatasetSplit = Split;

/// All three shards loaded from a dataset directory.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shards {
    /// Samples from the training shard (`train.jsonl`).
    pub train: Vec<Sample>,
    /// Samples from the validation shard (`val.jsonl`).
    pub val: Vec<Sample>,
    /// Samples from the test shard (`test.jsonl`).
    pub test: Vec<Sample>,
}

impl Shards {
    /// Borrow the samples of one split.
    pub fn get(&self, split: Split) -> &[Sample] {
        match split {
            Split::Train => &self.train,
            Split::Val => &self.val,
            Split::Test => &self.test,
        }
    }

    /// Take ownership of the samples of one split.
    pub fn into_split(self, split: Split) -> Vec<Sample> {
        match split {
            Split::Train => self.train,
            Split::Val => self.val,
            Split::Test => self.test,
        }
    }

    /// Total number of samples across all splits.
    pub fn len(&self) -> usize {
        self.train.len() + self.val.len() + self.test.len()
    }

    /// Whether all shards are empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Require and parse the dataset manifest gating every directory load
/// (ticket 21): a directory is a dataset only when it holds a parseable
/// `DatasetManifest` (`manifest.json`, carrying the schema version and
/// `source_files` provenance), never merely because shard files exist.
/// Errors name the directory and manifest path so a raw or
/// provenance-stripped directory fails at the door instead of deep in
/// shard parsing. Beyond parseability (round-1 adjudication 1) the
/// manifest must carry the current feature schema version and input
/// dimension and non-empty `source_files` provenance; sample-count and
/// game-id cross-checks against the shards are deliberately not done.
fn require_dataset_manifest(dir: &Path) -> io::Result<()> {
    let path = dir.join(MANIFEST_FILENAME);
    let invalid = |detail: String| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "invalid dataset manifest.json in {} ({}): {detail}",
                dir.display(),
                path.display()
            ),
        )
    };
    let text = fs::read_to_string(&path).map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "missing dataset manifest.json in {}: {} is not a dataset directory ({err})",
                    dir.display(),
                    path.display()
                ),
            )
        } else {
            io::Error::new(
                err.kind(),
                format!(
                    "cannot read dataset manifest.json in {} ({}): {err}",
                    dir.display(),
                    path.display()
                ),
            )
        }
    })?;
    let manifest: DatasetManifest =
        serde_json::from_str(&text).map_err(|err| invalid(err.to_string()))?;
    if manifest.feature_schema_version != FeatureSchema::VERSION {
        return Err(invalid(format!(
            "feature_schema_version {} != {}",
            manifest.feature_schema_version,
            FeatureSchema::VERSION
        )));
    }
    if manifest.dimension != INPUT_DIM {
        return Err(invalid(format!(
            "dimension {} != {}",
            manifest.dimension, INPUT_DIM
        )));
    }
    if manifest.source_files.is_empty() {
        return Err(invalid(
            "source_files is empty: manifest carries no provenance".to_owned(),
        ));
    }
    Ok(())
}

/// Read one JSONL shard, validating every record's fixed-length vectors.
///
/// A malformed shard is reported as [`io::ErrorKind::InvalidData`] before its
/// records can reach a batch and change the fixed target layout.
///
/// This is an explicit escape hatch: it does **not** require a dataset
/// manifest. Directory consumers must use [`load_shards`] or [`load_split`]
/// (or [`Batcher::from_dir`]), which gate on `manifest.json` (ticket 21).
pub fn load_shard(path: &Path) -> io::Result<Vec<Sample>> {
    let samples = read_jsonl(path)?;
    for (index, sample) in samples.iter().enumerate() {
        sample.validate().map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: sample {index}: {err}", path.display()),
            )
        })?;
    }
    Ok(samples)
}

/// Read all three shards from a dataset directory.
///
/// Requires a valid `manifest.json` in `dir` (ticket 21): a missing,
/// unparseable, schema-incompatible, or provenance-free manifest is an
/// error before any shard is read.
pub fn load_shards(dir: &Path) -> io::Result<Shards> {
    require_dataset_manifest(dir)?;
    Ok(Shards {
        train: load_shard(&dir.join(Split::Train.file_name()))?,
        val: load_shard(&dir.join(Split::Val.file_name()))?,
        test: load_shard(&dir.join(Split::Test.file_name()))?,
    })
}

/// Read a single split from a dataset directory.
///
/// Requires a valid `manifest.json` in `dir` (ticket 21): a missing,
/// unparseable, schema-incompatible, or provenance-free manifest is an
/// error before the shard is read.
pub fn load_split(dir: &Path, split: Split) -> io::Result<Vec<Sample>> {
    require_dataset_manifest(dir)?;
    load_shard(&dir.join(split.file_name()))
}

// ---------------------------------------------------------------------------
// Batch: fixed-layout dense inputs plus compact targets.
// ---------------------------------------------------------------------------

/// One batch of expanded dense inputs and compact reconstruction targets.
///
/// All buffers are row-major. `dense_inputs` has shape
/// `[batch_size, input_dim()]`, `card_targets` has shape
/// `[batch_size, card_target_len()]`, `numeric_targets` has shape
/// `[batch_size, numeric_target_len()]`, and `binary_targets` has shape
/// `[batch_size, binary_target_len()]`. The final batch of an epoch may be
/// shorter; its actual row count is [`Batch::batch_size`].
#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    /// Flattened dense inputs (`[batch_size, input_dim()]`).
    pub dense_inputs: Vec<f32>,
    /// Card-location class indices (`[batch_size, card_target_len()]`).
    pub card_targets: Vec<usize>,
    /// Numeric targets (`[batch_size, numeric_target_len()]`).
    pub numeric_targets: Vec<f32>,
    /// Binary targets (`[batch_size, binary_target_len()]`).
    pub binary_targets: Vec<f32>,
    /// Indices of the source samples within the batcher's split, in row order.
    pub indices: Vec<usize>,
    /// The source samples, in row order (metadata included).
    pub samples: Vec<Sample>,
    /// Number of rows in this batch (the leading dimension of every buffer).
    pub batch_size: usize,
    /// Dense input width (trailing dimension of `dense_inputs`).
    pub input_dim: usize,
}

impl Batch {
    fn new(samples: Vec<(usize, Sample)>, input_dim: usize) -> Self {
        let batch_size = samples.len();
        let card_len = card_target_len();
        let numeric_len = numeric_target_len();
        let binary_len = binary_target_len();

        let mut dense_inputs = Vec::with_capacity(batch_size * input_dim);
        let mut card_targets = Vec::with_capacity(batch_size * card_len);
        let mut numeric_targets = Vec::with_capacity(batch_size * numeric_len);
        let mut binary_targets = Vec::with_capacity(batch_size * binary_len);
        let mut indices = Vec::with_capacity(batch_size);
        let mut owned = Vec::with_capacity(batch_size);

        for (index, sample) in samples {
            // The dense row uses the schema-derived `input_dim` width via
            // `Sample::to_dense`. Compact targets are forced to exactly their
            // fixed per-row widths: surplus values are ignored and missing ones
            // are zero-filled, matching how `to_dense` handles short vectors.
            // Shards are additionally validated when loaded (see `load_shard`).
            dense_inputs.extend_from_slice(&sample.to_dense());

            let card_fill = card_len.saturating_sub(sample.card_classes.len());
            card_targets.extend(
                sample
                    .card_classes
                    .iter()
                    .take(card_len)
                    .copied()
                    .map(usize::from)
                    .chain(std::iter::repeat_n(0usize, card_fill)),
            );

            let numeric_fill = numeric_len.saturating_sub(sample.numeric.len());
            numeric_targets.extend(
                sample
                    .numeric
                    .iter()
                    .take(numeric_len)
                    .copied()
                    .chain(std::iter::repeat_n(0.0f32, numeric_fill)),
            );

            let binary_fill = binary_len.saturating_sub(sample.binary.len());
            binary_targets.extend(
                sample
                    .binary
                    .iter()
                    .take(binary_len)
                    .copied()
                    .chain(std::iter::repeat_n(0.0f32, binary_fill)),
            );

            indices.push(index);
            owned.push(sample);
        }

        debug_assert_eq!(card_targets.len(), batch_size * card_len);
        debug_assert_eq!(numeric_targets.len(), batch_size * numeric_len);
        debug_assert_eq!(binary_targets.len(), batch_size * binary_len);

        Self {
            dense_inputs,
            card_targets,
            numeric_targets,
            binary_targets,
            indices,
            samples: owned,
            batch_size,
            input_dim,
        }
    }

    /// Number of rows in this batch.
    pub fn len(&self) -> usize {
        self.batch_size
    }

    /// Whether this batch has no rows.
    pub fn is_empty(&self) -> bool {
        self.batch_size == 0
    }

    /// Dense input row `row`.
    pub fn dense_row(&self, row: usize) -> &[f32] {
        let start = row * self.input_dim;
        &self.dense_inputs[start..start + self.input_dim]
    }

    /// Card-target row `row`.
    pub fn card_row(&self, row: usize) -> &[usize] {
        let width = card_target_len();
        let start = row * width;
        &self.card_targets[start..start + width]
    }

    /// Numeric-target row `row`.
    pub fn numeric_row(&self, row: usize) -> &[f32] {
        let width = numeric_target_len();
        let start = row * width;
        &self.numeric_targets[start..start + width]
    }

    /// Binary-target row `row`.
    pub fn binary_row(&self, row: usize) -> &[f32] {
        let width = binary_target_len();
        let start = row * width;
        &self.binary_targets[start..start + width]
    }

    /// Iterator over dense input rows.
    pub fn dense_rows(&self) -> impl Iterator<Item = &[f32]> {
        self.dense_inputs.chunks_exact(self.input_dim)
    }

    /// Iterator over card-target rows.
    pub fn card_rows(&self) -> impl Iterator<Item = &[usize]> {
        self.card_targets.chunks_exact(card_target_len())
    }

    /// Alias for [`Self::dense_inputs`].
    pub fn inputs(&self) -> &[f32] {
        &self.dense_inputs
    }

    /// Alias for [`Self::dense_inputs`].
    pub fn dense(&self) -> &[f32] {
        &self.dense_inputs
    }

    /// Alias for [`Self::card_targets`].
    pub fn cards(&self) -> &[usize] {
        &self.card_targets
    }

    /// Alias for [`Self::card_targets`].
    pub fn card_indices(&self) -> &[usize] {
        &self.card_targets
    }

    /// Alias for [`Self::numeric_targets`].
    pub fn numeric(&self) -> &[f32] {
        &self.numeric_targets
    }

    /// Alias for [`Self::binary_targets`].
    pub fn binary(&self) -> &[f32] {
        &self.binary_targets
    }
}

// ---------------------------------------------------------------------------
// Batcher: one deterministic shuffle per epoch.
// ---------------------------------------------------------------------------

/// Shuffles a split once per epoch and yields fixed-layout [`Batch`] values.
///
/// The epoch order is derived solely from `(seed, epoch)`, so two batchers
/// with the same seed and samples produce identical orders for the same epoch,
/// while successive epochs reshuffle. The atomic epoch counter is only used by
/// the convenience methods [`Self::next_epoch`], [`Self::iter`], and
/// [`Self::reset`]; direct calls to [`Self::epoch`] are stateless.
#[derive(Debug)]
pub struct Batcher {
    samples: Vec<Sample>,
    split: Split,
    batch_size: usize,
    seed: u64,
    current_epoch: AtomicU64,
}

impl Clone for Batcher {
    fn clone(&self) -> Self {
        Self {
            samples: self.samples.clone(),
            split: self.split,
            batch_size: self.batch_size,
            seed: self.seed,
            current_epoch: AtomicU64::new(self.current_epoch()),
        }
    }
}

impl PartialEq for Batcher {
    fn eq(&self, other: &Self) -> bool {
        self.samples == other.samples
            && self.split == other.split
            && self.batch_size == other.batch_size
            && self.seed == other.seed
            && self.current_epoch() == other.current_epoch()
    }
}

impl Batcher {
    /// Build a batcher over `samples` for `split`.
    ///
    /// `samples` may be a `Vec<Sample>`, a `&[Sample]`, or a `&Vec<Sample>`;
    /// it is cloned into the batcher so the batcher owns its data.
    ///
    /// This is an in-memory building block: it is ungated and does not
    /// require a dataset manifest. To load a dataset directory (with the
    /// ticket-21 manifest gate) use [`Self::from_dir`] or [`Self::load`].
    ///
    /// # Panics
    /// Panics if `batch_size` is zero.
    pub fn new<S: AsRef<[Sample]>>(samples: S, split: Split, batch_size: usize, seed: u64) -> Self {
        assert!(batch_size > 0, "batch_size must be greater than zero");
        Self {
            samples: samples.as_ref().to_vec(),
            split,
            batch_size,
            seed,
            current_epoch: AtomicU64::new(0),
        }
    }

    /// Alias for [`Self::new`] with split first (likewise ungated; see
    /// [`Self::new`]).
    pub fn for_split<S: AsRef<[Sample]>>(
        split: Split,
        samples: S,
        batch_size: usize,
        seed: u64,
    ) -> Self {
        Self::new(samples, split, batch_size, seed)
    }

    /// Build from already-loaded shards.
    ///
    /// In-memory and ungated like [`Self::new`]: no manifest is required
    /// (the shards passed in are the caller's responsibility; directory
    /// loads should go through [`Self::from_dir`]).
    pub fn from_shards(shards: &Shards, split: Split, batch_size: usize, seed: u64) -> Self {
        Self::new(shards.get(split), split, batch_size, seed)
    }

    /// Build from three owned shard vectors.
    ///
    /// In-memory and ungated like [`Self::new`]: no manifest is required.
    pub fn from_split_vectors(
        train: Vec<Sample>,
        val: Vec<Sample>,
        test: Vec<Sample>,
        split: Split,
        batch_size: usize,
        seed: u64,
    ) -> Self {
        let samples = match split {
            Split::Train => train,
            Split::Val => val,
            Split::Test => test,
        };
        Self::new(samples, split, batch_size, seed)
    }

    /// Load the requested split from `dir` (which holds the shard JSONL files
    /// and a parseable `manifest.json`; see [`load_split`]).
    pub fn from_dir<P: AsRef<Path>>(
        dir: P,
        split: Split,
        batch_size: usize,
        seed: u64,
    ) -> io::Result<Self> {
        let samples = load_split(dir.as_ref(), split)?;
        Ok(Self::new(samples, split, batch_size, seed))
    }

    /// Alias for [`Self::from_dir`].
    pub fn load<P: AsRef<Path>>(
        dir: P,
        split: Split,
        batch_size: usize,
        seed: u64,
    ) -> io::Result<Self> {
        Self::from_dir(dir, split, batch_size, seed)
    }

    /// The split this batcher draws from.
    pub fn split(&self) -> Split {
        self.split
    }

    /// The configured batch size.
    pub fn batch_size(&self) -> usize {
        self.batch_size
    }

    /// The shuffle seed.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Number of samples available in this split.
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// Whether this split has no samples.
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// The samples in this split (in their original, unshuffled order).
    pub fn samples(&self) -> &[Sample] {
        &self.samples
    }

    /// Number of batches (including the final partial one) in an epoch.
    pub fn num_batches(&self) -> usize {
        self.samples.len().div_ceil(self.batch_size)
    }

    /// The epoch currently selected by [`Self::iter`].
    pub fn current_epoch(&self) -> u64 {
        self.current_epoch.load(Ordering::Relaxed)
    }

    /// Reset the convenience cursor so the next [`Self::next_epoch`] yields epoch 0.
    pub fn reset(&self) {
        self.current_epoch.store(0, Ordering::Relaxed);
    }

    /// The permutation of sample indices for `epoch`.
    ///
    /// Deterministic: the same `(seed, epoch)` always yields the same order;
    /// distinct epochs mix the seed and therefore reshuffle.
    pub fn epoch_order(&self, epoch: u64) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.samples.len()).collect();
        let seed = self.seed ^ epoch.wrapping_mul(EPOCH_MIX);
        let mut rng = StdRng::seed_from_u64(seed);
        order.shuffle(&mut rng);
        order
    }

    /// Alias for [`Self::epoch_order`].
    pub fn order_for_epoch(&self, epoch: u64) -> Vec<usize> {
        self.epoch_order(epoch)
    }

    /// Build batch `batch_index` of `epoch`, or `None` if it is out of range.
    pub fn batch(&self, epoch: u64, batch_index: usize) -> Option<Batch> {
        let order = self.epoch_order(epoch);
        let start = batch_index.checked_mul(self.batch_size)?;
        if start >= order.len() {
            return None;
        }
        let end = start.saturating_add(self.batch_size).min(order.len());
        let rows = order[start..end]
            .iter()
            .map(|&index| (index, self.samples[index].clone()))
            .collect();
        Some(Batch::new(rows, input_dim()))
    }

    /// All batches of `epoch`, in order. The last one may be partial.
    pub fn batches(&self, epoch: u64) -> Vec<Batch> {
        self.epoch_order(epoch)
            .chunks(self.batch_size)
            .map(|chunk| {
                let rows = chunk
                    .iter()
                    .map(|&index| (index, self.samples[index].clone()))
                    .collect();
                Batch::new(rows, input_dim())
            })
            .collect()
    }

    /// Iterate the batches of a specific epoch.
    pub fn epoch(&self, epoch: u64) -> BatchIter<'_> {
        BatchIter {
            batcher: self,
            epoch,
            index: 0,
            batch_count: self.num_batches(),
        }
    }

    /// Iterate the current epoch (does not advance the cursor).
    pub fn iter(&self) -> BatchIter<'_> {
        self.epoch(self.current_epoch())
    }

    /// Advance the cursor and iterate the newly selected epoch.
    ///
    /// The first call on a fresh (or reset) batcher yields epoch 0.
    pub fn next_epoch(&self) -> BatchIter<'_> {
        let epoch = self.current_epoch.fetch_add(1, Ordering::Relaxed);
        self.epoch(epoch)
    }

    /// Iterate epochs 0, 1, 2, ... indefinitely; each item is an epoch's
    /// batches. Pair with `.take(n)` in training loops.
    pub fn epochs(&self) -> Epochs<'_> {
        Epochs {
            batcher: self,
            epoch: 0,
        }
    }

    /// Directory the batcher would read for a split's shard (informational).
    pub fn shard_path(dir: &Path, split: Split) -> PathBuf {
        dir.join(split.file_name())
    }
}

/// Iterator over the batches of one epoch.
#[derive(Debug)]
pub struct BatchIter<'a> {
    batcher: &'a Batcher,
    epoch: u64,
    index: usize,
    batch_count: usize,
}

impl Iterator for BatchIter<'_> {
    type Item = Batch;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.batch_count {
            return None;
        }
        let index = self.index;
        self.index += 1;
        self.batcher.batch(self.epoch, index)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.batch_count - self.index;
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for BatchIter<'_> {}

/// Infinite iterator yielding each epoch's batches in turn.
#[derive(Debug)]
pub struct Epochs<'a> {
    batcher: &'a Batcher,
    epoch: u64,
}

impl<'a> Iterator for Epochs<'a> {
    type Item = BatchIter<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let epoch = self.epoch;
        self.epoch = self.epoch.wrapping_add(1);
        Some(self.batcher.epoch(epoch))
    }
}

impl<'a> IntoIterator for &'a Batcher {
    type Item = Batch;
    type IntoIter = BatchIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::state_encoder::StateEncoder;
    use dutch_blitz_protocol::{
        DutchPileView, DutchPilesView, GamePhase, PlayerView, PublicCard, PublicGameView,
    };
    use std::fs;
    use tempfile::TempDir;

    fn view(game_id: &str, state_version: u64) -> PublicGameView {
        let p0 = "p0".to_owned();
        let p1 = "p1".to_owned();
        let mut post0 = vec![vec![]; 3];
        post0[0] = vec![PublicCard {
            id: format!("{p0}:blue:2"),
            owner: p0.clone(),
            color: dutch_blitz_protocol::CardColor::Blue,
            number: 2,
        }];
        let mut dutch = DutchPilesView::empty();
        dutch.blue.push(DutchPileView {
            cards: vec![PublicCard {
                id: format!("{p0}:blue:1"),
                owner: p0.clone(),
                color: dutch_blitz_protocol::CardColor::Blue,
                number: 1,
            }],
            top: Some(1),
            complete: false,
        });
        PublicGameView {
            game_id: game_id.to_owned(),
            phase: GamePhase::InProgress,
            round: (state_version % 7) as u32,
            target_score: 75,
            post_refill: dutch_blitz_protocol::PostRefill::Manual,
            state_version,
            started_at: None,
            scores: vec![],
            dutch_piles: dutch,
            players: vec![
                PlayerView {
                    player_id: p0.clone(),
                    name: "P0".to_owned(),
                    seat: 0,
                    deck_design: dutch_blitz_protocol::DeckDesign::Pump,
                    post_piles: post0,
                    blitz_count: state_version as usize,
                    blitz_top: None,
                    wood_count: 1,
                    wood_top: None,
                    hand_count: 2,
                },
                PlayerView {
                    player_id: p1.clone(),
                    name: "P1".to_owned(),
                    seat: 1,
                    deck_design: dutch_blitz_protocol::DeckDesign::Carriage,
                    post_piles: vec![vec![]; 3],
                    blitz_count: 0,
                    blitz_top: None,
                    wood_count: 0,
                    wood_top: None,
                    hand_count: 3,
                },
            ],
            blitzer: None,
            winners: vec![],
        }
    }

    fn sample_for(game_id: &str, state_version: u64) -> (Sample, Vec<f32>) {
        let view = view(game_id, state_version);
        let encoded = StateEncoder::encode(&view);
        let sample = Sample {
            game_id: game_id.to_owned(),
            state_version,
            round: view.round,
            card_classes: encoded.card_classes.clone(),
            numeric: encoded.numeric.clone(),
            binary: encoded.binary.clone(),
        };
        (sample, encoded.to_dense())
    }

    fn samples(n: usize) -> Vec<Sample> {
        (0..n)
            .map(|i| sample_for(&format!("g{i}"), i as u64 + 1).0)
            .collect()
    }

    /// Distinct game ids of `samples`, sorted (fixture manifest derivation).
    fn game_ids_of(samples: &[Sample]) -> Vec<String> {
        let mut ids: Vec<String> = samples.iter().map(|s| s.game_id.clone()).collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// Build a valid `DatasetManifest` derived from the shards actually
    /// written: sample counts are the shard lengths, split game ids are the
    /// samples' game ids, and provenance names each distinct source game.
    fn manifest_for_shards(
        train: &[Sample],
        val: &[Sample],
        test: &[Sample],
    ) -> crate::dataset::store::DatasetManifest {
        let split = crate::dataset::split::GameSplit {
            train: game_ids_of(train),
            val: game_ids_of(val),
            test: game_ids_of(test),
        };
        let mut games: Vec<String> = Vec::new();
        for sample in train.iter().chain(val).chain(test) {
            if !games.contains(&sample.game_id) {
                games.push(sample.game_id.clone());
            }
        }
        let source_files: Vec<String> = games
            .iter()
            .map(|game| format!("data/raw/{game}.jsonl"))
            .collect();
        crate::dataset::store::DatasetManifest::new(
            "loader-test".to_owned(),
            42,
            source_files,
            &split,
            train.len(),
            val.len(),
            test.len(),
            0,
            std::collections::BTreeMap::new(),
            0,
            0,
        )
    }

    /// Write the derived manifest for `dir` from its three shard contents.
    fn write_manifest_for(dir: &Path, train: &[Sample], val: &[Sample], test: &[Sample]) {
        let manifest = manifest_for_shards(train, val, test);
        fs::write(
            dir.join(crate::dataset::store::MANIFEST_FILENAME),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
    }

    /// Parse `dir`'s manifest, mutate it, and write it back (round-1
    /// gate-validation tests).
    fn mutate_manifest(
        dir: &Path,
        mutate: impl FnOnce(&mut crate::dataset::store::DatasetManifest),
    ) {
        let path = dir.join(crate::dataset::store::MANIFEST_FILENAME);
        let mut manifest: crate::dataset::store::DatasetManifest =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        mutate(&mut manifest);
        fs::write(&path, serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
    }

    /// Every public directory entry point must reject `dir`'s manifest with
    /// an `InvalidData` error naming `needle`, the directory, and the
    /// manifest path (round-1 findings 5–6).
    fn assert_all_entry_points_reject_invalid_manifest(dir: &Path, needle: &str) {
        let manifest_path = dir.join(crate::dataset::store::MANIFEST_FILENAME);
        let errors = [
            load_shards(dir).unwrap_err(),
            load_split(dir, Split::Train).unwrap_err(),
            Batcher::from_dir(dir, Split::Train, 2, 7).unwrap_err(),
            Batcher::load(dir, Split::Train, 2, 7).unwrap_err(),
        ];
        for err in &errors {
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
            assert!(err.to_string().contains(needle), "{err}");
            assert!(
                err.to_string().contains(&dir.display().to_string()),
                "{err}"
            );
            assert!(
                err.to_string()
                    .contains(&manifest_path.display().to_string()),
                "{err}"
            );
        }
    }

    /// Write all three valid shards into `dir` (with no manifest), returning
    /// the per-split samples in `Split::ALL` order.
    fn write_shard_only_dir(dir: &Path) -> (Vec<Sample>, Vec<Sample>, Vec<Sample>) {
        fs::create_dir_all(dir).unwrap();
        let train = samples(2);
        let val = samples(2);
        let test = samples(2);
        for (split, shard_samples) in [
            (Split::Train, &train),
            (Split::Val, &val),
            (Split::Test, &test),
        ] {
            crate::dataset::store::write_jsonl(&dir.join(split.file_name()), shard_samples)
                .unwrap();
        }
        (train, val, test)
    }

    #[test]
    fn sample_expands_to_encoded_state_dense() {
        for version in 1..=5 {
            let (sample, expected) = sample_for("game", version);
            assert_eq!(sample.to_dense(), expected);
            assert_eq!(sample.dense_len(), FeatureSchema::v1().input_dim);
        }
    }

    #[test]
    fn dimensions_come_from_schema() {
        let schema = FeatureSchema::v1();
        assert_eq!(input_dim(), schema.input_dim);
        assert_eq!(INPUT_DIM, schema.input_dim);
        assert_eq!(CARD_DIM, schema.groups[0].len);
        assert_eq!(card_target_len(), CARD_COUNT);
        assert!(numeric_target_len() > 0);
        assert!(binary_target_len() > 0);
        assert_eq!(
            numeric_target_len() + binary_target_len() + CARD_DIM,
            schema.input_dim
        );
    }

    #[test]
    fn dense_rows_match_encoded_state_and_sources_are_tracked() {
        let all = samples(5);
        let expected: Vec<Vec<f32>> = all.iter().map(Sample::to_dense).collect();
        let batcher = Batcher::new(&all, Split::Train, 3, 7);
        let mut seen = Vec::new();
        for batch in batcher.epoch(0) {
            assert_eq!(batch.batch_size, batch.indices.len());
            assert_eq!(batch.dense_inputs.len(), batch.batch_size * input_dim());
            assert_eq!(
                batch.card_targets.len(),
                batch.batch_size * card_target_len()
            );
            assert_eq!(
                batch.numeric_targets.len(),
                batch.batch_size * numeric_target_len()
            );
            assert_eq!(
                batch.binary_targets.len(),
                batch.batch_size * binary_target_len()
            );
            for row in 0..batch.batch_size {
                let index = batch.indices[row];
                assert_eq!(batch.dense_row(row), expected[index].as_slice());
                assert_eq!(batch.samples[row].to_dense(), expected[index]);
                assert_eq!(batch.card_row(row), batch.samples[row].card_targets());
                seen.push(index);
            }
        }
        assert_eq!(seen.len(), all.len());
        seen.sort_unstable();
        assert_eq!(seen, (0..all.len()).collect::<Vec<_>>());
    }

    #[test]
    fn no_sample_dropped_or_duplicated_last_partial_preserved() {
        let all = samples(7);
        let batcher = Batcher::new(all.clone(), Split::Train, 3, 11);
        assert_eq!(batcher.num_batches(), 3);
        let batches = batcher.batches(0);
        assert_eq!(
            batches.iter().map(Batch::len).collect::<Vec<_>>(),
            vec![3, 3, 1]
        );
        let mut flat: Vec<usize> = batches
            .iter()
            .flat_map(|b| b.indices.iter().copied())
            .collect();
        flat.sort_unstable();
        assert_eq!(flat, (0..all.len()).collect::<Vec<_>>());
    }

    #[test]
    fn deterministic_for_seed_and_epoch_reshuffles_between_epochs() {
        let all = samples(12);
        let a = Batcher::new(&all, Split::Train, 4, 42);
        let b = Batcher::new(&all, Split::Train, 4, 42);
        let other_seed = Batcher::new(&all, Split::Train, 4, 43);

        assert_eq!(a.epoch_order(0), b.epoch_order(0));
        assert_eq!(a.epoch_order(3), b.epoch_order(3));
        assert_ne!(a.epoch_order(0), other_seed.epoch_order(0));
        assert_ne!(a.epoch_order(0), a.epoch_order(1));
        assert_eq!(a.batches(2), b.batches(2));
    }

    #[test]
    fn epoch_iterators_reset_and_next_epoch() {
        let all = samples(5);
        let batcher = Batcher::new(&all, Split::Val, 2, 99);
        let epochs: Vec<Vec<usize>> = batcher
            .epochs()
            .take(3)
            .map(|epoch| epoch.flat_map(|b| b.indices).collect())
            .collect();
        assert_eq!(epochs[0], batcher.epoch_order(0));
        assert_eq!(epochs[1], batcher.epoch_order(1));
        assert_eq!(epochs[2], batcher.epoch_order(2));

        batcher.reset();
        let first: Vec<usize> = batcher.next_epoch().flat_map(|b| b.indices).collect();
        assert_eq!(first, batcher.epoch_order(0));
        let second: Vec<usize> = batcher.next_epoch().flat_map(|b| b.indices).collect();
        assert_eq!(second, batcher.epoch_order(1));
        assert_eq!(batcher.current_epoch(), 2);
        batcher.reset();
        assert_eq!(batcher.current_epoch(), 0);
    }

    #[test]
    fn works_for_train_val_and_test_splits() {
        let tmp = TempDir::new().unwrap();
        for split in Split::ALL {
            let dir = tmp.path().join(split.as_str());
            fs::create_dir_all(&dir).unwrap();
            let mut written: Vec<Vec<Sample>> = Vec::new();
            for s in Split::ALL {
                let shard_samples = samples(if s == split { 4 } else { 2 });
                crate::dataset::store::write_jsonl(&dir.join(s.file_name()), &shard_samples)
                    .unwrap();
                written.push(shard_samples);
            }
            write_manifest_for(&dir, &written[0], &written[1], &written[2]);
            let loaded = load_shards(&dir).unwrap();
            assert_eq!(loaded.get(split).len(), 4);
            let batcher = Batcher::from_dir(&dir, split, 3, 5).unwrap();
            assert_eq!(batcher.split(), split);
            assert_eq!(batcher.len(), 4);
            assert_eq!(batcher.num_batches(), 2);
            let counts: Vec<usize> = batcher.epoch(0).map(|b| b.len()).collect();
            assert_eq!(counts, vec![3, 1]);
        }
    }

    #[test]
    fn sample_jsonl_roundtrip_and_validation() {
        let (sample, _) = sample_for("g", 1);
        let line = serde_json::to_string(&sample).unwrap();
        let back = Sample::from_json(&line).unwrap();
        assert_eq!(sample, back);
        assert!(back.validate().is_ok());
    }

    #[test]
    fn load_shard_rejects_malformed_fixed_layout() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("bad.jsonl");
        let mut bad = samples(1).remove(0);
        bad.numeric.pop();
        crate::dataset::store::write_jsonl(&path, &[bad]).unwrap();

        let err = load_shard(&path).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("numeric"));
    }

    #[test]
    fn batch_targets_keep_fixed_width_for_short_in_memory_samples() {
        let mut short = samples(1).remove(0);
        short.card_classes.clear();
        short.numeric.clear();
        short.binary.clear();

        let batcher = Batcher::new(vec![short], Split::Train, 1, 0);
        let batch = batcher.batches(0).remove(0);
        assert_eq!(batch.card_targets.len(), card_target_len());
        assert_eq!(batch.numeric_targets.len(), numeric_target_len());
        assert_eq!(batch.binary_targets.len(), binary_target_len());
        assert_eq!(batch.dense_inputs.len(), input_dim());
    }

    /// Ticket 21: a shard-only directory is not a dataset. Every public
    /// directory entry point must fail at the door with an explicit
    /// manifest-missing error instead of loading the shards.
    #[test]
    fn missing_manifest_is_rejected_by_every_entry_point() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("dataset");
        write_shard_only_dir(&dir);

        let err = load_shards(&dir).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(err.to_string().contains("manifest.json"), "{err}");
        assert!(
            err.to_string().contains(&dir.display().to_string()),
            "{err}"
        );

        let err = load_split(&dir, Split::Train).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(err.to_string().contains("manifest.json"), "{err}");
        assert!(
            err.to_string().contains(&dir.display().to_string()),
            "{err}"
        );

        let err = Batcher::from_dir(&dir, Split::Train, 2, 7).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(err.to_string().contains("manifest.json"), "{err}");
        assert!(
            err.to_string().contains(&dir.display().to_string()),
            "{err}"
        );

        let err = Batcher::load(&dir, Split::Train, 2, 7).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(err.to_string().contains("manifest.json"), "{err}");
        assert!(err.to_string().contains("missing"), "{err}");
        assert!(
            err.to_string().contains(&dir.display().to_string()),
            "{err}"
        );
    }

    /// Ticket 21: an unparseable manifest is likewise rejected by every
    /// public entry point, before any shard is read.
    #[test]
    fn invalid_manifest_is_rejected_by_every_entry_point() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("dataset");
        write_shard_only_dir(&dir);
        fs::write(dir.join("manifest.json"), "{ not json").unwrap();
        let manifest_path = dir.join("manifest.json");

        let err = load_shards(&dir).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("manifest.json"), "{err}");
        assert!(err.to_string().contains("invalid"), "{err}");
        assert!(
            err.to_string()
                .contains(&manifest_path.display().to_string()),
            "{err}"
        );

        let err = load_split(&dir, Split::Val).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("manifest.json"), "{err}");

        let err = Batcher::from_dir(&dir, Split::Test, 2, 7).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("manifest.json"), "{err}");
        assert!(
            err.to_string()
                .contains(&manifest_path.display().to_string()),
            "{err}"
        );

        let err = Batcher::load(&dir, Split::Test, 2, 7).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("manifest.json"), "{err}");
        assert!(
            err.to_string().contains(&dir.display().to_string()),
            "{err}"
        );
        assert!(
            err.to_string()
                .contains(&manifest_path.display().to_string()),
            "{err}"
        );
    }

    /// Round-1 finding 5 (adjudication 1): the gate validates beyond
    /// parseability — schema version, dimension, and non-empty
    /// `source_files` provenance — at every public entry point.
    #[test]
    fn manifest_validation_rejects_bad_schema_dimension_and_provenance() {
        // Wrong feature schema version.
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("dataset");
        let (train, val, test) = write_shard_only_dir(&dir);
        write_manifest_for(&dir, &train, &val, &test);
        mutate_manifest(&dir, |m| {
            m.feature_schema_version = "not-a-schema".to_owned();
        });
        assert_all_entry_points_reject_invalid_manifest(&dir, "not-a-schema");

        // Wrong dense dimension.
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("dataset");
        let (train, val, test) = write_shard_only_dir(&dir);
        write_manifest_for(&dir, &train, &val, &test);
        mutate_manifest(&dir, |m| {
            m.dimension = INPUT_DIM + 1;
        });
        assert_all_entry_points_reject_invalid_manifest(&dir, "dimension");

        // Empty provenance.
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("dataset");
        let (train, val, test) = write_shard_only_dir(&dir);
        write_manifest_for(&dir, &train, &val, &test);
        mutate_manifest(&dir, |m| {
            m.source_files.clear();
        });
        assert_all_entry_points_reject_invalid_manifest(&dir, "source_files");
    }

    #[test]
    fn unknown_split_names_are_errors_not_silent_train() {
        assert_eq!(Split::from_name("validation"), Some(Split::Val));
        assert_eq!(Split::from_name("nonsense"), None);
        assert!("nonsense".parse::<Split>().is_err());
        assert!(Split::try_from("nonsense").is_err());
        assert_eq!(Split::try_from("test"), Ok(Split::Test));
    }
}
