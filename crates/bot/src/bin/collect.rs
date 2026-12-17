//! Headless self-play collector for ML training data.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use dutch_blitz_bot::policy::{self, Observation, PointyPolicy, Policy, RandomPolicy};
use dutch_blitz_core::GameConfig;
use dutch_blitz_ml::dataset::raw_io::encode_raw_records_v1;
use dutch_blitz_ml::features::validation::{RawCandidate, RawRecord as MlRawRecord};
use dutch_blitz_protocol::{GameAction, GamePhase, PlayerScoreView, PublicGameView};
use dutch_blitz_server::GameSlot;
use serde::Serialize;
use uuid::Uuid;

/// Grace period the collector's games give the server before a forced Wood
/// rotation. This is an explicit headless-collection choice, deliberately
/// faster than the server's human-safe 30s default (`DEFAULT_STALL_GRACE`):
/// collector bots move at CPU speed, so a 1s grace only fires on genuine
/// churn jams, and stall-ended rounds resolve in seconds instead of minutes.
const STALL_GRACE: Duration = Duration::from_millis(1000);

/// Accepted-step budget for a single collected game, scaled by target score.
///
/// Derivation (mirrors the `check_caps` split in ml selfplay: accepted
/// actions and idle polls are bounded separately, below):
/// - A normal game at the default target of 75 takes ~1.6k records.
/// - The known pathological case, seed 94 all-simple, is timing-dependent
///   because the 1s grace races the CPU-bound churn loop: complete games
///   measured 44,743 to 223,437 accepted steps across runs and player
///   counts. A faster machine churns more accepted steps per grace, so the
///   budget needs real headroom over the worst observed run, not a tight
///   fit to one machine.
/// - `20_000 * (target_score + 25)` gives 2M accepted steps at target 75:
///   ~9x the worst observed seed-94 run and >1000x a normal game. The
///   linear term tracks the game length a higher target legitimately
///   allows (more rounds, hence more churn between plays); the +25 base
///   covers setup and near-zero-scoring stall-ended rounds that progress
///   the cumulative score little. This cap is a backstop — the server
///   stall fix is the primary liveness mechanism — so erring generously
///   while still failing a true hang within minutes is the right tradeoff.
fn accepted_step_budget(target_score: u32) -> u64 {
    20_000 * (u64::from(target_score) + 25)
}

/// Longest possible latched stall cycle: a Wood Pile holds at most one
/// player's whole 40-card deck.
const MAX_WOOD_CYCLE: u64 = 40;

/// Consecutive-idle-poll budget derived from the stall grace.
///
/// An idle poll is a loop pass where no policy submitted an accepted
/// action (sleeps of 5ms when nobody can act, 10ms outside `in_progress`).
/// The worst legitimate idle stretch is waiting out a full stall cycle
/// with no actions at all: up to `MAX_WOOD_CYCLE` grace periods at the
/// fastest (5ms) poll cadence. At the collector's 1s grace that is
/// 40 * 200 = 8,000 polls; the budget triples it for margin (24,000) and
/// floors at 1,000 so short test graces are not starved. Deriving from
/// `stall_grace` keeps the bound correct if the collector grace changes.
fn idle_poll_budget(stall_grace: Duration) -> u64 {
    let polls_per_grace = (stall_grace.as_millis() / 5).max(1) as u64;
    (3 * MAX_WOOD_CYCLE * polls_per_grace).max(1_000)
}

/// Returned when a game exhausts either watchdog budget instead of
/// completing.
#[derive(Debug, Clone, PartialEq, Eq)]
enum WatchdogExceeded {
    /// Accepted actions exceeded the step budget (policies may be cycling
    /// accepted churn without progress).
    AcceptedStepBudget { seed: u64, steps: u64, limit: u64 },
    /// Consecutive idle polls exceeded their budget with no acceptance in
    /// between (the game may be stuck waiting on something that never
    /// happens).
    IdlePollBudget { seed: u64, polls: u64, limit: u64 },
}

impl std::fmt::Display for WatchdogExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AcceptedStepBudget {
                seed,
                steps,
                limit,
            } => write!(
                f,
                "collector accepted-step budget exhausted: seed {seed} reached {steps} accepted steps (limit {limit}); game did not complete"
            ),
            Self::IdlePollBudget {
                seed,
                polls,
                limit,
            } => write!(
                f,
                "collector idle-poll budget exhausted: seed {seed} reached {polls} consecutive idle polls (limit {limit}); game did not complete"
            ),
        }
    }
}

impl std::error::Error for WatchdogExceeded {}

/// Split watchdog mirroring ml selfplay's `check_caps`: total accepted
/// steps are capped for the whole game, and consecutive idle polls are
/// capped separately and reset by every accepted action. Idle refresh
/// passes therefore never consume the accepted-step budget.
struct GameWatchdog {
    max_accepted_steps: u64,
    max_idle_polls: u64,
    accepted_steps: u64,
    idle_polls: u64,
}

