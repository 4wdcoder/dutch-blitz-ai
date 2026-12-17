//! Seeded in-process benchmark of `bot-ml1` against the baselines (ticket 13).
//!
//! The harness seats the policy under test in seat 0 and three baseline policies
//! in seats 1–3, then drives each game to `GamePhase::Finished` through the
//! public [`GameSlot`] API, exactly like the headless collector. Every run also
//! plays a calibration series with four `mid` policies and the same seed, game
//! count, and target score.
//!
//! Results are plain data structs ([`SeriesSummary`], [`BenchmarkReport`]) so
//! gate evaluation ([`evaluate_gate`]) is a pure function that can be tested
//! without starting a game. Reports contain only deterministic aggregates: no
//! game ids, player ids, or timestamps leak into the JSON or Markdown output.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clap::ValueEnum;
use dutch_blitz_core::{ConfigError, GameConfig};
use dutch_blitz_protocol::{GameAction, GamePhase, PublicGameView};
use dutch_blitz_server::{ActionError, GameSlot, JoinError, StartError};
use serde::Serialize;
use thiserror::Error;
use uuid::Uuid;

use crate::ml1::{FallbackMode, Ml1Policy};
use crate::policy::{self, MidPolicy, Observation, Policy};

/// Opponent family used for the primary series.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OpponentKind {
    /// Three `bot-simple` policies (spec Gate 1).
    Simple,
    /// Three `bot-mid` policies (spec Gate 2).
    Mid,
}

impl OpponentKind {
    /// Stable lowercase name used in reports and diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Simple => "simple",
            Self::Mid => "mid",
        }
    }
}

impl fmt::Display for OpponentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Label stored in a series summary so calibration runs are self-describing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PolicyLabel {
    /// The model-backed `bot-ml1` policy (or its configured fallback).
    Ml1,
    /// The simple baseline policy.
    Simple,
    /// The mid baseline policy.
    Mid,
}

impl PolicyLabel {
    /// Stable lowercase name used in reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ml1 => "ml1",
            Self::Simple => "simple",
            Self::Mid => "mid",
        }
    }
}

/// Deterministic game settings shared by the primary and calibration series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BenchSettings {
    /// Games per series. Game `i` uses `seed.wrapping_add(i as u64)`.
    pub games: u32,
    /// Winning cumulative score configured on every game.
    pub target_score: u32,
    /// Base seed for the whole run.
    pub seed: u64,
    /// Abort a game after this many submitted actions.
    pub max_steps_per_game: u64,
    /// Abort a game after this many start barriers.
    pub max_rounds_per_game: u32,
    /// Abort a game after this many polls without any submitted action.
    pub max_idle_polls: u32,
}

impl BenchSettings {
    /// Default action cap. Generous enough for an untrained policy to finish.
    pub const DEFAULT_MAX_STEPS_PER_GAME: u64 = 100_000;
    /// Default round cap.
    pub const DEFAULT_MAX_ROUNDS_PER_GAME: u32 = 1_000;
    /// Default idle-poll cap (each poll waits 5 ms).
    pub const DEFAULT_MAX_IDLE_POLLS: u32 = 2_000;

    /// Build settings with the default stall caps.
    #[must_use]
    pub const fn new(games: u32, target_score: u32, seed: u64) -> Self {
        Self {
            games,
            target_score,
            seed,
            max_steps_per_game: Self::DEFAULT_MAX_STEPS_PER_GAME,
            max_rounds_per_game: Self::DEFAULT_MAX_ROUNDS_PER_GAME,
            max_idle_polls: Self::DEFAULT_MAX_IDLE_POLLS,
        }
    }

    /// Override the stall caps, for experiments with unusually long games.
    #[must_use]
    pub fn with_limits(
        mut self,
        max_steps_per_game: u64,
        max_rounds_per_game: u32,
        max_idle_polls: u32,
    ) -> Self {
        self.max_steps_per_game = max_steps_per_game;
        self.max_rounds_per_game = max_rounds_per_game;
        self.max_idle_polls = max_idle_polls;
        self
    }
}

/// Errors surfaced by the benchmark harness.
#[derive(Debug, Error)]
pub enum BenchError {
    /// The caller supplied settings that cannot produce a benchmark.
    #[error("invalid benchmark settings: {0}")]
    InvalidSettings(String),
    /// The simulator rejected the game configuration.
    #[error("failed to configure game: {0}")]
    Config(#[from] ConfigError),
    /// Joining the four in-process seats failed.
    #[error("failed to join in-process game: {0}")]
    Join(#[from] JoinError),
    /// A game hit one of the configured progress caps.
    #[error(
        "game {game_index} (seed {seed}) stalled after {steps} steps, {rounds} rounds and {polls} idle polls: {reason}"
    )]
    Stalled {
        /// Zero-based game index in the series.
        game_index: u32,
        /// Resolved seed for this game.
        seed: u64,
        /// Submitted actions before the abort.
        steps: u64,
        /// Start barriers after the initial one.
        rounds: u32,
        /// Consecutive polls without progress.
        polls: u32,
        /// Which cap or condition fired.
        reason: &'static str,
    },
    /// A start barrier failed or timed out.
    #[error("start barrier failed in game {game_index}: {detail}")]
    Start {
        /// Zero-based game index in the series.
        game_index: u32,
        /// Underlying start error.
        detail: String,
    },
    /// The public view was missing data the harness requires.
    #[error("broken benchmark invariant: {0}")]
    Invariant(String),
    /// Report writing failed.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Report serialization failed.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// One completed game, reduced to deterministic aggregates.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GameOutcome {
    /// Zero-based game index in the series.
    pub index: u32,
    /// Resolved seed for this game.
    pub seed: u64,
    /// Round number when the game finished.
    pub rounds: u32,
    /// Submitted actions before the game finished.
    pub steps: u64,
    /// Action submissions rejected by the simulator before the game finished.
    pub rejected_actions: u32,
    /// Cumulative score of the focus policy.
    pub focus_cumulative_score: i32,
    /// Final-round score of the focus policy.
    pub focus_round_score: i32,
    /// Cumulative scores of the three opponents, in seat order.
    pub opponent_cumulative_scores: Vec<i32>,
    /// Final-round scores of the three opponents, in seat order.
    pub opponent_round_scores: Vec<i32>,
    /// Whether the focus policy was the only qualified winner.
    pub sole_win: bool,
    /// Whether the focus policy was one of several qualified winners.
    pub tie: bool,
}

/// Aggregate results for one four-player series.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SeriesSummary {
    /// Policy seated at seat 0.
    pub focus: PolicyLabel,
    /// Policy seated in seats 1–3.
    pub opponents: OpponentKind,
    /// Games played in this series.
    pub games: u32,
    /// Games where the focus policy was the sole winner.
    pub sole_wins: u32,
    /// Games where the focus policy shared the win.
    pub ties: u32,
    /// `sole_wins / games`; ties do not count as wins.
    pub win_rate: f64,
    /// Mean focus cumulative score at game end.
    pub avg_cumulative_score: f64,
    /// Mean focus score in the final round of each game.
    pub avg_round_score: f64,
    /// Mean cumulative score across all opponent seats and games.
    pub avg_opponent_cumulative_score: f64,
    /// Mean cumulative score per opponent seat (seats 1, 2, 3).
    pub per_opponent_cumulative_score: Vec<f64>,
    /// Mean final-round score per opponent seat (seats 1, 2, 3).
    pub per_opponent_round_score: Vec<f64>,
    /// Per-game outcomes, in game order.
    pub outcomes: Vec<GameOutcome>,
}

