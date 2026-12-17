//! Raw-collector → supervised policy samples, split by game (ticket 11).
//!
//! The policy is trained on recorded *decisions*, not on the compact
//! autoencoder shards. A raw transition is kept only when the acting seat was
//! configured as one of the selected teacher policies (`TeacherSelection`;
//! default `mid`+`pointy`) — the collector's `simple` fallback when the
//! teacher returned `None` is therefore included — the action was accepted
//! by the simulator,
//! the candidate list is non-empty, and the chosen action is one of the
//! recorded candidates. State features come from `observation_before`; the
//! split comes from the game ids in the autoencoder dataset manifest, so a game
//! can never appear in both policy train and validation sets.
//!
//! This module has no dependency on Burn.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::{self, BufReader};
use std::path::Path;

use crate::dataset::raw_io::{
    dedupe_raw_files, is_raw_jsonl, open_raw_jsonl, RawRecordError, RawRecordReader,
};

use dutch_blitz_protocol::{GameAction, PublicGameView};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::dataset::loader::Sample;
use crate::dataset::store::{DatasetManifest, MANIFEST_FILENAME};
use crate::features::candidate_encoder::{encode_candidates, ActionType};
use crate::features::schema::FeatureSchema;
use crate::features::state_encoder::StateEncoder;

/// One candidate as stored by the collector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawCandidate {
    /// Human-readable label (metadata only).
    pub label: String,
    /// The action being scored.
    pub action: GameAction,
}

/// The subset of a collector transition that the policy trainer needs.
///
/// Unknown fields (`seed`, `seat`, `observation_after`, …) are ignored on
/// purpose, so adding fields to the collector does not break policy training.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawTransition {
    /// Discriminator from the collector's tagged record enum.
    pub kind: String,
    /// Game id used to match the dataset manifest's game-level split.
    pub game_id: String,
    /// Configured policy of the acting seat (`simple`, `mid`, `pointy`, or `random`).
    pub policy: String,
    /// Public view immediately before the action.
    pub observation_before: PublicGameView,
    /// Legal actions offered to the acting policy, in order.
    pub candidates: Vec<RawCandidate>,
    /// Action actually submitted.
    pub chosen: GameAction,
    /// Whether the simulator accepted the action.
    pub accepted: bool,
}

/// Parsed collector line: transitions are used, everything else is ignored.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum RawLine {
    /// A recorded decision.
    Transition(Box<RawTransition>),
    /// Any other collector record (`game_end`, future kinds, …).
    #[allow(dead_code)]
    Other(serde_json::Value),
}

/// Errors from building policy samples.
#[derive(Debug, Error)]
pub enum PolicyDataError {
    /// A filesystem operation failed.
    #[error("policy data I/O at {path}: {source}")]
    Io {
        /// Path involved.
        path: String,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// A JSON record or manifest could not be parsed.
    #[error("policy data JSON at {path}: {source}")]
    Json {
        /// Path involved.
        path: String,
        /// Underlying error.
        #[source]
        source: serde_json::Error,
    },
    /// The dataset manifest is incompatible with this build.
    #[error("incompatible policy dataset at {path}: {message}")]
    Incompatible {
        /// Path involved.
        path: String,
        /// Reason for rejection.
        message: String,
    },
}

impl PolicyDataError {
    fn io(path: &Path, source: io::Error) -> Self {
        Self::Io {
            path: path.display().to_string(),
            source,
        }
    }

    fn json(path: &Path, source: serde_json::Error) -> Self {
        Self::Json {
            path: path.display().to_string(),
            source,
        }
    }

    fn incompatible(path: &Path, message: impl Into<String>) -> Self {
        Self::Incompatible {
            path: path.display().to_string(),
            message: message.into(),
        }
    }
}

/// Which configured seat policies act as teachers for policy training.
///
/// `Mixed` (the default) keeps both `mid` and `pointy` decisions and preserves
/// the pre-selection behavior. Serialized as `mid`, `pointy`, or `mid+pointy`
/// in training configs and policy manifests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TeacherSelection {
    /// Learn only from `mid` seats.
    #[serde(rename = "mid")]
    Mid,
    /// Learn only from `pointy` seats.
    #[serde(rename = "pointy")]
    Pointy,
    /// Learn from both `mid` and `pointy` seats.
    #[serde(rename = "mid+pointy")]
    #[default]
    Mixed,
}

