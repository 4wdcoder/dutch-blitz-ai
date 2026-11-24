//! Headless self-play collector for ML training data.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use dutch_blitz_bot::policy::{self, Observation, Policy, RandomPolicy};
use dutch_blitz_core::GameConfig;
use dutch_blitz_protocol::{GameAction, GamePhase, PublicGameView};
use dutch_blitz_server::GameSlot;
use serde::Serialize;
use uuid::Uuid;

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
    #[arg(long, default_value = "simple,mid,random")]
    policy_mix: String,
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
    Random(Box<RandomPolicy>),
}

impl Policy for SeatPolicy {
    fn choose(&mut self, obs: &Observation) -> Option<GameAction> {
        match self {
            SeatPolicy::Simple => policy::simple::choose(obs),
            SeatPolicy::Mid => policy::mid::choose(obs),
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
        if !matches!(*name, "simple" | "mid" | "random") {
            eprintln!("unknown policy '{name}'");
            std::process::exit(2);
        }
    }

    let mut total_records = 0usize;
    for game_index in 0..cli.games {
        let game_seed = cli.seed.wrapping_add(u64::from(game_index));
        let (records, _) = run_game(game_seed, cli.target_score, cli.players, &policy_names).await;
        let path = cli.out.join(format!("{}-{}.jsonl", cli.seed, game_index));
        let file = File::create(&path).expect("create game file");
        let mut writer = BufWriter::new(file);
        for record in &records {
            writeln!(
                writer,
                "{}",
                serde_json::to_string(record).expect("serialize record")
            )
            .expect("write record");
        }
        writer.flush().expect("flush records");
        total_records += records.len();
        eprintln!(
            "game {} (seed {}): {} records -> {}",
            game_index,
            game_seed,
            records.len(),
            path.display()
        );
    }

    let manifest = serde_json::json!({
        "seed": cli.seed,
        "policy_mix": cli.policy_mix,
        "players": cli.players,
        "target_score": cli.target_score,
        "games": cli.games,
        "records": total_records,
    });
    fs::write(
        cli.out.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).expect("serialize manifest"),
    )
    .expect("write manifest");
    eprintln!("wrote {} records across {} games", total_records, cli.games);
}

async fn run_game(
    seed: u64,
    target_score: u32,
    players: u8,
    policy_names: &[&str],
) -> (Vec<Record>, Vec<String>) {
    let mut records = Vec::new();
    let config = GameConfig::new(players, target_score, Some(seed)).expect("valid game config");
    let slot = Arc::new(GameSlot::new_with_stall_grace(
        config,
        Duration::from_millis(1000),
    ));
    slot.set_self_ref(slot.clone());

    let mut seats = Vec::new();
    for i in 0..players {
        let name = format!("BOT{}", i + 1);
        let outcome = slot.join(name).expect("join game");
        let policy_name = policy_names[i as usize % policy_names.len()];
        let policy = match policy_name {
            "mid" => SeatPolicy::Mid,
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
        return (records, hidden);
    }

    let mut step: u64 = 0;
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
            continue;
        }
        if phase != GamePhase::InProgress {
            tokio::time::sleep(Duration::from_millis(10)).await;
            view = slot.view();
            continue;
        }

        let n = seats.len();
        let mut chosen: Option<(usize, GameAction, Vec<CandidateRecord>)> = None;
        for offset in 0..n {
            let i = (cursor + offset) % n;
            let player_id = seats[i].player_id.to_string();
            let cands = policy::candidates(&player_id, &view);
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
        cursor = (i + 1) % n;
        view = after_view;
    }

    let hidden = hidden_ids_for_leak_check(&slot);
    push_game_end(&mut records, &game_id, seed, &slot);
    (records, hidden)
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
        let (records, hidden) = run_game(7, 2, 2, &["simple", "mid"]).await;
        let serialized = serde_json::to_string(&records).expect("serialize");
        assert!(serialized.contains("\"kind\":\"transition\""));
        for id in &hidden {
            let quoted = format!("\"{id}\"");
            assert!(
                !serialized.contains(&quoted),
                "hidden Blitz card id leaked into records: {id}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collector_is_reproducible_for_a_seed() {
        let (a, _) = run_game(7, 2, 2, &["simple", "mid"]).await;
        let (b, _) = run_game(7, 2, 2, &["simple", "mid"]).await;
        assert_eq!(normalized_sequence(&a), normalized_sequence(&b));
    }
}
