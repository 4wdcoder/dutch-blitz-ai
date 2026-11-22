//! Runner shared by both bot binaries.

use std::thread;
use std::time::Duration;

use dutch_blitz_protocol::{GamePhase, PublicGameView};

use crate::api::{self, ClientError};
use crate::cli::Cli;

/// Runs the bot: join, start, poll until the round ends.
pub fn run(cli: Cli) -> Result<(), ClientError> {
    let server = api::normalize_server(&cli.server);
    let join_id = cli.resolved_join_id();

    // Join the server-configured lobby.
    let joined = api::join_lobby(&server, &cli.name, &join_id)?;
    println!(
        "JOINED: game_id={} player_id={} seat={} deck_design={:?}",
        joined.game_id, joined.player_id, joined.seat, joined.deck_design
    );

    let game_id = joined.game_id;
    let token = joined.player_token;

    // Blocking start barrier.
    let released = api::start_game(&server, &game_id, &token)?;
    println!(
        "START: you={} state_version={} started_at={}",
        released.you, released.state_version, released.started_at
    );

    // Poll until the round ends.
    let poll_interval = Duration::from_millis(cli.poll_ms.max(100));
    let mut consecutive_failures = 0usize;
    loop {
        match api::get_view(&server, &game_id) {
            Ok(view) => {
                consecutive_failures = 0;
                if round_ended(view.phase) {
                    print_scores(&view);
                    return Ok(());
                }
                if !cli.quiet {
                    crate::render::board(&view, &joined.player_id);
                }
                println!(
                    "POLL: state_version={} phase={:?} round={}",
                    view.state_version, view.phase, view.round
                );
            }
            Err(error) => {
                consecutive_failures += 1;
                eprintln!("poll error ({consecutive_failures}): {error}");
                if consecutive_failures >= 5 {
                    return Err(error);
                }
            }
        }
        thread::sleep(poll_interval);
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
}