impl SeriesSummary {
    /// Reduce per-game outcomes to a series summary. Pure and testable.
    #[must_use]
    pub fn from_outcomes(
        focus: PolicyLabel,
        opponents: OpponentKind,
        outcomes: Vec<GameOutcome>,
    ) -> Self {
        let games = outcomes.len() as u32;
        let sole_wins = outcomes.iter().filter(|outcome| outcome.sole_win).count() as u32;
        let ties = outcomes.iter().filter(|outcome| outcome.tie).count() as u32;
        let denominator = f64::from(games);

        let focus_total: i64 = outcomes
            .iter()
            .map(|outcome| i64::from(outcome.focus_cumulative_score))
            .sum();
        let focus_round_total: i64 = outcomes
            .iter()
            .map(|outcome| i64::from(outcome.focus_round_score))
            .sum();
        let opponent_total: i64 = outcomes
            .iter()
            .flat_map(|outcome| {
                outcome
                    .opponent_cumulative_scores
                    .iter()
                    .copied()
                    .map(i64::from)
            })
            .sum();

        let mut per_opponent = [0i64; 3];
        let mut per_opponent_round = [0i64; 3];
        for outcome in &outcomes {
            for (index, &score) in outcome.opponent_cumulative_scores.iter().enumerate() {
                if let Some(total) = per_opponent.get_mut(index) {
                    *total += i64::from(score);
                }
            }
            for (index, &score) in outcome.opponent_round_scores.iter().enumerate() {
                if let Some(total) = per_opponent_round.get_mut(index) {
                    *total += i64::from(score);
                }
            }
        }

        Self {
            focus,
            opponents,
            games,
            sole_wins,
            ties,
            win_rate: if games == 0 {
                0.0
            } else {
                f64::from(sole_wins) / denominator
            },
            avg_cumulative_score: mean(focus_total, games),
            avg_round_score: mean(focus_round_total, games),
            avg_opponent_cumulative_score: if games == 0 {
                0.0
            } else {
                opponent_total as f64 / (denominator * 3.0)
            },
            per_opponent_cumulative_score: per_opponent
                .iter()
                .map(|&total| mean(total, games))
                .collect(),
            per_opponent_round_score: per_opponent_round
                .iter()
                .map(|&total| mean(total, games))
                .collect(),
            outcomes,
        }
    }
}

fn mean(total: i64, count: u32) -> f64 {
    if count == 0 {
        0.0
    } else {
        total as f64 / f64::from(count)
    }
}

/// A spec win gate, expressed over a series result.
///
/// The win condition is a **rate**, not an absolute win count: evaluating an
/// absolute count would let 50/200 wins pass gate 1 (25%) or 51/400 pass gate 2
/// (~12.75%). The minimum game count is still checked independently.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GateSpec {
    /// Short name used in the report (`gate1` or `gate2`).
    pub name: &'static str,
    /// Opponent family the gate applies to.
    pub opponent: OpponentKind,
    /// Minimum number of seeded games required by the spec.
    pub required_games: u32,
    /// Minimum sole-win rate (0.50 for gate 1, 0.25 for gate 2).
    pub min_win_rate: f64,
    /// Whether `min_win_rate` is inclusive (`>=`) or strict (`>`).
    pub win_rate_inclusive: bool,
}

/// Gate 1: at least 50% sole wins over at least 100 seeded games versus `simple`.
pub const GATE_SIMPLE: GateSpec = GateSpec {
    name: "gate1",
    opponent: OpponentKind::Simple,
    required_games: 100,
    min_win_rate: 0.50,
    win_rate_inclusive: true,
};

/// Gate 2: strictly more than 25% sole wins over at least 200 games versus `mid`.
pub const GATE_MID: GateSpec = GateSpec {
    name: "gate2",
    opponent: OpponentKind::Mid,
    required_games: 200,
    min_win_rate: 0.25,
    win_rate_inclusive: false,
};

/// Returns the spec gate requested by an opponent family.
#[must_use]
pub const fn gate_for(opponent: OpponentKind) -> GateSpec {
    match opponent {
        OpponentKind::Simple => GATE_SIMPLE,
        OpponentKind::Mid => GATE_MID,
    }
}

/// The evaluated form of a [`GateSpec`], written verbatim to the report.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GateEvaluation {
    /// Gate name (`gate1` or `gate2`).
    pub name: &'static str,
    /// Opponent family the gate applies to.
    pub opponent: OpponentKind,
    /// Spec game count.
    pub required_games: u32,
    /// Spec sole-win rate threshold.
    pub required_win_rate: f64,
    /// Whether the rate threshold is inclusive (`>=`) or strict (`>`).
    pub win_rate_inclusive: bool,
    /// Games actually played.
    pub games: u32,
    /// Sole wins actually achieved.
    pub sole_wins: u32,
    /// Observed sole-win rate.
    pub win_rate: f64,
    /// Observed focus average cumulative score.
    pub avg_ml_score: f64,
    /// Observed opponent average cumulative score.
    pub avg_opponent_score: f64,
    /// Whether the game-count part of the gate passed.
    pub games_met: bool,
    /// Whether the win-rate part of the gate passed.
    pub wins_met: bool,
    /// Whether the focus score strictly exceeded the opponent average.
    pub score_advantage: bool,
    /// Overall gate result.
    pub passed: bool,
}

/// Evaluate a spec gate over a series summary. This function is pure: no game
/// state, clock, or I/O is involved, so boundary behavior is unit-testable.
#[must_use]
pub fn evaluate_gate(series: &SeriesSummary, spec: GateSpec) -> GateEvaluation {
    debug_assert_eq!(
        series.opponents, spec.opponent,
        "gate opponent must match the series opponent"
    );
    let games_met = series.games >= spec.required_games;
    let wins_met = if spec.win_rate_inclusive {
        series.win_rate >= spec.min_win_rate
    } else {
        series.win_rate > spec.min_win_rate
    };
    let score_advantage = series.avg_cumulative_score > series.avg_opponent_cumulative_score;
    GateEvaluation {
        name: spec.name,
        opponent: spec.opponent,
        required_games: spec.required_games,
        required_win_rate: spec.min_win_rate,
        win_rate_inclusive: spec.win_rate_inclusive,
        games: series.games,
        sole_wins: series.sole_wins,
        win_rate: series.win_rate,
        avg_ml_score: series.avg_cumulative_score,
        avg_opponent_score: series.avg_opponent_cumulative_score,
        games_met,
        wins_met,
        score_advantage,
        passed: games_met && wins_met && score_advantage,
    }
}

