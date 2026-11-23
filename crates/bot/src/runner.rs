//! Runner shared by both bot binaries.

use std::thread;
use std::time::Duration;

use dutch_blitz_protocol::{GamePhase, PublicGameView};
use uuid::Uuid;

use crate::api::{self, ClientError};
use crate::cli::Cli;
use crate::policy::{self, Observation};
use crate::render;

/// Runs the bot: join, start, play until the round ends.
pub fn run<P: crate::policy::Policy>(cli: Cli, mut policy: P) -> Result<(), ClientError> {
    let server = api::normalize_server(&cli.server);
    let join_id = cli.resolved_join_id();

    let joined = api::join_lobby(&server, &cli.name, &join_id)?;
    println!(
        "JOINED: game_id={} player_id={} seat={} deck_design={:?}",
        joined.game_id, joined.player_id, joined.seat, joined.deck_design
    );

    let game_id = joined.game_id;
    let you = joined.player_id;
    let token = joined.player_token;

    let released = api::start_game(&server, &game_id, &token)?;
    println!(
        "START: you={} state_version={} started_at={}",
        released.you, released.state_version, released.started_at
    );

    let poll_interval = Duration::from_millis(cli.poll_ms.max(100));
    let mut pacer = crate::pacing::Pacer::new(cli.apm, cli.jitter_pct, cli.seed);
    let mut consecutive_failures = 0usize;
    loop {
        let view = match api::get_view(&server, &game_id) {
            Ok(v) => v,
            Err(error) => {
                consecutive_failures += 1;
                eprintln!("poll error ({consecutive_failures}): {error}");
                if consecutive_failures >= 5 {
                    return Err(error);
                }
                thread::sleep(poll_interval);
                continue;
            }
        };
        consecutive_failures = 0;

        if round_ended(view.phase) {
            print_scores(&view);
            return Ok(());
        }

        let cands = policy::candidates(&you, &view);
        let obs = Observation {
            you: you.clone(),
            view: view.clone(),
            candidates: cands,
        };
        let action = match policy.choose(&obs).or_else(|| policy::simple::choose(&obs)) {
            Some(a) => a,
            None => {
                if !cli.quiet {
                    render::board(&view, &you);
                }
                thread::sleep(poll_interval);
                continue;
            }
        };

        let action_str = describe_action(&action);
        pacer.pace();
        let action_id = Uuid::new_v4().to_string();
        let result = api::submit_action(&server, &game_id, &token, &action_id, &action);

        render::step(&view, &you, &action_str, &result, cli.quiet);

        let mut skip_sleep = false;
        match result {
            Ok(resp) => {
                if resp.state_version == view.state_version {
                    // Silent no-op: recompute immediately instead of waiting.
                    skip_sleep = true;
                    thread::sleep(Duration::from_millis(50));
                }
            }
            Err(ClientError::Http { status: 409, body }) => {
                let code = serde_json::from_str::<dutch_blitz_protocol::ErrorResponse>(&body)
                    .map(|e| e.error.code)
                    .unwrap_or_default();
                if code == "round_over" || code == "game_finished" {
                    if let Ok(final_view) = api::get_view(&server, &game_id) {
                        print_scores(&final_view);
                    }
                    return Ok(());
                }
                consecutive_failures += 1;
                eprintln!("server rejected action ({consecutive_failures}): {code}");
                if consecutive_failures >= 5 {
                    // Reconstruct an error to return.
                    return Err(ClientError::Http { status: 409, body });
                }
                skip_sleep = true;
            }
            Err(ClientError::Http { status, body }) => {
                consecutive_failures += 1;
                eprintln!("http error submitting action ({consecutive_failures}): {status}");
                if consecutive_failures >= 5 {
                    return Err(ClientError::Http { status, body });
                }
                skip_sleep = true;
            }
            Err(e @ (ClientError::Transport(_) | ClientError::Parse(_))) => {
                consecutive_failures += 1;
                eprintln!("submit error ({consecutive_failures}): {e}");
                if consecutive_failures >= 5 {
                    return Err(e);
                }
                skip_sleep = true;
            }
        }

        if !skip_sleep {
            thread::sleep(poll_interval);
        }
    }
}

/// Returns true when the round has ended and the bot should stop.
pub fn round_ended(phase: GamePhase) -> bool {
    phase == GamePhase::RoundOver || phase == GamePhase::Finished
}

fn print_scores(view: &PublicGameView) {
    if !view.scores.is_empty() {
        let scores: Vec<String> = view
            .scores
            .iter()
            .map(|s| format!("{}={} (round={})", s.player_id, s.score, s.round_score))
            .collect();
        println!("SCORES: {}", scores.join(", "));
    }
    if !view.winners.is_empty() {
        println!("WINNERS: {}", view.winners.join(", "));
    }
}

fn describe_action(action: &dutch_blitz_protocol::GameAction) -> String {
    use dutch_blitz_protocol::GameAction;
    match action {
        GameAction::PlayToDutch {
            source,
            card_id,
            target_color,
        } => format!("play_to_dutch {source:?} {card_id} -> {target_color:?}").to_lowercase(),
        GameAction::MoveToPost {
            source,
            card_id,
            target_post,
        } => format!("move_to_post {source:?} {card_id} -> post {target_post}").to_lowercase(),
        GameAction::DealWood => "deal_wood".to_string(),
        GameAction::RecycleHand => "recycle_hand".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_ended_matches_terminal_phases() {
        assert!(round_ended(GamePhase::RoundOver));
        assert!(round_ended(GamePhase::Finished));
        assert!(!round_ended(GamePhase::InProgress));
        assert!(!round_ended(GamePhase::Ready));
        assert!(!round_ended(GamePhase::Waiting));
    }

    #[test]
    fn describe_action_covers_variants() {
        use dutch_blitz_protocol::GameAction;
        let a = GameAction::DealWood;
        assert_eq!(describe_action(&a), "deal_wood");
        let b = GameAction::RecycleHand;
        assert_eq!(describe_action(&b), "recycle_hand");
    }
}