impl GameWatchdog {
    fn new(max_accepted_steps: u64, max_idle_polls: u64) -> Self {
        Self {
            max_accepted_steps,
            max_idle_polls,
            accepted_steps: 0,
            idle_polls: 0,
        }
    }

    /// Records one accepted action: counts toward the step budget and
    /// resets the consecutive-idle-poll streak.
    fn record_accepted(&mut self, seed: u64) -> Result<(), WatchdogExceeded> {
        self.accepted_steps += 1;
        self.idle_polls = 0;
        if self.accepted_steps > self.max_accepted_steps {
            return Err(WatchdogExceeded::AcceptedStepBudget {
                seed,
                steps: self.accepted_steps,
                limit: self.max_accepted_steps,
            });
        }
        Ok(())
    }

    /// Records one idle poll (no accepted action this pass).
    fn record_idle_poll(&mut self, seed: u64) -> Result<(), WatchdogExceeded> {
        self.idle_polls += 1;
        if self.idle_polls > self.max_idle_polls {
            return Err(WatchdogExceeded::IdlePollBudget {
                seed,
                polls: self.idle_polls,
                limit: self.max_idle_polls,
            });
        }
        Ok(())
    }

    /// Resets the idle streak without an acceptance (a new round started).
    fn reset_idle_polls(&mut self) {
        self.idle_polls = 0;
    }
}

#[derive(Parser, Debug)]
struct Cli {
    #[arg(long, default_value = "data/raw")]
    out: PathBuf,
    #[arg(long, default_value_t = 20)]
    games: u32,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    #[arg(long, default_value_t = 75)]
    target_score: u32,
    #[arg(long, default_value_t = 4)]
    players: u8,
    /// Seat policies, cycled by seat index: `simple`, `mid`, `pointy`
    /// (default endgame threshold), or `random`.
    #[arg(long, default_value = "simple,mid,random")]
    policy_mix: String,
    /// Raw record format (ticket 19): `v1` (header/seat/tuple/omitted-after,
    /// default) or `v0` (legacy explicit records, kept one release as the
    /// rollback path). Compression is independent: both are zstd at write
    /// time (ticket 18).
    #[arg(long, default_value = "v1")]
    format: String,
}

/// Raw record format selected by `--format` (ticket 19).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawFormat {
    /// Legacy explicit records (rollback for one release).
    V0,
    /// Header + seat refs + card tuples + omitted duplicate after.
    V1,
}

impl RawFormat {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "v0" => Some(Self::V0),
            "v1" => Some(Self::V1),
            _ => None,
        }
    }

    fn version(self) -> u32 {
        match self {
            Self::V0 => dutch_blitz_ml::dataset::raw_io::RAW_FORMAT_V0,
            Self::V1 => dutch_blitz_ml::dataset::raw_io::RAW_FORMAT_V1,
        }
    }
}

#[derive(Serialize, Clone)]
struct CandidateRecord {
    label: String,
    action: GameAction,
}

#[derive(Serialize, Clone)]
struct TransitionRecord {
    game_id: String,
    seed: u64,
    round: u32,
    step: u64,
    player_id: String,
    seat: u8,
    policy: String,
    observation_before: PublicGameView,
    candidates: Vec<CandidateRecord>,
    chosen: GameAction,
    accepted: bool,
    observation_after: PublicGameView,
}

#[derive(Serialize, Clone)]
struct GameEndRecord {
    game_id: String,
    seed: u64,
    finished: bool,
    scores: Vec<dutch_blitz_protocol::PlayerScoreView>,
    winners: Vec<String>,
    blitzer: Option<String>,
}

/// Ticket 18: game files are zstd-compressed at write time. The level is a
/// deliberate balance recorded in the run manifest: on the seed-428 smoke
/// corpus level 10 measured ~262x (387 MB → ~1.5 MB) while level 19 was only
/// ~12% smaller for ~30x the encode time, and level 3 was ~135x.
///
/// Keep in sync (round-1 item 13f): these spellings must match the readers in
/// `crates/ml/src/dataset/raw_io.rs`, `crates/server/src/replay.rs`, and
/// `tools/audit_dataset.py`; the writer→reader contract is pinned by
/// `crates/bot/tests/collect_compression.rs`.
const COMPRESSION_FORMAT: &str = "zstd";
const COMPRESSION_EXTENSION: &str = ".jsonl.zst";
const COMPRESSION_LEVEL: i32 = 10;

#[derive(Serialize)]
struct ManifestCompression {
    format: &'static str,
    extension: &'static str,
    level: i32,
}