/// Everything written to `bench.json`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BenchmarkReport {
    /// Report format version.
    pub schema_version: u32,
    /// Opponent family requested for the primary series.
    pub opponent: OpponentKind,
    /// Games per series.
    pub games: u32,
    /// Target score used for every game.
    pub target_score: u32,
    /// Base seed used for every game series.
    pub seed: u64,
    /// Action cap used for stall detection.
    pub max_steps_per_game: u64,
    /// Round cap used for stall detection.
    pub max_rounds_per_game: u32,
    /// Idle-poll cap used for stall detection.
    pub max_idle_polls: u32,
    /// Whether a policy artifact was loaded (false means fallback-only).
    pub model_loaded: bool,
    /// Primary series: ML policy in seat 0, baseline in seats 1–3.
    pub primary: SeriesSummary,
    /// Calibration series: four `mid` policies, same seed/count/target.
    pub calibration: SeriesSummary,
    /// The spec gate requested by `opponent`.
    pub gate: GateEvaluation,
    /// `gate.passed`, cached for convenient status checks.
    pub gate_passed: bool,
    /// Set by the CLI when `--allow-fail` suppresses a failing gate.
    pub gate_overridden: bool,
}

/// Finalizes the short Markdown summary rendered next to the JSON report.
#[must_use]
pub fn render_markdown(report: &BenchmarkReport) -> String {
    let mut out = String::new();
    out.push_str("# bot-ml1 benchmark\n\n");
    out.push_str(&format!(
        "- Opponent: `{}`; games: {}; target: {}; seed: {}; model loaded: {}\n",
        report.opponent, report.games, report.target_score, report.seed, report.model_loaded
    ));
    out.push_str("\n| Series | Focus | Sole wins | Ties | Win rate | Avg score | Opponent avg |\n");
    out.push_str("| --- | --- | ---: | ---: | ---: | ---: | ---: |\n");
    for (name, series) in [
        ("primary", &report.primary),
        ("calibration", &report.calibration),
    ] {
        out.push_str(&format!(
            "| {name} | {} | {} | {} | {:.3} | {:.3} | {:.3} |\n",
            series.focus.as_str(),
            series.sole_wins,
            series.ties,
            series.win_rate,
            series.avg_cumulative_score,
            series.avg_opponent_cumulative_score
        ));
    }
    let gate = &report.gate;
    let comparator = if gate.win_rate_inclusive { ">=" } else { ">" };
    out.push_str(&format!(
        "\n{}: {} (sole wins {}/{}, rate {:.3} {} {:.3} over >= {} games; avg score {:.3} vs {:.3})\n",
        gate.name,
        if gate.passed { "PASS" } else { "FAIL" },
        gate.sole_wins,
        gate.games,
        gate.win_rate,
        comparator,
        gate.required_win_rate,
        gate.required_games,
        gate.avg_ml_score,
        gate.avg_opponent_score
    ));
    if report.gate_overridden {
        out.push_str("Gate failure overridden with `--allow-fail`.\n");
    }
    out
}

/// Writes `bench.json` and `bench.md` into `out_dir`, creating it if needed.
///
/// Returns the JSON path followed by the Markdown path.
///
/// # Errors
///
/// Returns [`BenchError::Io`] when the directory or files cannot be written, or
/// [`BenchError::Json`] if serialization fails.
pub fn write_report(
    out_dir: &Path,
    report: &BenchmarkReport,
) -> Result<(PathBuf, PathBuf), BenchError> {
    fs::create_dir_all(out_dir)?;
    let json_path = out_dir.join("bench.json");
    let md_path = out_dir.join("bench.md");
    fs::write(&json_path, serde_json::to_string_pretty(report)?)?;
    fs::write(&md_path, render_markdown(report))?;
    Ok((json_path, md_path))
}

/// Runs the primary and calibration series and evaluates the requested gate.
///
/// # Errors
///
/// Returns an error for invalid settings, an in-process game failure, or a
/// game that exceeds one of the configured stall caps.
pub async fn run_benchmark(
    focus_policy: &mut dyn Policy,
    opponent: OpponentKind,
    settings: BenchSettings,
    model_loaded: bool,
) -> Result<BenchmarkReport, BenchError> {
    if settings.games == 0 {
        return Err(BenchError::InvalidSettings(
            "games must be greater than zero".to_owned(),
        ));
    }

    let primary = run_series(focus_policy, PolicyLabel::Ml1, opponent, settings).await?;
    let mut calibration_focus = MidPolicy;
    let calibration = run_series(
        &mut calibration_focus,
        PolicyLabel::Mid,
        OpponentKind::Mid,
        settings,
    )
    .await?;
    let gate = evaluate_gate(&primary, gate_for(opponent));
    let gate_passed = gate.passed;

    Ok(BenchmarkReport {
        schema_version: 1,
        opponent,
        games: settings.games,
        target_score: settings.target_score,
        seed: settings.seed,
        max_steps_per_game: settings.max_steps_per_game,
        max_rounds_per_game: settings.max_rounds_per_game,
        max_idle_polls: settings.max_idle_polls,
        model_loaded,
        primary,
        calibration,
        gate,
        gate_passed,
        gate_overridden: false,
    })
}

/// Runs `settings.games` complete games for one four-player series.
///
/// # Errors
///
/// Propagates any [`BenchError`] from an individual game.
pub async fn run_series(
    focus_policy: &mut dyn Policy,
    focus: PolicyLabel,
    opponent: OpponentKind,
    settings: BenchSettings,
) -> Result<SeriesSummary, BenchError> {
    let mut outcomes = Vec::with_capacity(settings.games as usize);
    for game_index in 0..settings.games {
        outcomes.push(run_game(game_index, settings, focus_policy, opponent).await?);
    }
    Ok(SeriesSummary::from_outcomes(focus, opponent, outcomes))
}

const PLAYERS: u8 = 4;
/// A long grace period keeps background stall rotation from making results
/// timing-dependent. Progress caps in [`BenchSettings`] abort truly stuck games.
const STALL_GRACE: Duration = Duration::from_secs(3_600);
const START_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_DELAY: Duration = Duration::from_millis(5);
/// Systematic action rejections would otherwise let a bogus "finished" game
/// enter the report. Transient rejections are counted but tolerated.
const MAX_REJECTED_ACTIONS_PER_GAME: u32 = 32;

enum SeatPolicy<'a> {
    Focus(&'a mut dyn Policy),
    Simple,
    Mid,
}

impl Policy for SeatPolicy<'_> {
    fn choose(&mut self, obs: &Observation) -> Option<GameAction> {
        match self {
            Self::Focus(policy) => policy.choose(obs),
            Self::Simple => policy::simple::choose(obs),
            Self::Mid => policy::mid::choose(obs),
        }
    }
}

struct Seat<'a> {
    player_id: Uuid,
    token: Uuid,
    policy: SeatPolicy<'a>,
}

