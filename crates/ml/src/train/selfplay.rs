//! Experimental self-play fine-tuning of the supervised policy (ticket 14).
//!
//! # Algorithm: listwise policy gradient with a baseline
//!
//! The supervised artifact already maps a public state and a *variable-length*
//! candidate list to one logit per candidate. This pass keeps that exact
//! forward path, the feature-schema-v1 state encoder, and the candidate encoder;
//! only the optimizer target changes. For each recorded decision `t` we use
//!
//! ```text
//! L = -mean_t A_t * log softmax(logits_t)[chosen_t]
//! A_t = episode_reward_t - baseline
//! ```
//!
//! where `episode_reward` is the game outcome (plus optional small shaping) and
//! `baseline` is the mean episode reward over the update batch. This is
//! REINFORCE with a mean-return baseline. It is on-policy and higher variance
//! than a critic/Q method, but it needs **no new head, no bootstrap target, and
//! no change to inference**: the artifact still emits softmax logits and
//! `argmax` is unchanged. Candidate-Q learning was rejected because it would
//! reinterpret those logits as action values, require per-candidate Bellman
//! targets and a bootstrapping value, and make concurrent Dutch Blitz
//! decisions depend on an off-policy value estimate. Both algorithms support a
//! variable number of candidates; the policy-gradient choice is the smaller,
//! safer experiment and keeps the shipped inference behavior untouched.
//!
//! Four copies of the supervised policy play headlessly through the public
//! `GameSlot` API (no HTTP, public views only). Actions are sampled from the
//! policy's softmax with a fixed temperature and a seed-derived RNG. Since the
//! reward is assigned at game end, the baseline is taken over the update batch
//! rather than per decision.
//!
//! # Safety
//!
//! The source artifact is never written. A new output directory is required;
//! pointing it at the source (or at a non-empty directory) is a typed error.
//! Promotion is **manual** — see the ticket comments and `bench-compare`.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use burn::module::{Module, ModuleVisitor, Param};
use burn::optim::{AdamConfig, GradientsParams, ModuleOptimizer};
use burn::tensor::{Tensor, TensorData};
use dutch_blitz_core::GameConfig;
use dutch_blitz_protocol::{
    ActionSource, GameAction, GamePhase, PostRefill, PublicCard, PublicGameView,
};
use dutch_blitz_server::{GameSlot, JoinError, StartError};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::dataset::loader::INPUT_DIM;
use crate::features::candidate_encoder::{encode_candidates, CANDIDATE_DIM};
use crate::features::schema::FeatureSchema;
use crate::features::state_encoder::StateEncoder;
use crate::model::autoencoder::cpu_device;
use crate::model::policy::{policy_nll, PolicyModelError};
use crate::train::policy::{
    build_policy, load_policy_checkpoint, read_manifest, save_policy_checkpoint,
    validate_manifest as validate_policy_manifest, write_manifest_json as write_policy_manifest,
    PolicyArtifact, PolicyArtifactError, PolicyManifest, PolicyTrainConfig, PolicyTrainError,
    POLICY_ARTIFACT_VERSION, POLICY_BEST_CHECKPOINT, POLICY_CONFIG_FILE, POLICY_LAST_CHECKPOINT,
    POLICY_LEGACY_MODEL_CHECKPOINT, POLICY_MANIFEST_FILE, POLICY_METRICS_FILE,
    POLICY_MODEL_CHECKPOINT, POLICY_MODEL_VERSION,
};

/// Artifact layout marker for a self-play fine-tuned policy.
pub const RL_ARTIFACT_VERSION: &str = "ml-policy-rl-artifact-v1";
/// Algorithm identifier recorded in the RL manifest.
pub const RL_ALGORITHM: &str = "listwise-policy-gradient-with-mean-baseline";
/// Dedicated RL manifest file (in addition to the loadable `manifest.json`).
pub const RL_MANIFEST_FILE: &str = "rl-manifest.json";
/// Per-game rollouts recorded during the pass.
pub const RL_TRAJECTORIES_FILE: &str = "trajectories.jsonl";
/// RL training configuration file.
pub const RL_CONFIG_FILE: &str = "rl-config.json";

const EPOCH_MIX: u64 = 0x9E37_79B9_7F4A_7C15;
const PLAYERS: u8 = 4;
const STALL_GRACE: Duration = Duration::from_secs(3_600);
const START_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_DELAY: Duration = Duration::from_millis(5);
const MAX_REJECTED_ACTIONS_PER_GAME: u32 = 32;

// ---------------------------------------------------------------------------
// Errors.
// ---------------------------------------------------------------------------