/// Per-game end summary written into the collector `manifest.json` so replay
/// listing never has to open (let alone tail-seek) a compressed game file.
/// Fields mirror the terminal `game_end` record plus counts derived from
/// the records already collected.
#[derive(Serialize)]
struct GameSummary {
    index: u32,
    file: String,
    records: usize,
    steps: Option<u64>,
    scores: Vec<PlayerScoreView>,
    winners: Vec<String>,
    blitzer: Option<String>,
}

fn game_file_name(seed: u64, index: u32) -> String {
    format!("{seed}-{index}{COMPRESSION_EXTENSION}")
}

fn game_summary(index: u32, file: &str, records: &[Record]) -> GameSummary {
    let mut steps: Option<u64> = None;
    let mut scores = Vec::new();
    let mut winners = Vec::new();
    let mut blitzer = None;
    for record in records {
        match record {
            Record::Transition(transition) => {
                steps = Some(steps.map_or(transition.step, |max| max.max(transition.step)));
            }
            Record::GameEnd(end) => {
                scores = end.scores.clone();
                winners = end.winners.clone();
                blitzer = end.blitzer.clone();
            }
        }
    }
    GameSummary {
        index,
        file: file.to_owned(),
        records: records.len(),
        steps,
        scores,
        winners,
        blitzer,
    }
}

/// Build the run `manifest.json` value (ticket 18). Written compactly (see
/// `main`): pretty-printing summaries would blow replay's manifest cap at
/// ~1–2k games (round-1 item 5).
#[allow(clippy::too_many_arguments)]
fn collector_manifest(
    seed: u64,
    policy_mix: &str,
    players: u8,
    target_score: u32,
    games: u32,
    records: usize,
    summaries: Vec<GameSummary>,
    format_version: u32,
) -> serde_json::Value {
    serde_json::json!({
        "seed": seed,
        "policy_mix": policy_mix,
        "players": players,
        "target_score": target_score,
        "games": games,
        "records": records,
        "format_version": format_version,
        "compression": ManifestCompression {
            format: COMPRESSION_FORMAT,
            extension: COMPRESSION_EXTENSION,
            level: COMPRESSION_LEVEL,
        },
        "game_summaries": summaries,
    })
}

/// Convert the collector's in-memory record to the ml crate's typed
/// `RawRecord` so the v1 encoder in `raw_io` is the single implementation
/// of the compact format (the collector never hand-encodes v1 lines).
fn to_ml_record(record: &Record) -> MlRawRecord {
    match record {
        Record::Transition(transition) => MlRawRecord::Transition {
            game_id: transition.game_id.clone(),
            seed: transition.seed,
            round: transition.round,
            step: transition.step,
            player_id: transition.player_id.clone(),
            seat: transition.seat,
            policy: transition.policy.clone(),
            observation_before: transition.observation_before.clone(),
            candidates: transition
                .candidates
                .iter()
                .map(|candidate| RawCandidate {
                    label: candidate.label.clone(),
                    action: candidate.action.clone(),
                })
                .collect(),
            chosen: transition.chosen.clone(),
            accepted: transition.accepted,
            observation_after: transition.observation_after.clone(),
        },
        Record::GameEnd(end) => MlRawRecord::GameEnd {
            game_id: end.game_id.clone(),
            seed: end.seed,
            finished: end.finished,
            scores: end.scores.clone(),
            winners: end.winners.clone(),
            blitzer: end.blitzer.clone(),
        },
    }
}

/// Serialize one game's records to raw JSONL lines in the selected format
/// (ticket 19). V0 lines are exactly the legacy collector lines; v1 lines
/// come from the ml encoder and decode back to identical records.
/// Encoding failures are `io::Error`s (round-1 item 16) so callers never
/// panic after a partial file has been created.
fn record_lines(records: &[Record], format: RawFormat) -> std::io::Result<Vec<String>> {
    match format {
        RawFormat::V0 => records
            .iter()
            .map(|record| {
                serde_json::to_string(record)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            })
            .collect(),
        RawFormat::V1 => {
            let ml_records: Vec<MlRawRecord> = records.iter().map(to_ml_record).collect();
            encode_raw_records_v1(&ml_records)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
        }
    }
}

/// Write one game's records as zstd-compressed JSONL in the selected raw
/// format. Compression changes no record field (ticket 18); the selected
/// format decides the record encoding (ticket 19). Lines are encoded
/// before the file is created, so an encode failure leaves no partial
/// file behind (item 16).
fn write_game_file(
    path: &std::path::Path,
    records: &[Record],
    format: RawFormat,
) -> std::io::Result<()> {
    let lines = record_lines(records, format)?;
    let file = File::create(path)?;
    let encoder = zstd::stream::write::Encoder::new(file, COMPRESSION_LEVEL)?;
    let mut writer = BufWriter::new(encoder);
    for line in lines {
        writeln!(writer, "{line}")?;
    }
    writer.flush()?;
    let encoder = writer.into_inner().map_err(|error| error.into_error())?;
    encoder.finish()?;
    Ok(())
}

