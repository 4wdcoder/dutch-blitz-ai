//! Runner shared by both bot binaries.

use std::thread;
use std::time::Duration;

use dutch_blitz_protocol::{GamePhase, PublicGameView, StartGameResponse};
use uuid::Uuid;

use crate::api::{self, ClientError};
use crate::cli::{Cli, Verbosity};
use crate::policy::{self, Observation};
use crate::render;

/// Runs the bot: join, then play round after round until the game finishes
/// (or until `--rounds N` completed rounds have been played).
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

    let poll_interval = Duration::from_millis(cli.poll_ms.max(100));
    let mut pacer = crate::pacing::Pacer::new(cli.apm, cli.jitter_pct, cli.seed);

    loop {
        let start_outcome = start_round(&server, &game_id, &token)?;
        match start_outcome {
            StartRound::Started(released) => {
                println!(
                    "START: you={} state_version={} started_at={}",
                    released.you, released.state_version, released.started_at
                );
            }
            StartRound::AlreadyStarted => {
                println!("START: already started");
            }
            StartRound::Finished => {
                if let Ok(view) = api::get_view(&server, &game_id) {
                    print_scores(&view);
                }
                return Ok(());
            }
        }

        let (end, view) = play_round(
            &server,
            &game_id,
            &you,
            &token,
            &mut policy,
            &mut pacer,
            &cli,
            poll_interval,
        )?;

        print_scores(&view);

        if matches!(end, RoundEnd::Finished) {
            return Ok(());
        }
        if cli.rounds > 0 && view.round >= cli.rounds {
            return Ok(());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoundEnd {
    RoundOver,
    Finished,
}

enum StartRound {
    Started(StartGameResponse),
    AlreadyStarted,
    Finished,
}

fn start_round(server: &str, game_id: &str, token: &str) -> Result<StartRound, ClientError> {
    loop {
        match api::start_game(server, game_id, token) {
            Ok(released) => return Ok(StartRound::Started(released)),
            Err(err) => match api::error_code(&err).as_deref() {
                Some("already_started") => return Ok(StartRound::AlreadyStarted),
                Some("game_finished") => return Ok(StartRound::Finished),
                Some("start_not_ready") | Some("start_timeout") => {
                    thread::sleep(Duration::from_millis(500));
                    continue;
                }
                _ => return Err(err),
            },
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn play_round<P: crate::policy::Policy>(
    server: &str,
    game_id: &str,
    you: &str,
    token: &str,
    policy: &mut P,
    pacer: &mut crate::pacing::Pacer,
    cli: &Cli,
    poll_interval: Duration,
) -> Result<(RoundEnd, PublicGameView), ClientError> {
    let mut consecutive_failures = 0usize;
    loop {
        let view = match api::get_view(server, game_id) {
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
            let end = if view.phase == GamePhase::Finished {
                RoundEnd::Finished
            } else {
                RoundEnd::RoundOver
            };
            return Ok((end, view));
        }

        let cands = policy::candidates(you, &view, policy.allow_post_to_post());
        let obs = Observation {
            you: you.to_owned(),
            view: view.clone(),
            candidates: cands,
        };
        let action = match policy.choose(&obs).or_else(|| policy::simple::choose(&obs)) {
            Some(a) => a,
            None => {
                if cli.verbosity == Verbosity::Debug {
                    render::board(&view, you);
                }
                thread::sleep(poll_interval);
                continue;
            }
        };

        let action_str = describe_action(&action);
        pacer.pace();
        let action_id = Uuid::new_v4().to_string();
        let result = api::submit_action(server, game_id, token, &action_id, &action);

        render::step(&view, you, &action_str, &result, cli.verbosity);

        let mut skip_sleep = false;
        match result {
            Ok(resp) => {
                if resp.state_version == view.state_version {
                    skip_sleep = true;
                    thread::sleep(Duration::from_millis(50));
                }
            }
            Err(err @ ClientError::Http { status: 409, .. }) => {
                let code = api::error_code(&err).unwrap_or_default();
                if code == "round_over" || code == "game_finished" {
                    let final_view = api::get_view(server, game_id).unwrap_or(view);
                    let end = if code == "game_finished" {
                        RoundEnd::Finished
                    } else {
                        RoundEnd::RoundOver
                    };
                    return Ok((end, final_view));
                }
                consecutive_failures += 1;
                eprintln!("server rejected action ({consecutive_failures}): {code}");
                if consecutive_failures >= 5 {
                    return Err(err);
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
    print!("{}", render::scores_string(view));
    print!("{}", render::winner_string(view));
}

fn describe_action(action: &dutch_blitz_protocol::GameAction) -> String {
    use dutch_blitz_protocol::{ActionSource, GameAction};
    fn source_str(source: &ActionSource) -> String {
        match source {
            ActionSource::Post { index } => format!("post{index}"),
            ActionSource::Blitz => "blitz".to_string(),
            ActionSource::Wood => "wood".to_string(),
        }
    }
    fn card_str(card_id: &str) -> String {
        let parts: Vec<&str> = card_id.split(':').collect();
        if parts.len() >= 2 {
            let color = parts[parts.len() - 2];
            let number = parts[parts.len() - 1];
            let initial = color
                .chars()
                .next()
                .map(|c| c.to_ascii_uppercase())
                .unwrap_or('?');
            format!("{initial}-{number}")
        } else {
            card_id.to_string()
        }
    }
    match action {
        GameAction::PlayToDutch {
            source,
            card_id,
            target_color,
        } => format!(
            "play_to_dutch {} {} -> {}",
            source_str(source),
            card_str(card_id),
            match target_color {
                dutch_blitz_protocol::CardColor::Blue => "blue",
                dutch_blitz_protocol::CardColor::Red => "red",
                dutch_blitz_protocol::CardColor::Yellow => "yellow",
                dutch_blitz_protocol::CardColor::Green => "green",
            }
        ),
        GameAction::MoveToPost {
            source,
            card_id,
            target_post,
        } => format!(
            "move_to_post {} {} -> post {}",
            source_str(source),
            card_str(card_id),
            target_post
        ),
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
        use dutch_blitz_protocol::{ActionSource, CardColor, GameAction};
        let a = GameAction::DealWood;
        assert_eq!(describe_action(&a), "deal_wood");
        let b = GameAction::RecycleHand;
        assert_eq!(describe_action(&b), "recycle_hand");
        let c = GameAction::PlayToDutch {
            source: ActionSource::Post { index: 2 },
            card_id: "p1:red:8".to_string(),
            target_color: CardColor::Red,
        };
        assert_eq!(describe_action(&c), "play_to_dutch post2 R-8 -> red");
        let d = GameAction::MoveToPost {
            source: ActionSource::Blitz,
            card_id: "p1:blue:4".to_string(),
            target_post: 1,
        };
        assert_eq!(describe_action(&d), "move_to_post blitz B-4 -> post 1");
    }
}