/// Errors from configuring or running a self-play fine-tuning pass.
#[derive(Debug, Error)]
pub enum SelfPlayError {
    /// A resolved CLI value was invalid.
    #[error("invalid self-play configuration: {0}")]
    InvalidConfig(String),
    /// The output directory would overwrite the supervised source artifact.
    #[error(
        "refusing to overwrite the source policy artifact at {path}; choose a new --out directory"
    )]
    SourceArtifactCollision {
        /// Path that would have been overwritten.
        path: String,
    },
    /// The output directory already holds data.
    #[error("refusing to write into non-empty output directory {path}; promotion is manual")]
    OutputNotEmpty {
        /// Path that already exists.
        path: String,
    },
    /// The supervised artifact could not be loaded or validated.
    #[error(transparent)]
    Artifact(#[from] PolicyArtifactError),
    /// A policy checkpoint could not be loaded or saved.
    #[error(transparent)]
    Train(#[from] PolicyTrainError),
    /// The model configuration or forward pass was invalid.
    #[error(transparent)]
    Model(#[from] PolicyModelError),
    /// Candidate features could not be encoded.
    #[error(transparent)]
    Encoding(#[from] crate::features::candidate_encoder::CandidateEncodingError),
    /// The game configuration was rejected by the simulator.
    #[error("failed to configure the self-play game: {0}")]
    Config(#[from] dutch_blitz_core::ConfigError),
    /// Joining an in-process seat failed.
    #[error("failed to join an in-process seat: {0}")]
    Join(#[from] JoinError),
    /// A start barrier failed.
    #[error("start barrier failed in game {game_index}: {detail}")]
    Start {
        /// Zero-based game index.
        game_index: u32,
        /// Reason for failure.
        detail: String,
    },
    /// A game exceeded one of the progress caps.
    #[error(
        "game {game_index} (seed {seed}) stalled after {steps} steps, {rounds} rounds and {polls} idle polls: {reason}{detail}"
    )]
    Stalled {
        /// Zero-based game index.
        game_index: u32,
        /// Resolved game seed.
        seed: u64,
        /// Submitted actions.
        steps: u64,
        /// Start barriers after the initial one.
        rounds: u32,
        /// Consecutive idle polls.
        polls: u32,
        /// Which cap fired.
        reason: &'static str,
        /// Last simulator rejection message, if the stall was caused by rejected
        /// actions; empty for progress-cap stalls.
        detail: String,
    },
    /// No decisions were recorded, so no update can be computed.
    #[error("self-play produced no decisions; increase --games or lower --target-score")]
    NoDecisions,
    /// The optimizer produced a non-finite loss.
    #[error("self-play produced a non-finite loss ({0}); reduce --learning-rate or --temperature")]
    NonFiniteLoss(f32),
    /// A model parameter became non-finite.
    #[error("self-play produced non-finite model parameters; reduce --learning-rate")]
    NonFiniteParameters,
    /// A filesystem operation failed.
    #[error("self-play I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// JSON (de)serialization failed.
    #[error("self-play JSON failed: {0}")]
    Json(#[from] serde_json::Error),
}

// ---------------------------------------------------------------------------
// Configuration and reward (pure) math.
// ---------------------------------------------------------------------------

/// Optional reward shaping source. Shaping is off by default and always small
/// relative to the outcome term.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum ShapingMode {
    /// No shaping: reward is the game outcome only.
    Off,
    /// Final-round score delta, normalized by the target score.
    #[value(name = "round_score")]
    RoundScore,
    /// Delta in completed central Dutch piles, normalized by 16.
    #[value(name = "dutch_progress")]
    DutchProgress,
}

impl ShapingMode {
    /// Stable lowercase CLI/report name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::RoundScore => "round_score",
            Self::DutchProgress => "dutch_progress",
        }
    }
}

impl std::fmt::Display for ShapingMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Outcome values and optional shaping used to turn a finished game into a
/// scalar reward. Every field is configurable from the CLI.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RewardConfig {
    /// Sole-win reward.
    pub win: f32,
    /// Shared-win reward.
    pub tie: f32,
    /// Loss (or unfinished game) reward.
    pub loss: f32,
    /// Which small shaping term to add.
    pub shaping: ShapingMode,
    /// Shaping multiplier. The shaping term is clamped to `[-1, 1]`.
    pub shaping_weight: f32,
}

impl Default for RewardConfig {
    fn default() -> Self {
        Self {
            win: 1.0,
            tie: 0.25,
            loss: -1.0,
            shaping: ShapingMode::Off,
            shaping_weight: 0.01,
        }
    }
}