#[derive(Serialize)]
#[serde(tag = "kind")]
enum Record {
    #[serde(rename = "transition")]
    Transition(Box<TransitionRecord>),
    #[serde(rename = "game_end")]
    GameEnd(GameEndRecord),
}

enum SeatPolicy {
    Simple,
    Mid,
    Pointy(PointyPolicy),
    Random(Box<RandomPolicy>),
}

impl Policy for SeatPolicy {
    fn choose(&mut self, obs: &Observation) -> Option<GameAction> {
        match self {
            SeatPolicy::Simple => policy::simple::choose(obs),
            SeatPolicy::Mid => policy::mid::choose(obs),
            SeatPolicy::Pointy(policy) => policy.choose(obs),
            SeatPolicy::Random(policy) => policy.choose(obs),
        }
    }
}

struct Seat {
    player_id: Uuid,
    token: Uuid,
    seat: u8,
    policy: SeatPolicy,
    policy_name: String,
}

/// Hidden Blitz card IDs are only exposed by the server in debug builds, and
/// the collector never records them. This shim exists solely so the debug-only
/// leak-check test can inspect them; release builds get no hidden-card access.
#[cfg(debug_assertions)]
fn hidden_ids_for_leak_check(slot: &GameSlot) -> Vec<String> {
    slot.hidden_blitz_card_ids()
}

#[cfg(not(debug_assertions))]
fn hidden_ids_for_leak_check(_slot: &GameSlot) -> Vec<String> {
    Vec::new()
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    fs::create_dir_all(&cli.out).expect("create output directory");

    let policy_names: Vec<&str> = cli
        .policy_mix
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if policy_names.is_empty() {
        eprintln!("policy mix must not be empty");
        std::process::exit(2);
    }
    for name in &policy_names {
        if !matches!(*name, "simple" | "mid" | "pointy" | "random") {
            eprintln!("unknown policy '{name}'");
            std::process::exit(2);
        }
    }
    let Some(format) = RawFormat::parse(&cli.format) else {
        eprintln!("unknown format '{}' (expected v0 or v1)", cli.format);
        std::process::exit(2);
    };

    let mut total_records = 0usize;
    let mut summaries = Vec::new();
    for game_index in 0..cli.games {
        let game_seed = cli.seed.wrapping_add(u64::from(game_index));
        let (records, _) = match run_game(
            game_seed,
            cli.target_score,
            cli.players,
            &policy_names,
            accepted_step_budget(cli.target_score),
            STALL_GRACE,
        )
        .await
        {
            Ok(result) => result,
            Err(error) => {
                eprintln!("error: {error}");
                std::process::exit(1);
            }
        };
        let file_name = game_file_name(cli.seed, game_index);
        let path = cli.out.join(&file_name);
        write_game_file(&path, &records, format).expect("write game file");
        summaries.push(game_summary(game_index, &file_name, &records));
        total_records += records.len();
        eprintln!(
            "game {} (seed {}): {} records -> {}",
            game_index,
            game_seed,
            records.len(),
            path.display()
        );
    }

    let manifest = collector_manifest(
        cli.seed,
        &cli.policy_mix,
        cli.players,
        cli.target_score,
        cli.games,
        total_records,
        summaries,
        format.version(),
    );
    // Compact JSON, not pretty: summaries for up to replay's
    // MAX_GAMES_PER_RUN must fit its derived manifest cap (round-1 item 5).
    fs::write(
        cli.out.join("manifest.json"),
        serde_json::to_string(&manifest).expect("serialize manifest"),
    )
    .expect("write manifest");
    eprintln!("wrote {} records across {} games", total_records, cli.games);
}