impl TeacherSelection {
    /// Whether decisions recorded under `policy` are kept as training samples.
    #[must_use]
    pub fn includes(self, policy: &str) -> bool {
        match self {
            Self::Mid => matches!(policy, "mid"),
            Self::Pointy => matches!(policy, "pointy"),
            Self::Mixed => matches!(policy, "mid" | "pointy"),
        }
    }
}

impl std::fmt::Display for TeacherSelection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Mid => "mid",
            Self::Pointy => "pointy",
            Self::Mixed => "mid+pointy",
        })
    }
}

impl std::str::FromStr for TeacherSelection {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "mid" => Ok(Self::Mid),
            "pointy" => Ok(Self::Pointy),
            "mid+pointy" | "mid,pointy" | "mixed" => Ok(Self::Mixed),
            other => Err(format!(
                "unknown teacher selection '{other}' (expected mid, pointy, or mid+pointy)"
            )),
        }
    }
}

/// Counts that explain which raw transitions became training samples.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyFilterCounts {
    /// All transition records read from the raw files.
    pub raw_transitions: usize,
    /// Rejected because the configured policy was not a teacher (`mid`/`pointy`).
    #[serde(default, alias = "skipped_not_mid")]
    pub skipped_not_teacher: usize,
    /// Rejected because the simulator did not accept the action.
    pub skipped_not_accepted: usize,
    /// Rejected because the candidate list was empty.
    pub skipped_empty_candidates: usize,
    /// Rejected because the chosen action was not among the candidates.
    pub skipped_chosen_not_in_candidates: usize,
    /// Rejected because the game id was not in the manifest's train/val splits.
    pub skipped_unknown_game: usize,
}

/// One supervised decision sample.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PolicySample {
    /// Game id (metadata only; used to prove split disjointness).
    pub game_id: String,
    /// State version of `observation_before`.
    pub state_version: u64,
    /// Round of `observation_before`.
    pub round: u32,
    /// Compact encoding of the public state (expanded to dense when scored).
    pub state: Sample,
    /// Candidate actions, in recorded order.
    pub candidate_actions: Vec<GameAction>,
    /// Row-major `[n, CANDIDATE_DIM]` candidate features.
    pub candidate_features: Vec<f32>,
    /// Index of the chosen action inside `candidate_actions`.
    pub chosen_index: usize,
    /// Action family of the chosen action (for per-type accuracy).
    pub chosen_type: ActionType,
}

impl PolicySample {
    /// Number of candidates in this decision.
    pub fn candidate_count(&self) -> usize {
        self.candidate_actions.len()
    }

    /// Dense state vector, expanded from the compact state encoding.
    pub fn state_dense(&self) -> Vec<f32> {
        self.state.to_dense()
    }
}

/// Policy samples for the two game-level splits used by ticket 11.
#[derive(Debug, Clone, Default)]
pub struct PolicyDataset {
    /// Decisions from games in the autoencoder manifest's train split.
    pub train: Vec<PolicySample>,
    /// Decisions from games in the autoencoder manifest's val split.
    pub val: Vec<PolicySample>,
    /// Why raw transitions were dropped.
    pub counts: PolicyFilterCounts,
}

impl PolicyDataset {
    /// Samples in one split.
    pub fn get(&self, split: super::loader::Split) -> &[PolicySample] {
        match split {
            super::loader::Split::Train => &self.train,
            super::loader::Split::Val => &self.val,
            _ => &[],
        }
    }

    /// Total kept decisions.
    pub fn len(&self) -> usize {
        self.train.len() + self.val.len()
    }

    /// Whether no decisions were kept.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Set of game ids represented in each split (for disjointness checks).
    pub fn game_ids(&self, split: super::loader::Split) -> BTreeSet<String> {
        self.get(split)
            .iter()
            .map(|sample| sample.game_id.clone())
            .collect()
    }
}