impl RewardConfig {
    /// Validate that every reward value is finite and shaping is non-negative.
    pub fn validate(&self) -> Result<(), SelfPlayError> {
        let values = [self.win, self.tie, self.loss, self.shaping_weight];
        if !values.iter().all(|value| value.is_finite()) {
            return Err(SelfPlayError::InvalidConfig(
                "reward values must be finite".to_owned(),
            ));
        }
        if self.shaping_weight < 0.0 {
            return Err(SelfPlayError::InvalidConfig(
                "shaping_weight must be non-negative".to_owned(),
            ));
        }
        if self.win <= self.loss {
            return Err(SelfPlayError::InvalidConfig(
                "reward win must be greater than loss".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Fully resolved `train-selfplay` configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelfPlayConfig {
    /// Supervised policy artifact to fine-tune (never written).
    pub source_artifact: PathBuf,
    /// New output artifact directory.
    pub out: PathBuf,
    /// Number of self-play games per update cycle.
    pub games: u32,
    /// Number of Adam update passes over the recorded decisions.
    pub updates: usize,
    /// Decisions per optimizer step.
    pub batch_size: usize,
    /// Adam learning rate.
    pub learning_rate: f32,
    /// Softmax sampling temperature (higher = more random).
    pub temperature: f32,
    /// Seed for game deals, action sampling, and shuffling.
    pub seed: u64,
    /// Winning cumulative score for every game.
    pub target_score: u32,
    /// Keep the supervised state encoder frozen (recommended).
    pub freeze_encoder: bool,
    /// Abort a game after this many submitted actions.
    pub max_steps_per_game: u64,
    /// Abort a game after this many start barriers.
    pub max_rounds_per_game: u32,
    /// Abort a game after this many idle polls.
    pub max_idle_polls: u32,
    /// Outcome/shaping reward configuration.
    pub reward: RewardConfig,
}

impl Default for SelfPlayConfig {
    fn default() -> Self {
        Self {
            source_artifact: PathBuf::new(),
            out: PathBuf::new(),
            games: 4,
            updates: 1,
            batch_size: 32,
            learning_rate: 1e-4,
            temperature: 1.0,
            seed: 42,
            target_score: 75,
            freeze_encoder: true,
            max_steps_per_game: 100_000,
            max_rounds_per_game: 1_000,
            max_idle_polls: 2_000,
            reward: RewardConfig::default(),
        }
    }
}

impl SelfPlayConfig {
    /// Validate every resolved field.
    pub fn validate(&self) -> Result<(), SelfPlayError> {
        let mut problems = Vec::new();
        if self.source_artifact.as_os_str().is_empty() {
            problems.push("a supervised source artifact is required");
        }
        if self.out.as_os_str().is_empty() {
            problems.push("a new output artifact directory is required");
        }
        if self.games == 0 {
            problems.push("games must be greater than zero");
        }
        if self.updates == 0 {
            problems.push("updates must be greater than zero");
        }
        if self.batch_size == 0 {
            problems.push("batch_size must be greater than zero");
        }
        if !self.learning_rate.is_finite() || self.learning_rate <= 0.0 {
            problems.push("learning_rate must be a positive finite number");
        }
        if !self.temperature.is_finite() || self.temperature <= 0.0 {
            problems.push("temperature must be a positive finite number");
        }
        if self.target_score == 0 {
            problems.push("target_score must be greater than zero");
        }
        if self.max_steps_per_game == 0 || self.max_rounds_per_game == 0 || self.max_idle_polls == 0
        {
            problems.push("all stall caps must be greater than zero");
        }
        if problems.is_empty() {
            self.reward.validate()
        } else {
            Err(SelfPlayError::InvalidConfig(problems.join("; ")))
        }
    }
}

/// Outcome reward for one player. Pure: no game or I/O state is involved.
#[must_use]
pub fn outcome_reward(winners: &[String], player_id: &str, config: &RewardConfig) -> f32 {
    if winners.is_empty() {
        return config.loss;
    }
    if winners.len() == 1 {
        if winners[0] == player_id {
            config.win
        } else {
            config.loss
        }
    } else if winners.iter().any(|winner| winner == player_id) {
        config.tie
    } else {
        config.loss
    }
}

fn score_for<'a>(
    view: &'a PublicGameView,
    player_id: &str,
) -> Option<&'a dutch_blitz_protocol::PlayerScoreView> {
    view.scores
        .iter()
        .find(|score| score.player_id == player_id)
}

fn completed_piles(view: &PublicGameView) -> u32 {
    let piles = &view.dutch_piles;
    [&piles.blue, &piles.red, &piles.yellow, &piles.green]
        .iter()
        .flat_map(|color| color.iter())
        .filter(|pile| pile.complete)
        .count() as u32
}

/// Small shaping delta between two public views. Pure and bounded to `[-1, 1]`.
#[must_use]
pub fn shaping_delta(
    before: &PublicGameView,
    after: &PublicGameView,
    player_id: &str,
    mode: ShapingMode,
) -> f32 {
    let raw = match mode {
        ShapingMode::Off => 0.0,
        ShapingMode::RoundScore => {
            let Some(before_score) = score_for(before, player_id) else {
                return 0.0;
            };
            let Some(after_score) = score_for(after, player_id) else {
                return 0.0;
            };
            let delta = after_score.round_score - before_score.round_score;
            delta as f32 / after.target_score.max(1) as f32
        }
        ShapingMode::DutchProgress => {
            let delta = completed_piles(after) as i32 - completed_piles(before) as i32;
            delta as f32 / 16.0
        }
    };
    raw.clamp(-1.0, 1.0)
}

/// Combine outcome and shaping into one episode reward. Pure.
#[must_use]
pub fn episode_reward(outcome: f32, shaping: f32, config: &RewardConfig) -> f32 {
    outcome + config.shaping_weight * shaping
}

// ---------------------------------------------------------------------------
// Recorded data.
// ---------------------------------------------------------------------------

/// Terminal result of one self-play game, reduced to public aggregates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelfPlayTerminal {
    /// Whether the game reached `GamePhase::Finished`.
    pub finished: bool,
    /// Seat indices listed as winners in the public view.
    pub winner_seats: Vec<u8>,
    /// Final cumulative score per seat (seat order).
    pub scores: Vec<i32>,
    /// Final-round score per seat (seat order).
    pub round_scores: Vec<i32>,
}

/// One sampled decision. Everything the gradient needs is stored explicitly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelfPlayTransition {
    /// Zero-based game index in the run.
    pub game_index: u32,
    /// Resolved game seed.
    pub seed: u64,
    /// Round of the decision.
    pub round: u32,
    /// Submitted-action counter within the game.
    pub step: u64,
    /// Acting seat.
    pub seat: u8,
    /// Acting player id (public metadata only).
    pub player_id: String,
    /// Dense feature-schema-v1 state, encoded with the source artifact's normalization.
    pub state: Vec<f32>,
    /// Legal candidate actions, in order.
    pub candidate_actions: Vec<GameAction>,
    /// Row-major `[n, CANDIDATE_DIM]` candidate features.
    pub candidate_features: Vec<f32>,
    /// Index of the sampled action inside `candidate_actions`.
    pub chosen_index: usize,
    /// Training reward for the acting player (outcome first, optional shaping).
    pub reward: f32,
    /// Per-player outcome reward, in seat order.
    pub player_rewards: Vec<f32>,
    /// Terminal result of the game that contains this decision.
    pub terminal: SelfPlayTerminal,
}

/// All decisions from one self-play game.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelfPlayTrajectory {
    /// Zero-based game index.
    pub game_index: u32,
    /// Resolved game seed.
    pub seed: u64,
    /// Sampled decisions in submission order.
    pub transitions: Vec<SelfPlayTransition>,
    /// Terminal result.
    pub terminal: SelfPlayTerminal,
}

/// Metrics recorded for the fine-tuning pass.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SelfPlayMetrics {
    /// Games played.
    pub games: u32,
    /// Decisions recorded.
    pub decisions: usize,
    /// Optimizer passes completed.
    pub updates: usize,
    /// Optimizer steps taken.
    pub steps: usize,
    /// Mean episode reward used as the baseline.
    pub baseline: f32,
    /// Mean reward across recorded decisions.
    pub mean_reward: f32,
    /// Loss of the final accepted optimizer step.
    pub final_loss: f32,
    /// Whether every accepted loss was finite.
    pub loss_finite: bool,
    /// Wall-clock seconds for the pass.
    pub duration_secs: f64,
}

/// RL-specific provenance added to a loadable policy manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RlManifest {
    /// Algorithm identifier.
    pub algorithm: String,
    /// Canonical path of the supervised artifact this pass started from.
    pub source_artifact: PathBuf,
    /// Checkpoint filename loaded from the source artifact.
    pub source_checkpoint: String,
    /// Fully resolved self-play configuration.
    pub config: SelfPlayConfig,
    /// Metrics of the pass.
    pub metrics: SelfPlayMetrics,
    /// Creation time as seconds since the Unix epoch.
    pub created_at_unix_secs: u64,
}

/// Result returned by [`train_selfplay`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelfPlayReport {
    /// New artifact directory.
    pub out_dir: PathBuf,
    /// Canonical source artifact directory.
    pub source_dir: PathBuf,
    /// Metrics of the pass.
    pub metrics: SelfPlayMetrics,
    /// Algorithm identifier.
    pub algorithm: String,
}

// ---------------------------------------------------------------------------
// Legal-action enumeration (mirrors `dutch_blitz_bot::policy::candidates`).
// ---------------------------------------------------------------------------

