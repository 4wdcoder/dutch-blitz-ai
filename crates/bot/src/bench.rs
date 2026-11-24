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
            let candidates = policy::candidates(&player_id, &view);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ml1::{FallbackMode, Ml1Policy};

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
}
