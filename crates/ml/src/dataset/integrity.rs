//! Integrity checks for compact datasets (ticket 06).

use crate::dataset::split::GameSplit;
use crate::dataset::store::CompactRecord;
use crate::features::card_encoder::{CARD_COUNT, LOCATION_CLASSES};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Error)]
pub enum IntegrityError {
    #[error("vector length mismatch for {field}: expected {expected}, got {actual}")]
    VectorLength {
        field: &'static str,
        expected: usize,
        actual: usize,
    },
    #[error("card class out of range: {value} (max {max})")]
    ClassOutOfRange { value: u8, max: u8 },
    #[error("non-finite value in {field}")]
    NonFinite { field: &'static str },
    #[error("game appears in two splits: {game_id}")]
    GameInTwoSplits { game_id: String },
    #[error("split is empty: {name}")]
    EmptySplit { name: &'static str },
    #[error("invalid record: {message}")]
    Invalid { message: String },
}

/// Validate a single compact record's vector lengths, class range, and finiteness.
pub fn check_record(rec: &CompactRecord) -> Result<(), IntegrityError> {
    if rec.card_classes.len() != CARD_COUNT {
        return Err(IntegrityError::VectorLength {
            field: "card_classes",
            expected: CARD_COUNT,
            actual: rec.card_classes.len(),
        });
    }
    for &c in &rec.card_classes {
        if c as usize >= LOCATION_CLASSES {
            return Err(IntegrityError::ClassOutOfRange {
                value: c,
                max: (LOCATION_CLASSES as u8).saturating_sub(1),
            });
        }
    }
    // Expected numeric/binary counts derived from the schema mask.
    let mask = crate::features::state_encoder::noncard_is_binary();
    let expected_numeric = mask.iter().filter(|b| !**b).count();
    let expected_binary = mask.iter().filter(|b| **b).count();
    if rec.numeric.len() != expected_numeric {
        return Err(IntegrityError::VectorLength {
            field: "numeric",
            expected: expected_numeric,
            actual: rec.numeric.len(),
        });
    }
    if rec.binary.len() != expected_binary {
        return Err(IntegrityError::VectorLength {
            field: "binary",
            expected: expected_binary,
            actual: rec.binary.len(),
        });
    }
    for v in &rec.numeric {
        if !v.is_finite() {
            return Err(IntegrityError::NonFinite { field: "numeric" });
        }
    }
    for v in &rec.binary {
        if !v.is_finite() {
            return Err(IntegrityError::NonFinite { field: "binary" });
        }
    }
    Ok(())
}

pub fn check_vector_lengths(
    rec: &CompactRecord,
    expected_card_classes: usize,
    expected_numeric: usize,
    expected_binary: usize,
) -> Result<(), IntegrityError> {
    if rec.card_classes.len() != expected_card_classes {
        return Err(IntegrityError::VectorLength {
            field: "card_classes",
            expected: expected_card_classes,
            actual: rec.card_classes.len(),
        });
    }
    if rec.numeric.len() != expected_numeric {
        return Err(IntegrityError::VectorLength {
            field: "numeric",
            expected: expected_numeric,
            actual: rec.numeric.len(),
        });
    }
    if rec.binary.len() != expected_binary {
        return Err(IntegrityError::VectorLength {
            field: "binary",
            expected: expected_binary,
            actual: rec.binary.len(),
        });
    }
    Ok(())
}

pub fn check_class_range(rec: &CompactRecord, max_exclusive: usize) -> Result<(), IntegrityError> {
    for &c in &rec.card_classes {
        if c as usize >= max_exclusive {
            return Err(IntegrityError::ClassOutOfRange {
                value: c,
                max: max_exclusive.saturating_sub(1) as u8,
            });
        }
    }
    Ok(())
}

pub fn check_finite(rec: &CompactRecord) -> Result<(), IntegrityError> {
    for v in &rec.numeric {
        if !v.is_finite() {
            return Err(IntegrityError::NonFinite { field: "numeric" });
        }
    }
    for v in &rec.binary {
        if !v.is_finite() {
            return Err(IntegrityError::NonFinite { field: "binary" });
        }
    }
    Ok(())
}

pub fn check_split_disjoint(split: &GameSplit) -> Result<(), IntegrityError> {
    use std::collections::HashSet;
    let mut seen = HashSet::new();
    for id in split
        .train
        .iter()
        .chain(split.val.iter())
        .chain(split.test.iter())
    {
        if !seen.insert(id.clone()) {
            return Err(IntegrityError::GameInTwoSplits {
                game_id: id.clone(),
            });
        }
    }
    Ok(())
}

pub fn check_split_nonempty(split: &GameSplit) -> Result<(), IntegrityError> {
    if split.train.is_empty() {
        return Err(IntegrityError::EmptySplit { name: "train" });
    }
    if split.val.is_empty() {
        return Err(IntegrityError::EmptySplit { name: "val" });
    }
    if split.test.is_empty() {
        return Err(IntegrityError::EmptySplit { name: "test" });
    }
    Ok(())
}

/// Validate an entire built dataset: records + split.
pub fn check_dataset(
    train: &[CompactRecord],
    val: &[CompactRecord],
    test: &[CompactRecord],
    split: &GameSplit,
) -> Result<(), IntegrityError> {
    check_split_disjoint(split)?;
    check_split_nonempty(split)?;
    for rec in train.iter().chain(val.iter()).chain(test.iter()) {
        check_record(rec)?;
    }
    // Game membership consistency: every record's game must be in the right split.
    let train_games: std::collections::HashSet<&str> =
        split.train.iter().map(|s| s.as_str()).collect();
    let val_games: std::collections::HashSet<&str> = split.val.iter().map(|s| s.as_str()).collect();
    let test_games: std::collections::HashSet<&str> =
        split.test.iter().map(|s| s.as_str()).collect();
    for rec in train {
        if !train_games.contains(rec.game_id.as_str()) {
            return Err(IntegrityError::GameInTwoSplits {
                game_id: rec.game_id.clone(),
            });
        }
    }
    for rec in val {
        if !val_games.contains(rec.game_id.as_str()) {
            return Err(IntegrityError::GameInTwoSplits {
                game_id: rec.game_id.clone(),
            });
        }
    }
    for rec in test {
        if !test_games.contains(rec.game_id.as_str()) {
            return Err(IntegrityError::GameInTwoSplits {
                game_id: rec.game_id.clone(),
            });
        }
    }
    Ok(())
}