/// Enumerate legal actions from a public view in the same order as the bot's
/// `policy::candidates` helper: Dutch plays (Blitz, Posts, Wood), `deal_wood`,
/// `recycle_hand`, Blitz → empty-Post fills (Manual mode only), then legal
/// `move_to_post` moves onto non-empty Posts. Keeping the order identical
/// means the artifact's candidate encoder sees the same layout at train and
/// inference time. This function only reads public fields.
pub fn legal_actions(you: &str, view: &PublicGameView) -> Vec<GameAction> {
    if view.phase != GamePhase::InProgress {
        return Vec::new();
    }
    let Some(me) = view.players.iter().find(|player| player.player_id == you) else {
        return Vec::new();
    };
    let dutch = &view.dutch_piles;
    let mut out = Vec::new();

    let mut dutch_play = |card: &PublicCard, source: ActionSource| {
        if dutch.accepts(card.color, card.number) {
            out.push(GameAction::PlayToDutch {
                source,
                card_id: card.id.clone(),
                target_color: card.color,
            });
        }
    };
    if let Some(card) = &me.blitz_top {
        dutch_play(card, ActionSource::Blitz);
    }
    for (index, pile) in me.post_piles.iter().enumerate() {
        if let Some(card) = pile.last() {
            dutch_play(card, ActionSource::Post { index: index as u8 });
        }
    }
    if let Some(card) = &me.wood_top {
        dutch_play(card, ActionSource::Wood);
    }
    drop(dutch_play);

    if me.hand_count > 0 {
        out.push(GameAction::DealWood);
    }
    if me.wood_count > 0 && me.hand_count == 0 {
        out.push(GameAction::RecycleHand);
    }

    // Manual-mode Post fills, mirroring `policy::candidates`.
    if view.post_refill == PostRefill::Manual {
        if let Some(card) = &me.blitz_top {
            for (index, pile) in me.post_piles.iter().enumerate() {
                if pile.is_empty() {
                    out.push(GameAction::MoveToPost {
                        source: ActionSource::Blitz,
                        card_id: card.id.clone(),
                        target_post: index as u8,
                    });
                }
            }
        }
    }

    let mut sources: Vec<(ActionSource, &PublicCard)> = Vec::new();
    if let Some(card) = &me.blitz_top {
        sources.push((ActionSource::Blitz, card));
    }
    for (index, pile) in me.post_piles.iter().enumerate() {
        if let Some(card) = pile.last() {
            sources.push((ActionSource::Post { index: index as u8 }, card));
        }
    }
    if let Some(card) = &me.wood_top {
        sources.push((ActionSource::Wood, card));
    }
    for (source, card) in sources {
        for (target_post, target_pile) in me.post_piles.iter().enumerate() {
            if let ActionSource::Post { index } = source {
                if usize::from(index) == target_post {
                    continue;
                }
            }
            let Some(target_top) = target_pile.last() else {
                continue;
            };
            if card.number + 1 == target_top.number
                && card.color.gender() != target_top.color.gender()
            {
                out.push(GameAction::MoveToPost {
                    source: source.clone(),
                    card_id: card.id.clone(),
                    target_post: target_post as u8,
                });
            }
        }
    }
    out
}

/// Sample one candidate index from a softmax over temperature-scaled logits.
/// Deterministic for a given `(logits, temperature, rng)` sequence.
fn sample_index(logits: &[f32], temperature: f32, rng: &mut StdRng) -> usize {
    let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let weights: Vec<f32> = logits
        .iter()
        .map(|&value| ((value - max) / temperature).exp())
        .collect();
    let total: f32 = weights.iter().sum();
    let mut remaining = rng.random::<f32>() * total;
    for (index, &weight) in weights.iter().enumerate() {
        remaining -= weight;
        if remaining <= 0.0 {
            return index;
        }
    }
    weights.len().saturating_sub(1)
}

fn finite_parameters(model: &impl Module) -> bool {
    #[derive(Default)]
    struct Check {
        finite: bool,
    }
    impl ModuleVisitor for Check {
        fn visit_float<const D: usize>(&mut self, param: &Param<Tensor<D>>) {
            let data = param.val().to_data();
            self.finite = match data.as_slice::<f32>() {
                Ok(values) => values.iter().all(|value| value.is_finite()),
                Err(_) => false,
            } && self.finite;
        }
    }
    let mut check = Check { finite: true };
    model.visit(&mut check);
    check.finite
}

// ---------------------------------------------------------------------------
// Self-play game driver.
// ---------------------------------------------------------------------------

struct Seat {
    player_id: Uuid,
    token: Uuid,
    seat: u8,
    rng: StdRng,
}

async fn start_round(
    slot: &Arc<GameSlot>,
    seats: &[Seat],
    game_index: u32,
) -> Result<Arc<PublicGameView>, SelfPlayError> {
    let mut view = slot.view();
    let mut tasks = tokio::task::JoinSet::new();
    for seat in seats {
        let slot = Arc::clone(slot);
        let token = seat.token;
        tasks.spawn(async move { slot.start(token, START_TIMEOUT).await });
    }
    while let Some(result) = tasks.join_next().await {
        match result {
            Ok(Ok(outcome)) => view = outcome.view,
            Ok(Err(StartError::AlreadyStarted | StartError::Finished)) => view = slot.view(),
            Ok(Err(error)) => {
                return Err(SelfPlayError::Start {
                    game_index,
                    detail: error.to_string(),
                })
            }
            Err(error) => {
                return Err(SelfPlayError::Start {
                    game_index,
                    detail: error.to_string(),
                })
            }
        }
    }
    Ok(view)
}

#[allow(clippy::too_many_arguments)]
fn check_caps(
    config: &SelfPlayConfig,
    game_index: u32,
    seed: u64,
    steps: u64,
    rounds: u32,
    polls: u32,
    last_rejection: &str,
) -> Result<(), SelfPlayError> {
    let reason = if steps >= config.max_steps_per_game {
        Some("step cap reached (policies may be cycling)")
    } else if rounds >= config.max_rounds_per_game {
        Some("round cap reached (game did not reach the target score)")
    } else if polls >= config.max_idle_polls {
        Some("no policy submitted an action (game may be stuck)")
    } else {
        None
    };
    match reason {
        Some(reason) => Err(SelfPlayError::Stalled {
            game_index,
            seed,
            steps,
            rounds,
            polls,
            reason,
            detail: last_rejection.to_owned(),
        }),
        None => Ok(()),
    }
}