async fn run_game(
    game_index: u32,
    settings: BenchSettings,
    focus_policy: &mut dyn Policy,
    opponent: OpponentKind,
) -> Result<GameOutcome, BenchError> {
    let seed = settings.seed.wrapping_add(u64::from(game_index));
    let config = GameConfig::new(PLAYERS, settings.target_score, Some(seed))?;
    let slot = Arc::new(GameSlot::new_with_stall_grace(config, STALL_GRACE));
    slot.set_self_ref(slot.clone());

    // Seat 0 is built outside the loop so the mutable focus borrow is moved
    // exactly once rather than reborrowed on every iteration.
    let outcome = slot.join("BOT1".to_owned())?;
    let mut seats = Vec::with_capacity(PLAYERS as usize);
    seats.push(Seat {
        player_id: outcome.player_id,
        token: outcome.token,
        policy: SeatPolicy::Focus(focus_policy),
    });
    for index in 1..PLAYERS {
        let outcome = slot.join(format!("BOT{}", index + 1))?;
        let policy = if opponent == OpponentKind::Simple {
            SeatPolicy::Simple
        } else {
            SeatPolicy::Mid
        };
        seats.push(Seat {
            player_id: outcome.player_id,
            token: outcome.token,
            policy,
        });
    }

    let focus_id = seats[0].player_id.to_string();
    let opponent_ids: Vec<String> = seats[1..]
        .iter()
        .map(|seat| seat.player_id.to_string())
        .collect();

    let mut view = start_round(&slot, &seats, game_index).await?;
    let mut steps = 0u64;
    let mut rejected = 0u32;
    let mut rounds = 0u32;
    let mut polls = 0u32;
    let mut action_seq = 0u64;
    let mut cursor = 0usize;

    loop {
        if view.phase == GamePhase::Finished {
            break;
        }
        check_caps(game_index, seed, settings, steps, rounds, polls)?;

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
            let candidates = policy::candidates(&player_id, &view, false);
            if candidates.is_empty() {
                continue;
            }
            let obs = Observation {
                you: player_id,
                view: (*view).clone(),
                candidates,
            };
            if let Some(action) = seats[index]
                .policy
                .choose(&obs)
                .or_else(|| policy::simple::choose(&obs))
            {
                chosen = Some((index, action));
                break;
            }
        }

        let Some((index, action)) = chosen else {
            tokio::time::sleep(POLL_DELAY).await;
            view = slot.view();
            polls += 1;
            continue;
        };

        action_seq += 1;
        let result = slot.apply_action(
            seats[index].player_id,
            format!("bench-{game_index}-{action_seq}"),
            action,
        );
        view = match result {
            Ok(outcome) => outcome.view,
            Err(error) => {
                record_rejection(&mut rejected, &error, game_index, seed, steps + 1)?;
                slot.view()
            }
        };
        steps += 1;
        polls = 0;
        cursor = (index + 1) % n;
    }

    let final_view = slot.view();
    let (focus_score, focus_round_score) = score_for(&final_view, &focus_id)?;
    let mut opponent_scores = Vec::with_capacity(opponent_ids.len());
    let mut opponent_round_scores = Vec::with_capacity(opponent_ids.len());
    for id in &opponent_ids {
        let (score, round_score) = score_for(&final_view, id)?;
        opponent_scores.push(score);
        opponent_round_scores.push(round_score);
    }
    let winners = &final_view.winners;
    let sole_win = winners.len() == 1 && winners[0] == focus_id;
    let tie = winners.len() > 1 && winners.iter().any(|winner| winner == &focus_id);

    Ok(GameOutcome {
        index: game_index,
        seed,
        rounds: final_view.round,
        steps,
        rejected_actions: rejected,
        focus_cumulative_score: focus_score,
        focus_round_score,
        opponent_cumulative_scores: opponent_scores,
        opponent_round_scores,
        sole_win,
        tie,
    })
}

/// Accumulates a rejected action submission and aborts once rejections become
/// systematic. Returns the enriched error so the caller can stop the game.
fn record_rejection(
    rejected: &mut u32,
    error: &ActionError,
    game_index: u32,
    seed: u64,
    steps: u64,
) -> Result<(), BenchError> {
    *rejected += 1;
    if *rejected >= MAX_REJECTED_ACTIONS_PER_GAME {
        return Err(BenchError::Invariant(format!(
            "game {game_index} (seed {seed}) had {rejected} rejected action submissions in {steps} steps; last error: {error}"
        )));
    }
    Ok(())
}

fn check_caps(
    game_index: u32,
    seed: u64,
    settings: BenchSettings,
    steps: u64,
    rounds: u32,
    polls: u32,
) -> Result<(), BenchError> {
    let reason = if steps >= settings.max_steps_per_game {
        Some("step cap reached (policies may be cycling)")
    } else if rounds >= settings.max_rounds_per_game {
        Some("round cap reached (game did not reach the target score)")
    } else if polls >= settings.max_idle_polls {
        Some("no policy submitted an action (game may be stuck)")
    } else {
        None
    };
    match reason {
        Some(reason) => Err(BenchError::Stalled {
            game_index,
            seed,
            steps,
            rounds,
            polls,
            reason,
        }),
        None => Ok(()),
    }
}

fn score_for(view: &PublicGameView, player_id: &str) -> Result<(i32, i32), BenchError> {
    let score = view
        .scores
        .iter()
        .find(|score| score.player_id == player_id)
        .ok_or_else(|| BenchError::Invariant(format!("missing public score for {player_id}")))?;
    Ok((score.score, score.round_score))
}

async fn start_round(
    slot: &Arc<GameSlot>,
    seats: &[Seat<'_>],
    game_index: u32,
) -> Result<Arc<PublicGameView>, BenchError> {
    let mut view = slot.view();
    let mut tasks = tokio::task::JoinSet::new();
    for seat in seats {
        let slot = slot.clone();
        let token = seat.token;
        tasks.spawn(async move { slot.start(token, START_TIMEOUT).await });
    }
    while let Some(result) = tasks.join_next().await {
        match result {
            Ok(Ok(outcome)) => view = outcome.view,
            Ok(Err(StartError::AlreadyStarted | StartError::Finished)) => view = slot.view(),
            Ok(Err(error)) => {
                return Err(BenchError::Start {
                    game_index,
                    detail: error.to_string(),
                })
            }
            Err(error) => return Err(BenchError::Invariant(format!("start task failed: {error}"))),
        }
    }
    Ok(view)
}

// ---------------------------------------------------------------------------
// Ticket 14: supervised vs RL checkpoint comparison.
//
// This is additive: `run_benchmark`, `evaluate_gate`, `write_report`, and the
// `bench` binary are unchanged, so gate semantics and runner output stay as in
// ticket 13. Comparison runs the same harness twice and evaluates the same
// gates; the only new logic is a pure delta/verdict over the two reports.
// ---------------------------------------------------------------------------

/// One checkpoint in a comparison, with the gate it was scored against.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CheckpointEntry {
    /// `supervised` or `rl`.
    pub label: String,
    /// Artifact directory, if a model was loaded (`None` means fallback-only).
    pub model_dir: Option<PathBuf>,
    /// The existing spec gate evaluation, unchanged.
    pub gate: GateEvaluation,
    /// The primary series the gate was evaluated over.
    pub primary: SeriesSummary,
}

/// Pure difference between two gate evaluations.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GateDelta {
    /// Gate name (`gate1` or `gate2`).
    pub gate: &'static str,
    /// Games in the compared series.
    pub games: u32,
    /// Whether the supervised checkpoint passed.
    pub supervised_passed: bool,
    /// Whether the RL checkpoint passed.
    pub rl_passed: bool,
    /// Supervised sole-win rate.
    pub supervised_win_rate: f64,
    /// RL sole-win rate.
    pub rl_win_rate: f64,
    /// `rl_win_rate - supervised_win_rate`.
    pub win_rate_delta: f64,
    /// Supervised average cumulative score.
    pub supervised_avg_score: f64,
    /// RL average cumulative score.
    pub rl_avg_score: f64,
    /// `rl_avg_score - supervised_avg_score`.
    pub avg_score_delta: f64,
}

