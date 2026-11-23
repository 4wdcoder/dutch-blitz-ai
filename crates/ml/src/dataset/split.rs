//! Game-level splitting helpers (ticket 06).

use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::SeedableRng;
use serde::{Deserialize, Serialize};

/// Whole-game split assignment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GameSplit {
    pub train: Vec<String>,
    pub val: Vec<String>,
    pub test: Vec<String>,
}

impl GameSplit {
    pub fn train_count(&self) -> usize {
        self.train.len()
    }
    pub fn val_count(&self) -> usize {
        self.val.len()
    }
    pub fn test_count(&self) -> usize {
        self.test.len()
    }
    pub fn total_games(&self) -> usize {
        self.train.len() + self.val.len() + self.test.len()
    }
}

/// Split a set of game IDs into train/val/test using a seeded shuffle.
///
/// The input is sorted first for determinism, then shuffled with `seed`.
pub fn split_game_ids(game_ids: &[String], seed: u64) -> GameSplit {
    let mut ids: Vec<String> = game_ids.to_vec();
    ids.sort();
    ids.dedup();
    let mut rng = StdRng::seed_from_u64(seed);
    ids.shuffle(&mut rng);

    let n = ids.len();
    if n == 0 {
        return GameSplit::default();
    }

    // Target counts (70/15/15), ensuring every split is non-empty when possible.
    let mut train_n = (n as f64 * 0.70).round() as usize;
    let mut val_n = (n as f64 * 0.15).round() as usize;
    let mut test_n = n.saturating_sub(train_n + val_n);

    // Guarantee non-empty partitions for n >= 3.
    if n >= 3 {
        if train_n == 0 {
            train_n = 1;
        }
        if val_n == 0 {
            val_n = 1;
        }
        if test_n == 0 {
            // borrow from the largest partition
            if train_n >= val_n && train_n >= test_n && train_n > 1 {
                train_n -= 1;
            } else if val_n > 1 {
                val_n -= 1;
            }
            test_n = n.saturating_sub(train_n + val_n);
            if test_n == 0 && n >= 3 {
                // last resort: shrink train
                if train_n > 1 {
                    train_n -= 1;
                }
                test_n = n.saturating_sub(train_n + val_n);
            }
        }
        // Re-balance if rounding overshot.
        while train_n + val_n + test_n > n {
            if train_n > val_n && train_n > test_n && train_n > 1 {
                train_n -= 1;
            } else if val_n > test_n && val_n > 1 {
                val_n -= 1;
            } else if test_n > 1 {
                test_n -= 1;
            } else {
                break;
            }
        }
        while train_n + val_n + test_n < n {
            train_n += 1;
        }
    }

    let train = ids[..train_n].to_vec();
    let val = ids[train_n..train_n + val_n].to_vec();
    let test = ids[train_n + val_n..].to_vec();
    GameSplit { train, val, test }
}

/// Alias for [`split_game_ids`].
pub fn split_games(game_ids: &[String], seed: u64) -> GameSplit {
    split_game_ids(game_ids, seed)
}

/// Alias.
pub fn split(game_ids: &[String], seed: u64) -> GameSplit {
    split_game_ids(game_ids, seed)
}

/// Alias accepting a slice of &str-ish? no.
pub fn split_game_ids_str(game_ids: &[&str], seed: u64) -> GameSplit {
    let owned: Vec<String> = game_ids.iter().map(|s| (*s).to_owned()).collect();
    split_game_ids(&owned, seed)
}