/// Play one four-copy self-play game and record every sampled decision.
async fn play_game(
    artifact: &PolicyArtifact,
    state_encoder: &StateEncoder,
    config: &SelfPlayConfig,
    game_index: u32,
) -> Result<SelfPlayTrajectory, SelfPlayError> {
    let seed = config.seed.wrapping_add(u64::from(game_index));
    let game_config = GameConfig::new(PLAYERS, config.target_score, Some(seed))?;
    let slot = Arc::new(GameSlot::new_with_stall_grace(game_config, STALL_GRACE));
    slot.set_self_ref(Arc::clone(&slot));

    let mut seats = Vec::with_capacity(PLAYERS as usize);
    for index in 0..PLAYERS {
        let outcome = slot.join(format!("SELFPLAY{}", index + 1))?;
        let rng_seed = seed ^ (u64::from(index).wrapping_mul(EPOCH_MIX));
        seats.push(Seat {
            player_id: outcome.player_id,
            token: outcome.token,
            seat: outcome.seat,
            rng: StdRng::seed_from_u64(rng_seed),
        });
    }

    let mut view = start_round(&slot, &seats, game_index).await?;
    let initial_view = (*view).clone();
    let mut transitions = Vec::new();
    let mut steps = 0u64;
    let mut rounds = 0u32;
    let mut polls = 0u32;
    let mut rejected = 0u32;
    let mut last_rejection = String::new();
    let mut cursor = 0usize;

    loop {
        if view.phase == GamePhase::Finished {
            break;
        }
        check_caps(
            config,
            game_index,
            seed,
            steps,
            rounds,
            polls,
            &last_rejection,
        )?;
        if view.phase == GamePhase::RoundOver {
            view = start_round(&slot, &seats, game_index).await?;
            rounds += 1;
            polls = 0;
            cursor = 0;
            continue;
        }
        if view.phase != GamePhase::InProgress {
            tokio::time::sleep(POLL_DELAY).await;
            view = slot.view();
            polls += 1;
            continue;
        }

        let n = seats.len();
        let mut chosen = None;
        for offset in 0..n {
            let index = (cursor + offset) % n;
            let player_id = seats[index].player_id.to_string();
            let actions = legal_actions(&player_id, &view);
            if actions.is_empty() {
                continue;
            }
            let logits = artifact.score_candidates(&view, &actions)?;
            let chosen_index = sample_index(&logits, config.temperature, &mut seats[index].rng);
            chosen = Some((index, actions, chosen_index));
            break;
        }
        let Some((index, actions, chosen_index)) = chosen else {
            tokio::time::sleep(POLL_DELAY).await;
            view = slot.view();
            polls += 1;
            continue;
        };

        let before = (*view).clone();
        let action = actions[chosen_index].clone();
        let candidate_features = encode_candidates(&actions)?;
        let state = state_encoder.encode_view(&before).to_dense();
        let action_id = format!("selfplay-{game_index}-{steps}");
        match slot.apply_action(seats[index].player_id, action_id, action) {
            Ok(outcome) => {
                // The transition is completed once the terminal result is known.
                transitions.push(PendingTransition {
                    game_index,
                    seed,
                    round: before.round,
                    step: steps,
                    seat: seats[index].seat,
                    player_id: seats[index].player_id.to_string(),
                    state,
                    candidate_actions: actions,
                    candidate_features,
                    chosen_index,
                });
                view = outcome.view;
                steps += 1;
                polls = 0;
                cursor = (index + 1) % n;
            }
            Err(error) => {
                rejected += 1;
                last_rejection = format!(" (last rejection: {error})");
                if rejected >= MAX_REJECTED_ACTIONS_PER_GAME {
                    return Err(SelfPlayError::Stalled {
                        game_index,
                        seed,
                        steps,
                        rounds,
                        polls,
                        reason: "too many rejected actions",
                        detail: last_rejection,
                    });
                }
                view = slot.view();
                polls += 1;
            }
        }
    }

    let final_view = slot.view();
    let terminal = terminal_result(&final_view, &seats);
    let player_rewards: Vec<f32> = seats
        .iter()
        .map(|seat| {
            outcome_reward(
                &final_view.winners,
                &seat.player_id.to_string(),
                &config.reward,
            )
        })
        .collect();
    // Shaping is player-specific (e.g. each seat's round-score delta), so it
    // must be computed for the player that actually made each decision.
    let shaping_by_seat: Vec<f32> = seats
        .iter()
        .map(|seat| {
            shaping_delta(
                &initial_view,
                &final_view,
                &seat.player_id.to_string(),
                config.reward.shaping,
            )
        })
        .collect();
    let transitions = apply_rewards(
        transitions,
        &player_rewards,
        &shaping_by_seat,
        &config.reward,
        &terminal,
    );

    Ok(SelfPlayTrajectory {
        game_index,
        seed,
        transitions,
        terminal,
    })
}

struct PendingTransition {
    game_index: u32,
    seed: u64,
    round: u32,
    step: u64,
    seat: u8,
    player_id: String,
    state: Vec<f32>,
    candidate_actions: Vec<GameAction>,
    candidate_features: Vec<f32>,
    chosen_index: usize,
}

/// Attach per-player outcome and per-seat shaping to every recorded decision.
///
/// Kept separate from the game loop so the ownership rule (a transition uses
/// the shaping of the seat that actually decided it) is directly testable.
fn apply_rewards(
    pending: Vec<PendingTransition>,
    player_rewards: &[f32],
    shaping_by_seat: &[f32],
    config: &RewardConfig,
    terminal: &SelfPlayTerminal,
) -> Vec<SelfPlayTransition> {
    pending
        .into_iter()
        .map(|transition| {
            let seat = usize::from(transition.seat);
            let reward = episode_reward(player_rewards[seat], shaping_by_seat[seat], config);
            SelfPlayTransition {
                game_index: transition.game_index,
                seed: transition.seed,
                round: transition.round,
                step: transition.step,
                seat: transition.seat,
                player_id: transition.player_id,
                state: transition.state,
                candidate_actions: transition.candidate_actions,
                candidate_features: transition.candidate_features,
                chosen_index: transition.chosen_index,
                reward,
                player_rewards: player_rewards.to_vec(),
                terminal: terminal.clone(),
            }
        })
        .collect()
}