/// Manual-promotion decision derived from both gates. Promotion is never
/// performed by this crate — the verdict is advisory only.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PromotionVerdict {
    /// Gate 1 was not regressed: RL still passes and neither its rate nor its
    /// score is below the supervised checkpoint.
    pub gate1_no_regression: bool,
    /// Gate 2 improved: RL passes the gate and has a strictly higher sole-win
    /// rate and score than the supervised checkpoint.
    pub gate2_improved: bool,
    /// Whether a human may consider promoting the RL artifact.
    pub promote: bool,
    /// Actionable explanation of the decision.
    pub reason: String,
}

/// Both checkpoints scored against one gate.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GatePair {
    /// Supervised checkpoint entry.
    pub supervised: CheckpointEntry,
    /// Self-play fine-tuned checkpoint entry.
    pub rl: CheckpointEntry,
    /// Difference between the two evaluations.
    pub delta: GateDelta,
}

/// Full comparison report written by `bench-compare`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ComparisonReport {
    /// Report format version.
    pub schema_version: u32,
    /// Games used for gate 1 (versus `simple`).
    pub games_simple: u32,
    /// Games used for gate 2 (versus `mid`).
    pub games_mid: u32,
    /// Target score used for every game.
    pub target_score: u32,
    /// Base seed used for every series.
    pub seed: u64,
    /// Gate 1 (simple) pair.
    pub gate1: GatePair,
    /// Gate 2 (mid) pair.
    pub gate2: GatePair,
    /// Advisory promotion verdict.
    pub verdict: PromotionVerdict,
}

/// Compare two gate evaluations. Pure: no game state, clock, or I/O.
#[must_use]
pub fn compare_gates(supervised: &GateEvaluation, rl: &GateEvaluation) -> GateDelta {
    debug_assert_eq!(supervised.name, rl.name, "comparing different gates");
    GateDelta {
        gate: supervised.name,
        games: rl.games,
        supervised_passed: supervised.passed,
        rl_passed: rl.passed,
        supervised_win_rate: supervised.win_rate,
        rl_win_rate: rl.win_rate,
        win_rate_delta: rl.win_rate - supervised.win_rate,
        supervised_avg_score: supervised.avg_ml_score,
        rl_avg_score: rl.avg_ml_score,
        avg_score_delta: rl.avg_ml_score - supervised.avg_ml_score,
    }
}

/// Derive the advisory promotion decision. Pure and testable.
#[must_use]
pub fn promotion_verdict(gate1: &GateDelta, gate2: &GateDelta) -> PromotionVerdict {
    let gate1_no_regression = gate1.rl_passed
        && gate1.rl_win_rate >= gate1.supervised_win_rate
        && gate1.rl_avg_score >= gate1.supervised_avg_score;
    // An improving delta is not enough: the RL checkpoint must actually pass
    // gate 2 (including its >=200-game minimum) before promotion is eligible.
    let gate2_improved = gate2.rl_passed
        && gate2.rl_win_rate > gate2.supervised_win_rate
        && gate2.rl_avg_score > gate2.supervised_avg_score;
    let reason = if !gate1_no_regression {
        "gate 1 regressed or failed; keep the supervised artifact".to_owned()
    } else if !gate2_improved {
        "gate 2 did not pass or did not strictly improve win rate and score; keep the supervised artifact"
            .to_owned()
    } else {
        "gate 1 held and gate 2 improved; RL artifact is eligible for manual promotion".to_owned()
    };
    PromotionVerdict {
        gate1_no_regression,
        gate2_improved,
        promote: gate1_no_regression && gate2_improved,
        reason,
    }
}

/// Short Markdown summary of a comparison report.
#[must_use]
pub fn render_comparison_markdown(report: &ComparisonReport) -> String {
    let mut out = String::new();
    out.push_str("# supervised vs RL benchmark comparison\n\n");
    out.push_str(&format!(
        "- Target: {}; seed: {}; games: {} (gate1) / {} (gate2)\n\n",
        report.target_score, report.seed, report.games_simple, report.games_mid
    ));
    out.push_str("| Gate | Checkpoint | Pass | Sole wins | Win rate | Avg score |\n");
    out.push_str("| --- | --- | --- | ---: | ---: | ---: |\n");
    for (name, pair) in [("gate1", &report.gate1), ("gate2", &report.gate2)] {
        for (label, entry) in [("supervised", &pair.supervised), ("rl", &pair.rl)] {
            let gate = &entry.gate;
            out.push_str(&format!(
                "| {name} | {label} | {} | {}/{} | {:.3} | {:.3} |\n",
                if gate.passed { "yes" } else { "no" },
                gate.sole_wins,
                gate.games,
                gate.win_rate,
                gate.avg_ml_score
            ));
        }
    }
    out.push_str(&format!(
        "\ngate1 delta: win rate {:.3}, avg score {:.3}; gate2 delta: win rate {:.3}, avg score {:.3}\n",
        report.gate1.delta.win_rate_delta,
        report.gate1.delta.avg_score_delta,
        report.gate2.delta.win_rate_delta,
        report.gate2.delta.avg_score_delta
    ));
    out.push_str(&format!(
        "Promotion (advisory, never automatic): {} — {}\n",
        if report.verdict.promote {
            "ELIGIBLE"
        } else {
            "NO"
        },
        report.verdict.reason
    ));
    out
}

/// Write `comparison.json` and `comparison.md` into `out_dir`.
pub fn write_comparison_report(
    out_dir: &Path,
    report: &ComparisonReport,
) -> Result<(PathBuf, PathBuf), BenchError> {
    fs::create_dir_all(out_dir)?;
    let json_path = out_dir.join("comparison.json");
    let md_path = out_dir.join("comparison.md");
    fs::write(&json_path, serde_json::to_string_pretty(report)?)?;
    fs::write(&md_path, render_comparison_markdown(report))?;
    Ok((json_path, md_path))
}

fn policy_for(dir: Option<&Path>, fallback: FallbackMode) -> Result<Ml1Policy, BenchError> {
    let policy = match dir {
        Some(path) => Ml1Policy::new(Some(path.to_path_buf()), fallback)
            .map_err(|error| BenchError::Invariant(error.to_string()))?,
        None => Ml1Policy::fallback_only(fallback),
    };
    Ok(policy)
}