/// Read the autoencoder dataset manifest and return its train/val game ids.
fn split_game_ids(
    dataset_dir: &Path,
) -> Result<(BTreeSet<String>, BTreeSet<String>), PolicyDataError> {
    let path = dataset_dir.join(MANIFEST_FILENAME);
    let text = fs::read_to_string(&path).map_err(|err| PolicyDataError::io(&path, err))?;
    let manifest: DatasetManifest =
        serde_json::from_str(&text).map_err(|err| PolicyDataError::json(&path, err))?;
    if manifest.feature_schema_version != FeatureSchema::VERSION {
        return Err(PolicyDataError::incompatible(
            &path,
            format!(
                "feature schema {} != {}",
                manifest.feature_schema_version,
                FeatureSchema::VERSION
            ),
        ));
    }
    if manifest.dimension != crate::dataset::loader::INPUT_DIM {
        return Err(PolicyDataError::incompatible(
            &path,
            format!(
                "input dimension {} != {}",
                manifest.dimension,
                crate::dataset::loader::INPUT_DIM
            ),
        ));
    }

    let ids = &manifest.game_ids;
    let train: BTreeSet<String> = if ids.train.is_empty() {
        manifest.train_game_ids.iter().cloned().collect()
    } else {
        ids.train.iter().cloned().collect()
    };
    let val: BTreeSet<String> = if ids.val.is_empty() {
        manifest.val_game_ids.iter().cloned().collect()
    } else {
        ids.val.iter().cloned().collect()
    };
    let overlap: Vec<&String> = train.intersection(&val).collect();
    if !overlap.is_empty() {
        return Err(PolicyDataError::incompatible(
            &path,
            format!(
                "{} games appear in both train and val splits",
                overlap.len()
            ),
        ));
    }
    Ok((train, val))
}

/// Collect the sorted list of raw JSONL files in `raw_dir`: non-dotfile
/// `*.jsonl` and `*.jsonl.zst` (ticket 18), so a mixed run loads whole and
/// corpus junk (`manifest.json`, `SHA256SUMS`, dotfiles) is ignored.
fn raw_files(raw_dir: &Path) -> Result<Vec<std::path::PathBuf>, PolicyDataError> {
    let entries = fs::read_dir(raw_dir).map_err(|err| PolicyDataError::io(raw_dir, err))?;
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| PolicyDataError::io(raw_dir, err))?;
        let path = entry.path();
        if path.is_file() && is_raw_jsonl(&path) {
            files.push(path);
        }
    }
    // Sort + logical plain/zstd-twin dedupe (ticket 18 round-1 item 9).
    Ok(dedupe_raw_files(files))
}