/// Plays one self-contained game to completion.
///
/// The watchdog bounds the game two ways (see [`GameWatchdog`]): accepted
/// actions are capped at `max_accepted_steps` for the whole game, and
/// consecutive idle polls are capped at a budget derived from
/// `stall_grace`. Exceeding either returns [`WatchdogExceeded`] instead of
/// spinning, so no configuration can hang a run forever. `stall_grace` is
/// the grace the server gives the game before a forced Wood rotation.
async fn run_game(
    seed: u64,
    target_score: u32,
    players: u8,
    policy_names: &[&str],
    max_accepted_steps: u64,
    stall_grace: Duration,
) -> Result<(Vec<Record>, Vec<String>), WatchdogExceeded> {
    let mut records = Vec::new();
    let config = GameConfig::new(players, target_score, Some(seed)).expect("valid game config");
    let slot = Arc::new(GameSlot::new_with_stall_grace(config, stall_grace));
    slot.set_self_ref(slot.clone());

    let mut seats = Vec::new();
    for i in 0..players {
        let name = format!("BOT{}", i + 1);
        let outcome = slot.join(name).expect("join game");
        let policy_name = policy_names[i as usize % policy_names.len()];
        let policy = match policy_name {
            "mid" => SeatPolicy::Mid,
            "pointy" => SeatPolicy::Pointy(PointyPolicy::default()),
            "random" => SeatPolicy::Random(Box::new(RandomPolicy::new(
                seed.wrapping_add(u64::from(i) * 9973),
            ))),
            _ => SeatPolicy::Simple,
        };
        seats.push(Seat {
            player_id: outcome.player_id,
            token: outcome.token,
            seat: outcome.seat,
            policy,
            policy_name: policy_name.to_string(),
        });
    }

    let game_id = slot.game_id().to_string();

    let mut view = start_round(&slot, &seats).await;
    if view.phase == GamePhase::Finished {
        let hidden = hidden_ids_for_leak_check(&slot);
        push_game_end(&mut records, &game_id, seed, &slot);
        return Ok((records, hidden));
    }

    let mut step: u64 = 0;
    let mut watchdog = GameWatchdog::new(max_accepted_steps, idle_poll_budget(stall_grace));
    let mut cursor = 0usize;
    loop {
        let phase = view.phase;
        if phase == GamePhase::Finished {
            break;
        }
        if phase == GamePhase::RoundOver {
            view = start_round(&slot, &seats).await;
            if view.phase == GamePhase::Finished {
                break;
            }
            cursor = 0;
            watchdog.reset_idle_polls();
            continue;
        }
        if phase != GamePhase::InProgress {
            tokio::time::sleep(Duration::from_millis(10)).await;
            view = slot.view();
            watchdog.record_idle_poll(seed)?;
            continue;
        }

        let n = seats.len();
        let mut chosen: Option<(usize, GameAction, Vec<CandidateRecord>)> = None;
        for offset in 0..n {
            let i = (cursor + offset) % n;
            let player_id = seats[i].player_id.to_string();
            let cands = policy::candidates(&player_id, &view, false);
            if cands.is_empty() {
                continue;
            }
            let obs = Observation {
                you: player_id,
                view: (*view).clone(),
                candidates: cands.clone(),
            };
            let action = seats[i]
                .policy
                .choose(&obs)
                .or_else(|| policy::simple::choose(&obs));
            if let Some(action) = action {
                let candidate_records = cands
                    .iter()
                    .map(|c| CandidateRecord {
                        label: c.label.clone(),
                        action: c.action.clone(),
                    })
                    .collect();
                chosen = Some((i, action, candidate_records));
                break;
            }
        }

        let Some((i, action, candidate_records)) = chosen else {
            tokio::time::sleep(Duration::from_millis(5)).await;
            view = slot.view();
            watchdog.record_idle_poll(seed)?;
            continue;
        };

        let before_view = view.clone();
        let player_id = seats[i].player_id;
        let action_id = Uuid::new_v4().to_string();
        let result = slot.apply_action(player_id, action_id, action.clone());
        let (accepted, after_view) = match result {
            Ok(outcome) => (true, outcome.view),
            Err(_) => (false, slot.view()),
        };

        records.push(Record::Transition(Box::new(TransitionRecord {
            game_id: game_id.clone(),
            seed,
            round: before_view.round,
            step,
            player_id: player_id.to_string(),
            seat: seats[i].seat,
            policy: seats[i].policy_name.clone(),
            observation_before: (*before_view).clone(),
            candidates: candidate_records,
            chosen: action,
            accepted,
            observation_after: (*after_view).clone(),
        })));
        step += 1;
        if accepted {
            watchdog.record_accepted(seed)?;
        }
        cursor = (i + 1) % n;
        view = after_view;
    }

    let hidden = hidden_ids_for_leak_check(&slot);
    push_game_end(&mut records, &game_id, seed, &slot);
    Ok((records, hidden))
}

async fn start_round(slot: &Arc<GameSlot>, seats: &[Seat]) -> Arc<PublicGameView> {
    let mut view = slot.view();
    let mut set = tokio::task::JoinSet::new();
    for seat in seats {
        let slot = slot.clone();
        let token = seat.token;
        set.spawn(async move { slot.start(token, Duration::from_secs(30)).await });
    }
    while let Some(result) = set.join_next().await {
        match result.expect("start task") {
            Ok(outcome) => view = outcome.view,
            Err(dutch_blitz_server::StartError::AlreadyStarted) => view = slot.view(),
            Err(dutch_blitz_server::StartError::Finished) => view = slot.view(),
            Err(error) => panic!("start barrier failed: {error:?}"),
        }
    }
    view
}