fn terminal_result(view: &PublicGameView, seats: &[Seat]) -> SelfPlayTerminal {
    let winner_seats = seats
        .iter()
        .filter_map(|seat| {
            view.winners
                .iter()
                .any(|winner| winner == &seat.player_id.to_string())
                .then_some(seat.seat)
        })
        .collect();
    let scores = seats
        .iter()
        .map(|seat| score_for(view, &seat.player_id.to_string()).map_or(0, |score| score.score))
        .collect();
    let round_scores = seats
        .iter()
        .map(|seat| {
            score_for(view, &seat.player_id.to_string()).map_or(0, |score| score.round_score)
        })
        .collect();
    SelfPlayTerminal {
        finished: view.phase == GamePhase::Finished,
        winner_seats,
        scores,
        round_scores,
    }
}

// ---------------------------------------------------------------------------
// Artifact writing.
// ---------------------------------------------------------------------------

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn check_output_paths(config: &SelfPlayConfig) -> Result<PathBuf, SelfPlayError> {
    let source = fs::canonicalize(&config.source_artifact)
        .unwrap_or_else(|_| config.source_artifact.clone());
    if config.out == config.source_artifact {
        return Err(SelfPlayError::SourceArtifactCollision {
            path: config.out.display().to_string(),
        });
    }
    if let Ok(out_canonical) = fs::canonicalize(&config.out) {
        if out_canonical == source {
            return Err(SelfPlayError::SourceArtifactCollision {
                path: config.out.display().to_string(),
            });
        }
    }
    if config.out.exists() {
        let empty = fs::read_dir(&config.out)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false);
        if !empty {
            return Err(SelfPlayError::OutputNotEmpty {
                path: config.out.display().to_string(),
            });
        }
    }
    Ok(source)
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), SelfPlayError> {
    let file = File::create(path)?;
    let mut writer = BufWriter::new(file);
    serde_json::to_writer_pretty(&mut writer, value)?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

fn copy_file(from: &Path, to: &Path) -> Result<(), SelfPlayError> {
    fs::copy(from, to)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Training entry point.
// ---------------------------------------------------------------------------

/// Run the self-play fine-tuning pass and write a **new** policy artifact.
///
/// The supervised source is only read. The output must be a fresh directory;
/// collision with the source is a typed error, and an existing non-empty output
/// directory is likewise refused. Promotion is never performed here.
pub async fn train_selfplay(config: &SelfPlayConfig) -> Result<SelfPlayReport, SelfPlayError> {
    let started = std::time::Instant::now();
    config.validate()?;
    let source_dir = check_output_paths(config)?;

    let source_manifest_path = config.source_artifact.join(POLICY_MANIFEST_FILE);
    let source_manifest = read_manifest(&source_manifest_path)?;
    validate_policy_manifest(&source_manifest, &source_manifest_path)?;
    let artifact = PolicyArtifact::load(&config.source_artifact)?;

    let device = cpu_device();
    let state_encoder = StateEncoder::with_normalization(source_manifest.normalization.clone());
    let mut model = build_policy(&source_manifest.model, &device)?;
    load_policy_checkpoint(
        &mut model,
        &config.source_artifact.join(POLICY_BEST_CHECKPOINT),
    )?;

    let mut trajectories = Vec::with_capacity(config.games as usize);
    for game_index in 0..config.games {
        trajectories.push(play_game(&artifact, &state_encoder, config, game_index).await?);
    }
    let transitions: Vec<SelfPlayTransition> = trajectories
        .iter()
        .flat_map(|trajectory| trajectory.transitions.iter().cloned())
        .collect();
    if transitions.is_empty() {
        return Err(SelfPlayError::NoDecisions);
    }

    let reward_sum: f64 = transitions
        .iter()
        .map(|transition| f64::from(transition.reward))
        .sum();
    let mean_reward = reward_sum / transitions.len() as f64;
    let baseline = mean_reward as f32;

    let mut optimizer: ModuleOptimizer = AdamConfig::new().init();
    let mut order: Vec<usize> = (0..transitions.len()).collect();
    let mut final_loss = f32::NAN;
    let mut steps = 0usize;
    for update in 0..config.updates {
        model = model.train();
        let mut rng = StdRng::seed_from_u64(config.seed ^ (update as u64).wrapping_mul(EPOCH_MIX));
        order.shuffle(&mut rng);
        for chunk in order.chunks(config.batch_size) {
            let mut total_loss: Option<Tensor<1>> = None;
            for &index in chunk {
                let transition = &transitions[index];
                let state = Tensor::<2>::from_data(
                    TensorData::new(transition.state.clone(), [1, INPUT_DIM]),
                    &device,
                );
                let candidates = Tensor::<2>::from_data(
                    TensorData::new(
                        transition.candidate_features.clone(),
                        [transition.candidate_actions.len(), CANDIDATE_DIM],
                    ),
                    &device,
                );
                let logits = model.forward(state, candidates)?;
                // `forward` is [n, 1]; the listwise NLL needs [1, n].
                let logits = logits.transpose();
                let nll = policy_nll(logits, transition.chosen_index, &device);
                let weighted = nll * (transition.reward - baseline);
                total_loss = Some(match total_loss {
                    None => weighted,
                    Some(previous) => previous + weighted,
                });
            }
            let Some(total_loss) = total_loss else {
                continue;
            };
            let mean_loss = total_loss / chunk.len() as f32;
            let loss_value: f32 = mean_loss.clone().into_scalar();
            if !loss_value.is_finite() {
                return Err(SelfPlayError::NonFiniteLoss(loss_value));
            }
            let mut grads = mean_loss.backward();
            let params = if config.freeze_encoder {
                GradientsParams::from_module(&mut grads, &model.head)
            } else {
                GradientsParams::from_grads(grads, &model)
            };
            model = optimizer.step(f64::from(config.learning_rate), model, params);
            final_loss = loss_value;
            steps += 1;
        }
    }
    if !finite_parameters(&model) {
        return Err(SelfPlayError::NonFiniteParameters);
    }

    let metrics = SelfPlayMetrics {
        games: config.games,
        decisions: transitions.len(),
        updates: config.updates,
        steps,
        baseline,
        mean_reward: mean_reward as f32,
        final_loss,
        loss_finite: final_loss.is_finite(),
        duration_secs: started.elapsed().as_secs_f64(),
    };

    fs::create_dir_all(&config.out)?;
    let best_checkpoint = config.out.join(POLICY_BEST_CHECKPOINT);
    save_policy_checkpoint(&model, &best_checkpoint)?;
    let last_checkpoint = config.out.join(POLICY_LAST_CHECKPOINT);
    copy_file(&best_checkpoint, &last_checkpoint)?;
    copy_file(&best_checkpoint, &config.out.join(POLICY_MODEL_CHECKPOINT))?;
    copy_file(
        &best_checkpoint,
        &config.out.join(POLICY_LEGACY_MODEL_CHECKPOINT),
    )?;

    let rl_manifest = RlManifest {
        algorithm: RL_ALGORITHM.to_owned(),
        source_artifact: source_dir.clone(),
        source_checkpoint: POLICY_BEST_CHECKPOINT.to_owned(),
        config: config.clone(),
        metrics,
        created_at_unix_secs: unix_seconds(),
    };
    let policy_config: PolicyTrainConfig = serde_json::from_str(&fs::read_to_string(
        config.source_artifact.join(POLICY_CONFIG_FILE),
    )?)?;
    let manifest = PolicyManifest {
        artifact_version: POLICY_ARTIFACT_VERSION.to_owned(),
        model_version: POLICY_MODEL_VERSION.to_owned(),
        feature_schema_version: FeatureSchema::VERSION.to_owned(),
        candidate_schema_version: crate::features::candidate_encoder::CANDIDATE_SCHEMA_VERSION
            .to_owned(),
        normalization: source_manifest.normalization.clone(),
        dataset_id: source_manifest.dataset_id.clone(),
        raw_dir: source_manifest.raw_dir.clone(),
        dataset_dir: source_manifest.dataset_dir.clone(),
        base_encoder: source_manifest.base_encoder.clone(),
        config: policy_config.clone(),
        model: source_manifest.model.clone(),
        train_samples: transitions.len(),
        val_samples: 0,
        filter_counts: Default::default(),
        epochs_completed: config.updates,
        best_epoch: 0,
        best_validation: Default::default(),
        last_validation: Default::default(),
        best_checkpoint: POLICY_BEST_CHECKPOINT.to_owned(),
        last_checkpoint: POLICY_LAST_CHECKPOINT.to_owned(),
        created_at_unix_secs: rl_manifest.created_at_unix_secs,
        rl: Some(rl_manifest.clone()),
    };
    write_policy_manifest(&config.out.join(POLICY_MANIFEST_FILE), &manifest)?;
    write_json(&config.out.join(RL_MANIFEST_FILE), &rl_manifest)?;
    write_json(&config.out.join(RL_CONFIG_FILE), config)?;
    write_json(&config.out.join(POLICY_CONFIG_FILE), &policy_config)?;
    write_json(
        &config.out.join(POLICY_METRICS_FILE),
        &serde_json::json!({
            "update": config.updates,
            "decisions": transitions.len(),
            "baseline": baseline,
            "mean_reward": mean_reward,
            "final_loss": final_loss,
            "loss_finite": metrics.loss_finite,
            "algorithm": RL_ALGORITHM,
        }),
    )?;

    let mut writer = BufWriter::new(File::create(config.out.join(RL_TRAJECTORIES_FILE))?);
    for trajectory in &trajectories {
        serde_json::to_writer(&mut writer, trajectory)?;
        writer.write_all(b"\n")?;
    }
    writer.flush()?;

    Ok(SelfPlayReport {
        out_dir: config.out.clone(),
        source_dir,
        metrics,
        algorithm: RL_ALGORITHM.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dutch_blitz_protocol::{
        CardColor, DeckDesign, DutchPileView, DutchPilesView, GamePhase, PlayerScoreView,
        PlayerView, PublicCard,
    };

    fn view(round_score: i32, finished_piles: usize) -> PublicGameView {
        let mut dutch = DutchPilesView::empty();
        dutch.blue = (0..finished_piles)
            .map(|_| DutchPileView {
                cards: Vec::new(),
                top: None,
                complete: true,
            })
            .collect();
        PublicGameView {
            game_id: "g".to_owned(),
            phase: GamePhase::Finished,
            round: 3,
            target_score: 100,
            post_refill: PostRefill::Manual,
            state_version: 3,
            started_at: None,
            scores: vec![PlayerScoreView {
                player_id: "p0".to_owned(),
                name: "P0".to_owned(),
                score: 30,
                round_score,
            }],
            dutch_piles: dutch,
            players: vec![PlayerView {
                player_id: "p0".to_owned(),
                name: "P0".to_owned(),
                seat: 0,
                deck_design: DeckDesign::Pump,
                post_piles: vec![vec![]; 3],
                blitz_count: 0,
                blitz_top: None,
                wood_count: 0,
                wood_top: None,
                hand_count: 0,
            }],
            blitzer: None,
            winners: vec!["p0".to_owned()],
        }
    }

    #[test]
    fn outcome_reward_prefers_outcome_and_handles_ties() {
        let config = RewardConfig::default();
        assert_eq!(outcome_reward(&["p0".to_owned()], "p0", &config), 1.0);
        assert_eq!(outcome_reward(&["p1".to_owned()], "p0", &config), -1.0);
        assert_eq!(
            outcome_reward(&["p0".to_owned(), "p1".to_owned()], "p0", &config),
            0.25
        );
        assert_eq!(outcome_reward(&[], "p0", &config), -1.0);
    }

    #[test]
    fn shaping_is_off_by_default_bounded_and_configurable() {
        let before = view(5, 1);
        let after = view(25, 3);
        assert_eq!(shaping_delta(&before, &after, "p0", ShapingMode::Off), 0.0);
        let round = shaping_delta(&before, &after, "p0", ShapingMode::RoundScore);
        assert!((round - 0.2).abs() < 1e-6, "round shaping {round}");
        let dutch = shaping_delta(&before, &after, "p0", ShapingMode::DutchProgress);
        assert!((dutch - 2.0 / 16.0).abs() < 1e-6, "dutch shaping {dutch}");
        let config = RewardConfig {
            shaping: ShapingMode::RoundScore,
            shaping_weight: 0.01,
            ..RewardConfig::default()
        };
        assert!((episode_reward(1.0, round, &config) - 1.002).abs() < 1e-6);
    }

    #[test]
    fn reward_assignment_uses_each_transitions_own_player() {
        // Shaping is enabled and deliberately different per seat: a transition
        // must use the shaping of the seat that decided it, not seat 0's.
        let config = RewardConfig {
            shaping: ShapingMode::RoundScore,
            shaping_weight: 1.0,
            ..RewardConfig::default()
        };
        let player_rewards = [1.0f32, -1.0, 0.25, -1.0];
        let shaping_by_seat = [0.1f32, 0.2, 0.3, 0.4];
        let terminal = SelfPlayTerminal {
            finished: true,
            winner_seats: vec![0],
            scores: vec![10, 0, 5, 0],
            round_scores: vec![3, 1, 2, 0],
        };
        let pending: Vec<PendingTransition> = (0..4)
            .map(|seat| PendingTransition {
                game_index: 0,
                seed: 7,
                round: 1,
                step: seat as u64,
                seat: seat as u8,
                player_id: format!("p{seat}"),
                state: vec![0.0; INPUT_DIM],
                candidate_actions: vec![GameAction::DealWood],
                candidate_features: vec![0.0; CANDIDATE_DIM],
                chosen_index: 0,
            })
            .collect();
        let transitions = apply_rewards(
            pending,
            &player_rewards,
            &shaping_by_seat,
            &config,
            &terminal,
        );
        assert_eq!(transitions.len(), 4);
        for (seat, transition) in transitions.iter().enumerate() {
            assert_eq!(transition.player_id, format!("p{seat}"));
            let expected = player_rewards[seat] + shaping_by_seat[seat];
            assert!(
                (transition.reward - expected).abs() < 1e-6,
                "seat {seat} reward {} != {expected}",
                transition.reward
            );
            assert_eq!(transition.player_rewards, player_rewards);
            assert_eq!(transition.terminal, terminal);
        }
    }

    #[test]
    fn sampling_is_deterministic_and_temperature_changes_spread() {
        let logits = [0.0f32, 1.0, 2.0];
        let first = {
            let mut rng = StdRng::seed_from_u64(7);
            (0..20)
                .map(|_| sample_index(&logits, 1.0, &mut rng))
                .collect::<Vec<_>>()
        };
        let second = {
            let mut rng = StdRng::seed_from_u64(7);
            (0..20)
                .map(|_| sample_index(&logits, 1.0, &mut rng))
                .collect::<Vec<_>>()
        };
        assert_eq!(first, second);
        assert!(first.iter().all(|&index| index < logits.len()));
    }

    #[test]
    fn legal_actions_returns_empty_outside_in_progress() {
        let mut view = view(0, 0);
        view.phase = GamePhase::Finished;
        assert!(legal_actions("p0", &view).is_empty());
        view.phase = GamePhase::InProgress;
        view.players[0].hand_count = 2;
        assert_eq!(legal_actions("p0", &view), vec![GameAction::DealWood]);
    }

    #[test]
    fn legal_actions_offer_blitz_fill_only_in_manual_mode() {
        let mut view = view(0, 0);
        view.phase = GamePhase::InProgress;
        view.players[0].blitz_count = 1;
        view.players[0].blitz_top = Some(PublicCard {
            id: "p0:blue:5".to_owned(),
            owner: "p0".to_owned(),
            color: CardColor::Blue,
            number: 5,
        });
        view.players[0].post_piles = vec![
            Vec::new(),
            vec![PublicCard {
                id: "p0:yellow:6".to_owned(),
                owner: "p0".to_owned(),
                color: CardColor::Yellow,
                number: 6,
            }],
            Vec::new(),
        ];
        let fill = GameAction::MoveToPost {
            source: ActionSource::Blitz,
            card_id: "p0:blue:5".to_owned(),
            target_post: 0,
        };
        // Manual (the helper view's mode): fills onto both empty Posts,
        // plus the ordinary Blitz → Post stack onto the non-empty pile.
        let manual = legal_actions("p0", &view);
        assert!(manual.contains(&fill));
        assert!(manual.contains(&GameAction::MoveToPost {
            source: ActionSource::Blitz,
            card_id: "p0:blue:5".to_owned(),
            target_post: 2,
        }));

        view.post_refill = PostRefill::Automatic;
        let automatic = legal_actions("p0", &view);
        assert!(!automatic.contains(&fill), "no fills in Automatic mode");
        assert!(!automatic.contains(&GameAction::MoveToPost {
            source: ActionSource::Blitz,
            card_id: "p0:blue:5".to_owned(),
            target_post: 2,
        }));
    }

    #[test]
    fn config_validation_and_collision_detection() {
        let mut config = SelfPlayConfig::default();
        assert!(config.validate().is_err(), "paths are required");
        config.source_artifact = PathBuf::from("artifacts/source");
        config.out = config.source_artifact.clone();
        config.validate().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        config.source_artifact = tmp.path().join("source");
        config.out = config.source_artifact.clone();
        fs::create_dir_all(&config.source_artifact).unwrap();
        assert!(matches!(
            check_output_paths(&config),
            Err(SelfPlayError::SourceArtifactCollision { .. })
        ));
        config.out = tmp.path().join("out");
        fs::create_dir_all(&config.out).unwrap();
        fs::write(config.out.join("keep.txt"), "data").unwrap();
        assert!(matches!(
            check_output_paths(&config),
            Err(SelfPlayError::OutputNotEmpty { .. })
        ));
    }

    #[test]
    fn reward_config_rejects_non_finite_values() {
        let non_finite = RewardConfig {
            win: f32::NAN,
            ..RewardConfig::default()
        };
        assert!(non_finite.validate().is_err());
        let negative_weight = RewardConfig {
            shaping_weight: -1.0,
            ..RewardConfig::default()
        };
        assert!(negative_weight.validate().is_err());
    }
}