/// Build policy train/validation samples from raw collector JSONL.
///
/// `raw_dir` holds the collector's per-game `*.jsonl`/`*.jsonl.zst` files; `dataset_dir`
/// holds the autoencoder `manifest.json` whose train/val game ids define the
/// split. Only decisions from seats configured as one of the `teacher`
/// selection's policies are kept. Files and lines are processed in sorted
/// order, so repeated calls produce identical datasets.
pub fn load_policy_dataset(
    raw_dir: &Path,
    dataset_dir: &Path,
    teacher: TeacherSelection,
) -> Result<PolicyDataset, PolicyDataError> {
    let (train_ids, val_ids) = split_game_ids(dataset_dir)?;
    let train_set: HashSet<&String> = train_ids.iter().collect();
    let val_set: HashSet<&String> = val_ids.iter().collect();
    let dataset_manifest_path = dataset_dir.join(MANIFEST_FILENAME);
    let dataset_text = fs::read_to_string(&dataset_manifest_path)
        .map_err(|err| PolicyDataError::io(&dataset_manifest_path, err))?;
    let dataset_manifest: DatasetManifest = serde_json::from_str(&dataset_text)
        .map_err(|err| PolicyDataError::json(&dataset_manifest_path, err))?;
    let state_encoder = StateEncoder::with_normalization(dataset_manifest.normalization.clone());

    let mut dataset = PolicyDataset::default();
    for path in raw_files(raw_dir)? {
        // Ticket 19: decode v0/v1 raw records through the shared
        // `RawRecordReader` (header seat map, card tuples,
        // observation_after backfill) so policy samples are rebuilt from
        // exactly the records `build_dataset` validates. The decoded
        // values are parsed with this module's lenient `RawLine` subset,
        // preserving the historical tolerance for records that carry only
        // the fields training needs.
        let mut reader = RawRecordReader::new(BufReader::new(
            open_raw_jsonl(&path).map_err(|err| PolicyDataError::io(&path, err))?,
        ));
        for item in &mut reader {
            let value = match item {
                Ok(value) => value,
                Err(RawRecordError::Io { source, .. }) => {
                    return Err(PolicyDataError::io(&path, source));
                }
                Err(RawRecordError::Json { line, source }) => {
                    return Err(PolicyDataError::Json {
                        path: format!("{}:{line}", path.display()),
                        source,
                    });
                }
                Err(RawRecordError::Format { line, message }) => {
                    return Err(PolicyDataError::incompatible(
                        &path,
                        format!("invalid raw record at line {line}: {message}"),
                    ));
                }
            };
            // Round-1 item 11: dispatch on `kind` first. A record that
            // claims to be a transition but fails the subset parse is a
            // hard error — never silently treated as "other" and dropped
            // (that would turn e.g. headerless-v1 tuples into an
            // Ok-but-empty dataset).
            let is_transition_kind =
                value.get("kind").and_then(|k| k.as_str()) == Some("transition");
            let parsed: RawLine =
                serde_json::from_value(value).map_err(|err| PolicyDataError::json(&path, err))?;
            let RawLine::Transition(transition) = parsed else {
                if is_transition_kind {
                    return Err(PolicyDataError::incompatible(
                        &path,
                        "record with kind \"transition\" does not match the expected \
                         transition subset shape (game_id, policy, observation_before, \
                         candidates, chosen, accepted)",
                    ));
                }
                continue;
            };
            dataset.counts.raw_transitions += 1;
            if !teacher.includes(&transition.policy) {
                dataset.counts.skipped_not_teacher += 1;
                continue;
            }
            if !transition.accepted {
                dataset.counts.skipped_not_accepted += 1;
                continue;
            }
            if transition.candidates.is_empty() {
                dataset.counts.skipped_empty_candidates += 1;
                continue;
            }
            let chosen_index = transition
                .candidates
                .iter()
                .position(|candidate| candidate.action == transition.chosen);
            let Some(chosen_index) = chosen_index else {
                dataset.counts.skipped_chosen_not_in_candidates += 1;
                continue;
            };
            let is_train = train_set.contains(&transition.game_id);
            let is_val = !is_train && val_set.contains(&transition.game_id);
            if !is_train && !is_val {
                dataset.counts.skipped_unknown_game += 1;
                continue;
            }

            let actions: Vec<GameAction> = transition
                .candidates
                .iter()
                .map(|candidate| candidate.action.clone())
                .collect();
            let candidate_features = encode_candidates(&actions)
                .map_err(|err| PolicyDataError::incompatible(&path, err.to_string()))?;
            let encoded = state_encoder.encode_view(&transition.observation_before);
            let view = &transition.observation_before;
            let sample = PolicySample {
                game_id: transition.game_id.clone(),
                state_version: view.state_version,
                round: view.round,
                state: Sample {
                    game_id: transition.game_id.clone(),
                    state_version: view.state_version,
                    round: view.round,
                    card_classes: encoded.card_classes,
                    numeric: encoded.numeric,
                    binary: encoded.binary,
                },
                candidate_actions: actions,
                candidate_features,
                chosen_index,
                chosen_type: ActionType::from(&transition.chosen),
            };
            if is_train {
                dataset.train.push(sample);
            } else {
                dataset.val.push(sample);
            }
        }
    }
    Ok(dataset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataset::loader::{binary_target_len, numeric_target_len};
    use crate::dataset::split::GameSplit;
    use crate::dataset::store::write_jsonl;
    use crate::features::card_encoder::CARD_COUNT;
    use dutch_blitz_protocol::{GamePhase, PlayerView, PublicGameView};
    use std::collections::BTreeMap;

    fn view() -> PublicGameView {
        PublicGameView {
            game_id: "g".to_owned(),
            phase: GamePhase::InProgress,
            round: 1,
            target_score: 75,
            post_refill: dutch_blitz_protocol::PostRefill::Manual,
            state_version: 1,
            started_at: None,
            scores: vec![],
            dutch_piles: dutch_blitz_protocol::DutchPilesView::empty(),
            players: vec![PlayerView {
                player_id: "p0".to_owned(),
                name: "P0".to_owned(),
                seat: 0,
                deck_design: dutch_blitz_protocol::DeckDesign::Pump,
                post_piles: vec![vec![]; 3],
                blitz_count: 1,
                blitz_top: None,
                wood_count: 0,
                wood_top: None,
                hand_count: 0,
            }],
            blitzer: None,
            winners: vec![],
        }
    }

    fn transition(
        game: &str,
        policy: &str,
        accepted: bool,
        chosen_in_candidates: bool,
    ) -> RawTransition {
        let chosen = if chosen_in_candidates {
            GameAction::DealWood
        } else {
            GameAction::RecycleHand
        };
        RawTransition {
            kind: "transition".to_owned(),
            game_id: game.to_owned(),
            policy: policy.to_owned(),
            observation_before: view(),
            candidates: vec![RawCandidate {
                label: "deal".to_owned(),
                action: GameAction::DealWood,
            }],
            chosen,
            accepted,
        }
    }

    fn write_setup(raw: &Path, dataset: &Path, compressed: bool) {
        fs::create_dir_all(raw).unwrap();
        fs::create_dir_all(dataset).unwrap();
        let lines: Vec<String> = [
            transition("train-1", "mid", true, true),
            transition("train-1", "pointy", true, true),
            transition("train-1", "mid", false, true),
            transition("train-1", "simple", true, true),
            transition("train-1", "mid", true, false),
            transition("val-1", "mid", true, true),
            transition("test-1", "mid", true, true),
        ]
        .iter()
        .map(|record| serde_json::to_string(record).unwrap())
        .collect();
        let write_raw = |path: &Path, text: &str| {
            if compressed {
                use std::io::Write as _;
                let file = fs::File::create(path).unwrap();
                let mut encoder = zstd::stream::write::Encoder::new(file, 3).unwrap();
                encoder.write_all(text.as_bytes()).unwrap();
                encoder.finish().unwrap();
            } else {
                fs::write(path, text).unwrap();
            }
        };
        let suffix = if compressed { ".jsonl.zst" } else { ".jsonl" };
        let transitions_text = format!("{}\n", lines.join("\n"));
        let game_end_text = "{\"kind\":\"game_end\",\"game_id\":\"g\"}\n";
        write_raw(&raw.join(format!("00{suffix}")), &transitions_text);
        // A game_end line must be ignored without failing the parse.
        write_raw(&raw.join(format!("01{suffix}")), game_end_text);
        if compressed {
            // Round-1 item 9: plain twins of the same logical games coexist;
            // ingestion must still count each game once.
            fs::write(raw.join("00.jsonl"), &transitions_text).unwrap();
            fs::write(raw.join("01.jsonl"), game_end_text).unwrap();
        }
        // Corpus-directory junk is ignored either way.
        fs::write(raw.join("manifest.json"), "{}").unwrap();
        fs::write(raw.join("SHA256SUMS"), "deadbeef  00.jsonl\n").unwrap();

        let split = GameSplit {
            train: vec!["train-1".to_owned()],
            val: vec!["val-1".to_owned()],
            test: vec!["test-1".to_owned()],
        };
        let manifest = DatasetManifest::new(
            "policy-test".to_owned(),
            42,
            vec![
                "data/raw/train-1.jsonl".to_owned(),
                "data/raw/val-1.jsonl".to_owned(),
                "data/raw/test-1.jsonl".to_owned(),
            ],
            &split,
            1,
            1,
            0,
            0,
            BTreeMap::new(),
            0,
            0,
        );
        write_jsonl(&dataset.join("train.jsonl"), &[]).unwrap();
        write_jsonl(&dataset.join("val.jsonl"), &[]).unwrap();
        write_jsonl(&dataset.join("test.jsonl"), &[]).unwrap();
        fs::write(
            dataset.join(MANIFEST_FILENAME),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn filters_records_and_splits_by_game() {
        let tmp = tempfile::tempdir().unwrap();
        let raw = tmp.path().join("raw");
        let dataset = tmp.path().join("dataset");
        write_setup(&raw, &dataset, false);

        let loaded = load_policy_dataset(&raw, &dataset, TeacherSelection::Mixed).unwrap();
        assert_eq!(loaded.train.len(), 2);
        assert_eq!(loaded.val.len(), 1);
        assert_eq!(loaded.train[0].game_id, "train-1");
        assert_eq!(loaded.val[0].game_id, "val-1");
        assert_eq!(loaded.counts.raw_transitions, 7);
        assert_eq!(loaded.counts.skipped_not_teacher, 1);
        assert_eq!(loaded.counts.skipped_not_accepted, 1);
        assert_eq!(loaded.counts.skipped_chosen_not_in_candidates, 1);
        assert_eq!(loaded.counts.skipped_unknown_game, 1);
        assert_eq!(loaded.counts.skipped_empty_candidates, 0);
        assert!(!loaded
            .game_ids(super::super::loader::Split::Train)
            .intersection(&loaded.game_ids(super::super::loader::Split::Val))
            .next()
            .is_some());
        assert_eq!(
            loaded.train[0].state_dense().len(),
            crate::dataset::loader::INPUT_DIM
        );
        assert_eq!(loaded.train[0].state.card_classes.len(), CARD_COUNT);
        assert_eq!(loaded.train[0].state.numeric.len(), numeric_target_len());
        assert_eq!(loaded.train[0].state.binary.len(), binary_target_len());
    }

    /// Issue #4: each teacher selection keeps only its own policies' decisions
    /// (the shared fixture holds one kept mid, one kept pointy, one kept val
    /// mid, plus simple/not-accepted/not-in-candidates/test-game records).
    #[test]
    fn teacher_selection_filters_each_teacher() {
        let tmp = tempfile::tempdir().unwrap();
        let raw = tmp.path().join("raw");
        let dataset = tmp.path().join("dataset");
        write_setup(&raw, &dataset, false);

        let mid_only = load_policy_dataset(&raw, &dataset, TeacherSelection::Mid).unwrap();
        assert_eq!(mid_only.train.len(), 1);
        assert_eq!(mid_only.val.len(), 1);
        assert_eq!(mid_only.counts.skipped_not_teacher, 2); // pointy + simple
        assert_eq!(mid_only.counts.skipped_not_accepted, 1);
        assert_eq!(mid_only.counts.skipped_chosen_not_in_candidates, 1);
        assert_eq!(mid_only.counts.skipped_unknown_game, 1);

        let pointy_only = load_policy_dataset(&raw, &dataset, TeacherSelection::Pointy).unwrap();
        assert_eq!(pointy_only.train.len(), 1);
        assert_eq!(pointy_only.val.len(), 0);
        assert_eq!(pointy_only.counts.skipped_not_teacher, 6);
        assert_eq!(pointy_only.counts.skipped_not_accepted, 0);
    }

    #[test]
    fn teacher_selection_parses_and_serializes() {
        for (text, expected) in [
            ("mid", TeacherSelection::Mid),
            ("pointy", TeacherSelection::Pointy),
            ("mid+pointy", TeacherSelection::Mixed),
            ("mid,pointy", TeacherSelection::Mixed),
        ] {
            assert_eq!(text.parse::<TeacherSelection>().unwrap(), expected);
            assert_eq!(
                expected.to_string(),
                text.parse::<TeacherSelection>().unwrap().to_string()
            );
        }
        assert_eq!(
            serde_json::to_string(&TeacherSelection::Pointy).unwrap(),
            "\"pointy\""
        );
        assert_eq!(
            serde_json::from_str::<TeacherSelection>("\"mid+pointy\"").unwrap(),
            TeacherSelection::Mixed
        );
        assert!("random".parse::<TeacherSelection>().is_err());
        assert!(TeacherSelection::Mixed.includes("mid"));
        assert!(TeacherSelection::Mixed.includes("pointy"));
        assert!(!TeacherSelection::Mid.includes("pointy"));
        assert!(!TeacherSelection::Pointy.includes("mid"));
    }

    /// Round-1 item 11: headerless v1 lines (compact views without the
    /// header seat map) must surface as a PolicyDataError — never as a
    /// silently empty dataset. The `transition` kind fails the subset
    /// parse (view players lack `player_id`), which must not fall through
    /// to the ignored-other-records path.
    #[test]
    fn headerless_v1_transitions_error_instead_of_empty_dataset() {
        let tmp = tempfile::tempdir().unwrap();
        let raw = tmp.path().join("raw");
        let dataset = tmp.path().join("dataset");
        fs::create_dir_all(&raw).unwrap();
        fs::create_dir_all(&dataset).unwrap();

        // A v0-shaped transition with player_id stripped from its view
        // players: the v1-compact view shape, but with no header line.
        let mut value = serde_json::to_value(transition("train-1", "mid", true, true)).unwrap();
        for player in value["observation_before"]["players"]
            .as_array_mut()
            .unwrap()
        {
            player.as_object_mut().unwrap().remove("player_id");
        }
        fs::write(raw.join("00.jsonl"), format!("{}\n", value)).unwrap();

        let split = GameSplit {
            train: vec!["train-1".to_owned()],
            val: vec!["val-1".to_owned()],
            test: vec![],
        };
        let manifest = DatasetManifest::new(
            "policy-test".to_owned(),
            42,
            vec![
                "data/raw/train-1.jsonl".to_owned(),
                "data/raw/val-1.jsonl".to_owned(),
            ],
            &split,
            0,
            0,
            0,
            0,
            BTreeMap::new(),
            0,
            0,
        );
        fs::write(
            dataset.join(MANIFEST_FILENAME),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let err = load_policy_dataset(&raw, &dataset, TeacherSelection::Mixed)
            .expect_err("headerless v1 transition must error, not load empty");
        assert!(
            err.to_string().contains("transition"),
            "error must name the transition record, got: {err}"
        );
    }

    /// Ticket 18: the policy loader reads `.jsonl.zst` raw files (chosen by
    /// extension) exactly like plain `.jsonl`.
    #[test]
    fn compressed_raw_files_load_like_plain() {
        let tmp = tempfile::tempdir().unwrap();
        let raw = tmp.path().join("raw");
        let dataset = tmp.path().join("dataset");
        write_setup(&raw, &dataset, true);

        let loaded = load_policy_dataset(&raw, &dataset, TeacherSelection::Mixed).unwrap();
        assert_eq!(loaded.train.len(), 2);
        assert_eq!(loaded.val.len(), 1);
        assert_eq!(loaded.train[0].game_id, "train-1");
        assert_eq!(loaded.counts.raw_transitions, 7);
        assert_eq!(loaded.counts.skipped_unknown_game, 1);
    }

    /// Manifests written before `pointy` became a teacher policy carry the
    /// old `skipped_not_mid` key; it must still deserialize.
    #[test]
    fn filter_counts_accept_legacy_skipped_not_mid_key() {
        let counts: PolicyFilterCounts = serde_json::from_str(
            r#"{"raw_transitions":6,"skipped_not_mid":1,"skipped_not_accepted":1,
                 "skipped_empty_candidates":0,"skipped_chosen_not_in_candidates":1,
                 "skipped_unknown_game":1}"#,
        )
        .unwrap();
        assert_eq!(counts.skipped_not_teacher, 1);
    }
}