fn push_game_end(records: &mut Vec<Record>, game_id: &str, seed: u64, slot: &Arc<GameSlot>) {
    let view = slot.view();
    records.push(Record::GameEnd(GameEndRecord {
        game_id: game_id.to_string(),
        seed,
        finished: view.phase == GamePhase::Finished,
        scores: view.scores.clone(),
        winners: view.winners.clone(),
        blitzer: view.blitzer.clone(),
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normalized_action(chosen: &GameAction) -> (String, Option<u8>, Option<String>, Option<u8>) {
        match chosen {
            GameAction::PlayToDutch {
                source,
                target_color,
                ..
            } => (
                "play_to_dutch".to_string(),
                match source {
                    dutch_blitz_protocol::ActionSource::Post { index } => Some(*index),
                    _ => None,
                },
                Some(format!("{target_color:?}")),
                None,
            ),
            GameAction::MoveToPost { target_post, .. } => {
                ("move_to_post".to_string(), None, None, Some(*target_post))
            }
            GameAction::DealWood => ("deal_wood".to_string(), None, None, None),
            GameAction::RecycleHand => ("recycle_hand".to_string(), None, None, None),
        }
    }

    #[allow(clippy::type_complexity)]
    fn normalized_sequence(
        records: &[Record],
    ) -> Vec<(
        u64,
        u32,
        u64,
        (String, Option<u8>, Option<String>, Option<u8>),
    )> {
        records
            .iter()
            .filter_map(|record| match record {
                Record::Transition(transition) => Some((
                    transition.step,
                    transition.round,
                    transition.observation_before.state_version,
                    normalized_action(&transition.chosen),
                )),
                _ => None,
            })
            .collect()
    }

    // Hidden IDs are unavailable in release builds, so this check is debug-only.
    #[cfg(debug_assertions)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collector_records_do_not_contain_hidden_ids() {
        let (records, hidden) = run_game(
            7,
            2,
            2,
            &["simple", "mid"],
            accepted_step_budget(2),
            STALL_GRACE,
        )
        .await
        .expect("game should complete within the step budget");
        let serialized = serde_json::to_string(&records).expect("serialize");
        assert!(serialized.contains("\"kind\":\"transition\""));
        // Ticket 19: the v1 encoding must not leak hidden ids either (its
        // lines carry only public tuples/seat refs, never card objects).
        let v1_lines = record_lines(&records, RawFormat::V1).expect("encode v1 lines");
        let v1_text = v1_lines.join("\n");
        assert!(
            v1_text.contains("\"kind\":\"header\""),
            "v1 output must start with the header record"
        );
        for id in &hidden {
            assert!(
                !v1_text.contains(id),
                "hidden Blitz card id leaked into v1 lines: {id}"
            );
        }
        // Round-1 item 13c: the ticket-18 manifest summaries must not leak
        // hidden ids either.
        let summary = game_summary(0, &game_file_name(7, 0), &records);
        let manifest = collector_manifest(
            7,
            "simple,mid",
            2,
            75,
            1,
            records.len(),
            vec![summary],
            RawFormat::V1.version(),
        );
        assert_eq!(manifest["format_version"], 1);
        let manifest_text = serde_json::to_string(&manifest).expect("serialize manifest");
        for id in &hidden {
            let quoted = format!("\"{id}\"");
            assert!(
                !serialized.contains(&quoted),
                "hidden Blitz card id leaked into records: {id}"
            );
            assert!(
                !manifest_text.contains(&quoted),
                "hidden Blitz card id leaked into manifest: {id}"
            );
        }
    }

    /// Ticket 18: `write_game_file` emits a real zstd stream whose decoded
    /// lines are exactly the plain JSONL lines, and `game_summary` captures
    /// the terminal record's scores/winners/blitzer plus counts.
    #[test]
    fn write_game_file_round_trips_through_zstd() {
        use std::io::{BufRead as _, BufReader};

        let scores = vec![
            PlayerScoreView {
                player_id: "p1".to_owned(),
                name: "Alice".to_owned(),
                score: 75,
                round_score: 75,
            },
            PlayerScoreView {
                player_id: "p2".to_owned(),
                name: "Twin".to_owned(),
                score: 20,
                round_score: 20,
            },
        ];
        let records = vec![Record::GameEnd(GameEndRecord {
            game_id: "game-1".to_owned(),
            seed: 9,
            finished: true,
            scores: scores.clone(),
            winners: vec!["p1".to_owned()],
            blitzer: Some("p1".to_owned()),
        })];
        let expected: Vec<String> = records
            .iter()
            .map(|record| serde_json::to_string(record).unwrap())
            .collect();

        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join(game_file_name(9, 0));
        assert!(path.to_string_lossy().ends_with(".jsonl.zst"));
        write_game_file(&path, &records, RawFormat::V0).expect("write compressed game");

        let on_disk = fs::read(&path).expect("read compressed game");
        assert_ne!(
            on_disk,
            expected.join("\n").as_bytes(),
            "file is compressed"
        );
        let decoder =
            zstd::stream::read::Decoder::new(std::io::Cursor::new(on_disk)).expect("decoder");
        let lines: Vec<String> = BufReader::new(decoder)
            .lines()
            .map(|line| line.expect("decompressed line"))
            .collect();
        assert_eq!(lines, expected, "decoded lines are the plain JSONL lines");

        let summary = game_summary(0, "9-0.jsonl.zst", &records);
        assert_eq!(summary.records, 1);
        assert_eq!(summary.steps, None, "no transitions in this fixture");
        assert_eq!(summary.scores, scores);
        assert_eq!(summary.winners, vec!["p1".to_owned()]);
        assert_eq!(summary.blitzer.as_deref(), Some("p1"));
    }

    /// Ticket 19: `write_game_file` in v1 mode emits a header record first
    /// and lines that the ml `RawRecordReader` decodes back to the exact
    /// in-memory records (duplicate `observation_after` omitted, last
    /// transition explicit).
    #[test]
    fn write_game_file_v1_round_trips_through_ml_reader() {
        use dutch_blitz_ml::dataset::raw_io::RawRecordReader;
        use std::io::{BufRead as _, BufReader};

        fn waiting_view(state_version: u64) -> PublicGameView {
            let mut view = PublicGameView::waiting("game-1", 75);
            view.state_version = state_version;
            view
        }
        let transition = |step: u64, before: u64, after: u64| {
            Record::Transition(Box::new(TransitionRecord {
                game_id: "game-1".to_owned(),
                seed: 9,
                round: 0,
                step,
                player_id: "p1".to_owned(),
                seat: 0,
                policy: "simple".to_owned(),
                observation_before: waiting_view(before),
                candidates: vec![CandidateRecord {
                    label: "deal".to_owned(),
                    action: GameAction::DealWood,
                }],
                chosen: GameAction::DealWood,
                accepted: true,
                observation_after: waiting_view(after),
            }))
        };
        let records = vec![
            transition(0, 1, 2),
            transition(1, 2, 3),
            Record::GameEnd(GameEndRecord {
                game_id: "game-1".to_owned(),
                seed: 9,
                finished: true,
                scores: vec![],
                winners: vec![],
                blitzer: None,
            }),
        ];

        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join(game_file_name(9, 0));
        write_game_file(&path, &records, RawFormat::V1).expect("write v1 game");

        let file = File::open(&path).expect("open v1 game");
        let decoder = zstd::stream::read::Decoder::new(file).expect("decoder");
        let raw_lines: Vec<String> = BufReader::new(decoder)
            .lines()
            .map(|line| line.expect("decompressed line"))
            .collect();
        assert_eq!(raw_lines.len(), records.len() + 1, "header + records");
        let header: serde_json::Value = serde_json::from_str(&raw_lines[0]).unwrap();
        assert_eq!(header["kind"], "header");
        assert_eq!(header["format_version"], 1);
        let first: serde_json::Value = serde_json::from_str(&raw_lines[1]).unwrap();
        assert!(
            first.get("observation_after").is_none(),
            "duplicate after must be omitted in v1: {first}"
        );
        let second: serde_json::Value = serde_json::from_str(&raw_lines[2]).unwrap();
        assert!(
            second.get("observation_after").is_some(),
            "last transition keeps explicit after: {second}"
        );

        let file = File::open(&path).expect("reopen v1 game");
        let decoder = zstd::stream::read::Decoder::new(file).expect("decoder");
        let reader = RawRecordReader::new(BufReader::new(decoder));
        let decoded: Vec<MlRawRecord> = reader
            .map(|item| {
                serde_json::from_value(item.expect("decode v1 line")).expect("parse record")
            })
            .collect();
        let expected: Vec<MlRawRecord> = records.iter().map(to_ml_record).collect();
        assert_eq!(decoded, expected);
    }

    /// Round-1 item 16: an encode failure surfaces as an `io::Error`
    /// before the game file is created — no panic, no partial file.
    #[test]
    fn write_game_file_encode_failure_leaves_no_file() {
        use dutch_blitz_protocol::{DeckDesign, PlayerView, PublicCard};
        let mut view = PublicGameView::waiting("game-1", 75);
        view.players = vec![PlayerView {
            player_id: "p1".to_owned(),
            name: "Alice".to_owned(),
            seat: 0,
            deck_design: DeckDesign::Pump,
            post_piles: vec![vec![]; 3],
            blitz_count: 1,
            blitz_top: Some(PublicCard {
                id: "ghost:blue:1".to_owned(),
                owner: "ghost".to_owned(),
                color: dutch_blitz_protocol::CardColor::Blue,
                number: 1,
            }),
            wood_count: 0,
            wood_top: None,
            hand_count: 0,
        }];
        let records = vec![Record::Transition(Box::new(TransitionRecord {
            game_id: "game-1".to_owned(),
            seed: 9,
            round: 0,
            step: 0,
            player_id: "p1".to_owned(),
            seat: 0,
            policy: "simple".to_owned(),
            observation_before: view.clone(),
            candidates: vec![],
            chosen: GameAction::DealWood,
            accepted: true,
            observation_after: view,
        }))];
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("should-not-exist.jsonl.zst");
        let err = write_game_file(&path, &records, RawFormat::V1)
            .expect_err("unknown card owner must fail encoding");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(!path.exists(), "no partial game file may be left behind");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collector_is_reproducible_for_a_seed() {
        let (a, _) = run_game(
            7,
            2,
            2,
            &["simple", "mid"],
            accepted_step_budget(2),
            STALL_GRACE,
        )
        .await
        .expect("first run should complete");
        let (b, _) = run_game(
            7,
            2,
            2,
            &["simple", "mid"],
            accepted_step_budget(2),
            STALL_GRACE,
        )
        .await
        .expect("second run should complete");
        assert_eq!(normalized_sequence(&a), normalized_sequence(&b));
    }

    /// `pointy` is a collectable seat policy: a pointy seat plays a complete
    /// game and its transitions are recorded under the `pointy` name the
    /// policy trainer filters on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pointy_mix_game_completes_and_records_pointy_policy() {
        let (records, _) = run_game(
            7,
            2,
            2,
            &["pointy", "simple"],
            accepted_step_budget(2),
            STALL_GRACE,
        )
        .await
        .expect("pointy game should complete");
        match records.last().expect("at least a game_end record") {
            Record::GameEnd(end) => assert!(end.finished, "pointy game should finish"),
            _ => panic!("last record must be a game_end"),
        }
        let serialized = serde_json::to_string(&records).expect("serialize");
        assert!(
            serialized.contains("\"policy\":\"pointy\""),
            "pointy seat transitions must be recorded as pointy"
        );
    }

    /// Regression for ticket 11: the all-simple seed-94 jam (deal/recycle
    /// churn with an untaken legal Post move) used to spin forever with no
    /// step cap. A short grace keeps the test fast; completion is what is
    /// under test, not trajectory content.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn seed_94_all_simple_game_completes() {
        let (records, _) = run_game(
            94,
            75,
            2,
            &["simple"],
            accepted_step_budget(75),
            Duration::from_millis(10),
        )
        .await
        .expect("seed 94 all-simple must complete instead of hanging");
        match records.last().expect("at least a game_end record") {
            Record::GameEnd(end) => assert!(end.finished, "seed 94 should finish the game"),
            _ => panic!("last record must be a game_end"),
        }
    }

    /// The accepted-step seam of the watchdog: a tiny budget must return a
    /// clear error rather than loop forever on the seed-94 churn loop.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn accepted_step_watchdog_errors_instead_of_hanging() {
        let error = match run_game(94, 75, 2, &["simple"], 5, Duration::from_millis(10)).await {
            Err(error) => error,
            Ok(_) => panic!("a tiny accepted-step budget must trip the watchdog"),
        };
        match &error {
            WatchdogExceeded::AcceptedStepBudget { seed, limit, .. } => {
                assert_eq!(*seed, 94);
                assert_eq!(*limit, 5);
            }
            other => panic!("expected the accepted-step budget seam, got {other:?}"),
        }
        let message = error.to_string();
        assert!(
            message.contains("94"),
            "error should name the seed: {message}"
        );
        assert!(
            message.contains('5'),
            "error should name the limit: {message}"
        );
        assert!(
            message.contains("accepted-step budget"),
            "error should explain itself: {message}"
        );
    }

    /// The idle-poll seam of the watchdog, exercised directly: consecutive
    /// idle polls trip at the limit, and an accepted action resets the
    /// streak so scattered polls never accumulate.
    #[test]
    fn idle_watchdog_trips_after_consecutive_polls_and_resets_on_accept() {
        let mut watchdog = GameWatchdog::new(100, 3);
        for _ in 0..3 {
            watchdog
                .record_idle_poll(7)
                .expect("within the idle budget");
        }
        let error = watchdog
            .record_idle_poll(7)
            .expect_err("the fourth consecutive idle poll must trip the watchdog");
        assert_eq!(
            error,
            WatchdogExceeded::IdlePollBudget {
                seed: 7,
                polls: 4,
                limit: 3,
            }
        );

        let mut watchdog = GameWatchdog::new(100, 3);
        for _ in 0..3 {
            watchdog
                .record_idle_poll(7)
                .expect("within the idle budget");
        }
        watchdog
            .record_accepted(7)
            .expect("within the accepted-step budget");
        for _ in 0..3 {
            watchdog
                .record_idle_poll(7)
                .expect("the acceptance reset the idle streak");
        }
    }
}