/// Run both spec gates for two checkpoints with identical settings.
///
/// `None` for a directory runs that side fallback-only; this keeps the helper
/// usable in small tests without an artifact. The existing [`run_benchmark`]
/// path and gate evaluations are reused unchanged.
pub async fn run_checkpoint_comparison(
    supervised_dir: Option<&Path>,
    rl_dir: Option<&Path>,
    simple_settings: BenchSettings,
    mid_settings: BenchSettings,
    fallback: FallbackMode,
) -> Result<ComparisonReport, BenchError> {
    let run = async |opponent: OpponentKind, settings: BenchSettings| {
        let mut supervised = policy_for(supervised_dir, fallback)?;
        let sup_report = run_benchmark(
            &mut supervised,
            opponent,
            settings,
            supervised_dir.is_some(),
        )
        .await?;
        let mut rl = policy_for(rl_dir, fallback)?;
        let rl_report = run_benchmark(&mut rl, opponent, settings, rl_dir.is_some()).await?;
        Ok::<(BenchmarkReport, BenchmarkReport), BenchError>((sup_report, rl_report))
    };
    let (sup1, rl1) = run(OpponentKind::Simple, simple_settings).await?;
    let (sup2, rl2) = run(OpponentKind::Mid, mid_settings).await?;

    let entry = |label: &str, dir: Option<&Path>, report: BenchmarkReport| CheckpointEntry {
        label: label.to_owned(),
        model_dir: dir.map(Path::to_path_buf),
        gate: report.gate,
        primary: report.primary,
    };
    let delta1 = compare_gates(&sup1.gate, &rl1.gate);
    let delta2 = compare_gates(&sup2.gate, &rl2.gate);
    Ok(ComparisonReport {
        schema_version: 1,
        games_simple: simple_settings.games,
        games_mid: mid_settings.games,
        target_score: simple_settings.target_score,
        seed: simple_settings.seed,
        gate1: GatePair {
            supervised: entry("supervised", supervised_dir, sup1),
            rl: entry("rl", rl_dir, rl1),
            delta: delta1.clone(),
        },
        gate2: GatePair {
            supervised: entry("supervised", supervised_dir, sup2),
            rl: entry("rl", rl_dir, rl2),
            delta: delta2.clone(),
        },
        verdict: promotion_verdict(&delta1, &delta2),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dutch_blitz_ml::{Sample, StateEncoder};
    use dutch_blitz_protocol::{CardColor, DeckDesign, PlayerView, PublicCard};

    fn series(
        opponents: OpponentKind,
        games: u32,
        sole_wins: u32,
        focus_score: f64,
        opponent_score: f64,
    ) -> SeriesSummary {
        SeriesSummary {
            focus: PolicyLabel::Ml1,
            opponents,
            games,
            sole_wins,
            ties: 0,
            win_rate: if games == 0 {
                0.0
            } else {
                f64::from(sole_wins) / f64::from(games)
            },
            avg_cumulative_score: focus_score,
            avg_round_score: 0.0,
            avg_opponent_cumulative_score: opponent_score,
            per_opponent_cumulative_score: vec![opponent_score; 3],
            per_opponent_round_score: vec![0.0; 3],
            outcomes: Vec::new(),
        }
    }

    #[test]
    fn gate_for_maps_opponent_to_spec() {
        assert_eq!(gate_for(OpponentKind::Simple), GATE_SIMPLE);
        assert_eq!(gate_for(OpponentKind::Mid), GATE_MID);
    }

    #[test]
    fn gate_one_boundaries() {
        let at_threshold = evaluate_gate(
            &series(OpponentKind::Simple, 100, 50, 10.0, 9.0),
            GATE_SIMPLE,
        );
        assert!(at_threshold.passed, "gate 1 uses a >= 50% win rate");
        assert!(at_threshold.games_met && at_threshold.wins_met && at_threshold.score_advantage);

        let one_win_short = evaluate_gate(
            &series(OpponentKind::Simple, 100, 49, 10.0, 9.0),
            GATE_SIMPLE,
        );
        assert!(!one_win_short.passed);
        assert!(!one_win_short.wins_met);

        let no_score_edge = evaluate_gate(
            &series(OpponentKind::Simple, 100, 50, 9.0, 9.0),
            GATE_SIMPLE,
        );
        assert!(!no_score_edge.passed, "score advantage is strict");
        assert!(!no_score_edge.score_advantage);

        let too_few = evaluate_gate(
            &series(OpponentKind::Simple, 99, 50, 10.0, 9.0),
            GATE_SIMPLE,
        );
        assert!(!too_few.passed);
        assert!(!too_few.games_met);
    }

    #[test]
    fn gate_two_boundaries() {
        let at_threshold = evaluate_gate(&series(OpponentKind::Mid, 200, 51, 10.0, 9.0), GATE_MID);
        assert!(at_threshold.passed, "gate 2 uses > 25% of 200 games");

        let at_quarter = evaluate_gate(&series(OpponentKind::Mid, 200, 50, 10.0, 9.0), GATE_MID);
        assert!(
            !at_quarter.passed,
            "50 wins is exactly 25%, which is not enough"
        );

        let short = evaluate_gate(&series(OpponentKind::Mid, 199, 51, 10.0, 9.0), GATE_MID);
        assert!(!short.passed, "gate 2 needs 200 games");
    }

    #[test]
    fn gate_rate_rejects_extra_games_with_insufficient_rate() {
        // Absolute win counts would pass both of these; the rate must not.
        let simple = evaluate_gate(
            &series(OpponentKind::Simple, 200, 50, 10.0, 9.0),
            GATE_SIMPLE,
        );
        assert!(simple.games_met);
        assert_eq!(simple.win_rate, 0.25);
        assert!(!simple.wins_met, "50/200 is 25%, below gate 1's 50% rate");
        assert!(!simple.passed);

        let mid = evaluate_gate(&series(OpponentKind::Mid, 400, 51, 10.0, 9.0), GATE_MID);
        assert!(mid.games_met);
        assert!(!mid.wins_met, "51/400 is ~12.75%, below gate 2's >25%");
        assert!(!mid.passed);
    }

    #[test]
    fn gate_rate_accepts_extra_games_above_threshold() {
        let simple = evaluate_gate(
            &series(OpponentKind::Simple, 200, 101, 10.0, 9.0),
            GATE_SIMPLE,
        );
        assert!(simple.games_met && simple.wins_met && simple.passed);

        let mid = evaluate_gate(&series(OpponentKind::Mid, 400, 101, 10.0, 9.0), GATE_MID);
        assert!(mid.games_met && mid.wins_met && mid.passed);
    }

    #[test]
    #[should_panic(expected = "gate opponent must match")]
    fn evaluate_gate_rejects_a_mismatched_series() {
        let mid_series = series(OpponentKind::Mid, 100, 50, 10.0, 9.0);
        let _ = evaluate_gate(&mid_series, GATE_SIMPLE);
    }

    #[test]
    fn repeated_action_rejections_fail_the_game() {
        use dutch_blitz_server::ActionError;

        let mut rejected = 0;
        let error = ActionError::InvalidRequest;
        for step in 1..MAX_REJECTED_ACTIONS_PER_GAME {
            assert!(record_rejection(&mut rejected, &error, 0, 7, u64::from(step)).is_ok());
        }
        let failure = record_rejection(
            &mut rejected,
            &error,
            0,
            7,
            u64::from(MAX_REJECTED_ACTIONS_PER_GAME),
        )
        .expect_err("rejection threshold must abort the game");
        assert!(matches!(failure, BenchError::Invariant(_)));
        assert!(failure.to_string().contains("rejected action submissions"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn same_seed_produces_identical_report() {
        let settings = BenchSettings::new(2, 5, 123);
        let first = {
            let mut focus = Ml1Policy::fallback_only(FallbackMode::Mid);
            run_benchmark(&mut focus, OpponentKind::Simple, settings, false)
                .await
                .expect("first benchmark")
        };
        let second = {
            let mut focus = Ml1Policy::fallback_only(FallbackMode::Mid);
            run_benchmark(&mut focus, OpponentKind::Simple, settings, false)
                .await
                .expect("second benchmark")
        };
        assert_eq!(
            serde_json::to_string(&first).expect("serialize first"),
            serde_json::to_string(&second).expect("serialize second")
        );
        assert_eq!(first.primary.games, 2);
        assert_eq!(first.calibration.games, 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn report_artifacts_have_expected_shape() {
        let settings = BenchSettings::new(1, 3, 7);
        let mut focus = Ml1Policy::fallback_only(FallbackMode::Mid);
        let mut report = run_benchmark(&mut focus, OpponentKind::Mid, settings, false)
            .await
            .expect("benchmark");

        assert_eq!(report.primary.focus, PolicyLabel::Ml1);
        assert_eq!(report.primary.opponents, OpponentKind::Mid);
        assert_eq!(report.calibration.focus, PolicyLabel::Mid);
        assert_eq!(report.calibration.opponents, OpponentKind::Mid);
        assert_eq!(report.calibration.games, report.primary.games);
        assert_eq!(report.calibration.per_opponent_cumulative_score.len(), 3);
        assert_eq!(report.calibration.outcomes.len(), 1);
        assert!((0.0..=1.0).contains(&report.calibration.win_rate));
        assert_eq!(report.gate.name, "gate2");

        report.gate_overridden = !report.gate_passed;
        let dir = tempfile::tempdir().expect("tempdir");
        let (json_path, md_path) = write_report(dir.path(), &report).expect("write report");
        let json = fs::read_to_string(json_path).expect("read json");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).expect("parse json"),
            serde_json::to_value(&report).expect("to value")
        );
        let markdown = fs::read_to_string(md_path).expect("read markdown");
        assert!(markdown.contains("gate2"));
        assert!(markdown.contains("Gate failure overridden"));
    }

    // Manual: cargo test -p dutch-blitz-bot bench::tests::harness_runs_100_games -- --ignored --nocapture
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "manual 100-game harness run; see ticket 13 comments"]
    async fn harness_runs_100_games() {
        let mut focus = Ml1Policy::fallback_only(FallbackMode::Mid);
        let report = run_benchmark(
            &mut focus,
            OpponentKind::Simple,
            BenchSettings::new(100, 75, 42),
            false,
        )
        .await
        .expect("100-game harness run");
        let gate = &report.gate;
        eprintln!("harness gate 1 (fallback-only, not a trained result): {gate:?}");
        assert_eq!(gate.games, 100);
        assert_eq!(gate.required_games, 100);
        assert_eq!(gate.required_win_rate, 0.50);
        assert_eq!(report.primary.outcomes.len(), 100);
        assert_eq!(
            gate.win_rate,
            f64::from(gate.sole_wins) / f64::from(gate.games)
        );
        assert_eq!(
            gate.passed,
            gate.games_met && gate.wins_met && gate.score_advantage
        );
        assert_eq!(report.gate_passed, gate.passed);
    }

    // Manual: cargo test -p dutch-blitz-bot bench::tests::harness_runs_200_games -- --ignored --nocapture
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "manual 200-game harness run; see ticket 13 comments"]
    async fn harness_runs_200_games() {
        let mut focus = Ml1Policy::fallback_only(FallbackMode::Mid);
        let report = run_benchmark(
            &mut focus,
            OpponentKind::Mid,
            BenchSettings::new(200, 75, 42),
            false,
        )
        .await
        .expect("200-game harness run");
        let gate = &report.gate;
        eprintln!("harness gate 2 (fallback-only, not a trained result): {gate:?}");
        assert_eq!(gate.games, 200);
        assert_eq!(gate.required_games, 200);
        assert_eq!(gate.required_win_rate, 0.25);
        assert!(!gate.win_rate_inclusive);
        assert_eq!(report.primary.outcomes.len(), 200);
        assert_eq!(
            gate.win_rate,
            f64::from(gate.sole_wins) / f64::from(gate.games)
        );
        assert_eq!(
            gate.passed,
            gate.games_met && gate.wins_met && gate.score_advantage
        );
        assert_eq!(report.gate_passed, gate.passed);
    }

    #[test]
    fn comparison_deltas_and_promotion_verdict_are_pure() {
        let sup1 = evaluate_gate(
            &series(OpponentKind::Simple, 100, 55, 10.0, 9.0),
            GATE_SIMPLE,
        );
        let rl1 = evaluate_gate(
            &series(OpponentKind::Simple, 100, 60, 11.0, 9.0),
            GATE_SIMPLE,
        );
        let sup2 = evaluate_gate(&series(OpponentKind::Mid, 200, 55, 10.0, 9.0), GATE_MID);
        let rl2 = evaluate_gate(&series(OpponentKind::Mid, 200, 70, 12.0, 9.0), GATE_MID);
        let delta1 = compare_gates(&sup1, &rl1);
        let delta2 = compare_gates(&sup2, &rl2);
        assert_eq!(delta1.gate, "gate1");
        assert!((delta1.win_rate_delta - 0.05).abs() < 1e-12);
        assert!((delta2.avg_score_delta - 2.0).abs() < 1e-12);
        let verdict = promotion_verdict(&delta1, &delta2);
        assert!(verdict.gate1_no_regression);
        assert!(verdict.gate2_improved);
        assert!(verdict.promote);

        // A flat gate 2 is not an improvement, and a regressed gate 1 blocks.
        let flat2 = compare_gates(&sup2, &sup2);
        assert!(!promotion_verdict(&delta1, &flat2).promote);
        let worse1 = compare_gates(&rl1, &sup1);
        assert!(!promotion_verdict(&worse1, &delta2).gate1_no_regression);

        // Improving deltas alone are not enough: gate 2 must actually pass,
        // including its >=200-game minimum.
        let improving_but_failing =
            evaluate_gate(&series(OpponentKind::Mid, 100, 30, 12.0, 9.0), GATE_MID);
        assert!(!improving_but_failing.passed);
        let delta_failing = compare_gates(&sup2, &improving_but_failing);
        assert!(delta_failing.win_rate_delta > 0.0);
        assert!(delta_failing.avg_score_delta > 0.0);
        let verdict_failing = promotion_verdict(&delta1, &delta_failing);
        assert!(!verdict_failing.gate2_improved);
        assert!(!verdict_failing.promote);
        assert!(verdict_failing.reason.contains("did not pass"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn small_checkpoint_comparison_writes_reports() {
        let settings = BenchSettings::new(2, 3, 7);
        let report = run_checkpoint_comparison(None, None, settings, settings, FallbackMode::Mid)
            .await
            .expect("small comparison");
        assert_eq!(report.gate1.supervised.label, "supervised");
        assert_eq!(report.gate1.rl.label, "rl");
        assert_eq!(report.gate2.supervised.primary.games, 2);
        assert_eq!(report.gate2.rl.primary.games, 2);
        assert_eq!(report.gate1.delta.gate, "gate1");
        assert_eq!(report.gate2.delta.gate, "gate2");
        assert!(
            !report.verdict.promote,
            "identical fallback policies cannot improve"
        );

        let markdown = render_comparison_markdown(&report);
        assert!(markdown.contains("supervised vs RL"));
        assert!(markdown.contains("advisory, never automatic"));
        let dir = tempfile::tempdir().expect("tempdir");
        let (json_path, md_path) = write_comparison_report(dir.path(), &report).expect("write");
        let json = fs::read_to_string(json_path).expect("read json");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).expect("parse json"),
            serde_json::to_value(&report).expect("to value")
        );
        assert_eq!(fs::read_to_string(md_path).expect("read md"), markdown);
    }

    fn tiny_view(seed: u64) -> PublicGameView {
        let mut view = PublicGameView::waiting("g", 75);
        view.phase = GamePhase::InProgress;
        view.round = (seed % 5) as u32 + 1;
        view.state_version = seed + 1;
        view.players = vec![PlayerView {
            player_id: "p0".to_owned(),
            name: "P0".to_owned(),
            seat: 0,
            deck_design: DeckDesign::Pump,
            post_piles: vec![vec![]; 3],
            blitz_count: 1,
            blitz_top: Some(PublicCard {
                id: "p0:red:1".to_owned(),
                owner: "p0".to_owned(),
                color: CardColor::Red,
                number: 1,
            }),
            wood_count: 0,
            wood_top: None,
            hand_count: 4,
        }];
        view
    }

    fn tiny_sample(index: usize) -> Sample {
        let view = tiny_view(index as u64);
        let encoded = StateEncoder::encode(&view);
        Sample {
            game_id: format!("game-{index}"),
            state_version: view.state_version,
            round: view.round,
            card_classes: encoded.card_classes,
            numeric: encoded.numeric,
            binary: encoded.binary,
        }
    }

    /// Build a tiny supervised artifact and one self-play update from it,
    /// mirroring `crates/ml/tests/selfplay.rs::supervised_artifact`.
    async fn real_checkpoints(tmp: &Path) -> (PathBuf, PathBuf) {
        use std::collections::BTreeMap;

        use dutch_blitz_ml::dataset::split::GameSplit;
        use dutch_blitz_ml::dataset::store::{write_jsonl, DatasetManifest, MANIFEST_FILENAME};
        use dutch_blitz_ml::train::policy::{train_policy, PolicyTrainConfig};
        use dutch_blitz_ml::train::{train_autoencoder, TrainingConfig};
        use dutch_blitz_ml::{RawCandidate, RawTransition, SelfPlayConfig, TeacherSelection};

        let dataset = tmp.join("dataset");
        let raw = tmp.join("raw");
        let base = tmp.join("base");
        let supervised = tmp.join("supervised");
        let rl = tmp.join("rl");
        fs::create_dir_all(&dataset).unwrap();
        fs::create_dir_all(&raw).unwrap();

        let samples: Vec<Sample> = (0..6).map(tiny_sample).collect();
        write_jsonl(&dataset.join("train.jsonl"), &samples[..4]).unwrap();
        write_jsonl(&dataset.join("val.jsonl"), &samples[4..5]).unwrap();
        write_jsonl(&dataset.join("test.jsonl"), &samples[5..]).unwrap();
        let split = GameSplit {
            train: vec!["train-0".to_owned()],
            val: vec!["val-0".to_owned()],
            test: vec!["test-0".to_owned()],
        };
        let manifest = DatasetManifest::new(
            "bench-compare-it".to_owned(),
            42,
            vec![
                "data/raw/train-0.jsonl".to_owned(),
                "data/raw/val-0.jsonl".to_owned(),
                "data/raw/test-0.jsonl".to_owned(),
            ],
            &split,
            4,
            1,
            1,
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

        let actions = [GameAction::DealWood, GameAction::RecycleHand];
        let record = |game: &str, version: u64, chosen_index: usize| RawTransition {
            kind: "transition".to_owned(),
            game_id: game.to_owned(),
            policy: "mid".to_owned(),
            observation_before: tiny_view(version),
            candidates: actions
                .iter()
                .enumerate()
                .map(|(index, action)| RawCandidate {
                    label: format!("candidate-{index}"),
                    action: action.clone(),
                })
                .collect(),
            chosen: actions[chosen_index].clone(),
            accepted: true,
        };
        let records = [
            record("train-0", 1, 0),
            record("train-0", 2, 1),
            record("train-0", 3, 0),
            record("val-0", 4, 1),
        ];
        let lines: Vec<String> = records
            .iter()
            .map(|item| serde_json::to_string(item).unwrap())
            .collect();
        fs::write(raw.join("00.jsonl"), format!("{}\n", lines.join("\n"))).unwrap();

        train_autoencoder(&TrainingConfig {
            dataset: dataset.clone(),
            out: base.clone(),
            epochs: 2,
            batch_size: 4,
            learning_rate: 0.02,
            latent_dim: 2,
            seed: 7,
            patience: None,
        })
        .unwrap();
        train_policy(&PolicyTrainConfig {
            raw,
            dataset,
            base_encoder: base,
            out: supervised.clone(),
            epochs: 1,
            batch_size: 2,
            learning_rate: 0.02,
            seed: 7,
            head_hidden: vec![8],
            freeze_encoder: false,
            patience: None,
            teacher: TeacherSelection::Mixed,
        })
        .unwrap();
        dutch_blitz_ml::train_selfplay(&SelfPlayConfig {
            source_artifact: supervised.clone(),
            out: rl.clone(),
            games: 1,
            updates: 1,
            batch_size: 16,
            learning_rate: 1e-3,
            seed: 7,
            target_score: 3,
            max_steps_per_game: 2_000,
            max_rounds_per_game: 50,
            max_idle_polls: 500,
            ..SelfPlayConfig::default()
        })
        .await
        .unwrap();
        (supervised, rl)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn comparison_with_real_supervised_and_rl_artifacts() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (supervised, rl) = real_checkpoints(tmp.path()).await;
        let settings = BenchSettings::new(2, 3, 7);
        let report = run_checkpoint_comparison(
            Some(&supervised),
            Some(&rl),
            settings,
            settings,
            FallbackMode::Mid,
        )
        .await
        .expect("real-artifact comparison");
        assert!(report.gate1.supervised.model_dir.is_some());
        assert_eq!(report.gate1.rl.label, "rl");
        assert_eq!(report.gate1.supervised.primary.games, 2);
        assert_eq!(report.gate2.rl.primary.games, 2);
        assert_eq!(report.gate1.delta.gate, "gate1");
        assert_eq!(report.gate2.delta.gate, "gate2");
        assert!(!report.verdict.promote, "2 games cannot pass gate 1");
        let out = tmp.path().join("compare");
        write_comparison_report(&out, &report).expect("write comparison");
        assert!(out.join("comparison.json").is_file());
        assert!(out.join("comparison.md").is_file());
    }

    // Manual: cargo test -p dutch-blitz-bot bench::tests::comparison_runs_100_and_200_games -- --ignored --nocapture
    // Requires artifacts/policy-smoke-001 and artifacts/policy-rl-smoke-001.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "manual spec-count comparison; see ticket 14 comments"]
    async fn comparison_runs_100_and_200_games() {
        let supervised = PathBuf::from("artifacts/policy-smoke-001");
        let rl = PathBuf::from("artifacts/policy-rl-smoke-001");
        let report = run_checkpoint_comparison(
            Some(&supervised),
            Some(&rl),
            BenchSettings::new(100, 75, 42),
            BenchSettings::new(200, 75, 42),
            FallbackMode::Mid,
        )
        .await
        .expect("spec-count comparison");
        eprintln!("promotion verdict: {:?}", report.verdict);
        assert_eq!(report.games_simple, 100);
        assert_eq!(report.games_mid, 200);
        assert_eq!(report.gate1.supervised.gate.games, 100);
        assert_eq!(report.gate2.rl.gate.games, 200);
        let dir = tempfile::tempdir().expect("tempdir");
        write_comparison_report(dir.path(), &report).expect("write comparison");
    }
}
