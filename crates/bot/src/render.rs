//! Console rendering for bot sessions.

use crate::cli::Verbosity;
use dutch_blitz_protocol::{CardColor, PlayerScoreView, PublicCard, PublicGameView};
use std::fmt::Write as _;

/// Renders the full public board state for `you` into a string.
pub fn board_string(view: &PublicGameView, you: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "===== state_version={} phase={:?} round={} target={} =====",
        view.state_version, view.phase, view.round, view.target_score
    );

    let dutch = &view.dutch_piles;
    let _ = writeln!(
        out,
        "DUTCH: B:{} R:{} Y:{} G:{}",
        color_tops(&dutch.blue),
        color_tops(&dutch.red),
        color_tops(&dutch.yellow),
        color_tops(&dutch.green),
    );

    let _ = writeln!(out, "PLAYERS:");
    for player in &view.players {
        let you_marker = if player.player_id == you {
            " (you)"
        } else {
            ""
        };
        let score_entry = view.scores.iter().find(|s| s.player_id == player.player_id);
        let overall = score_entry.map(|s| s.score).unwrap_or(0);
        let round_score = score_entry.map(|s| s.round_score).unwrap_or(0);
        let _ = writeln!(
            out,
            "  {}{}: round {}, score {} (+{}) | blitz {} ({}) wood {} ({}) hand {} posts [{}]",
            player.name,
            you_marker,
            view.round,
            overall,
            round_score,
            player.blitz_count,
            card_str(&player.blitz_top),
            player.wood_count,
            card_str(&player.wood_top),
            player.hand_count,
            post_summary(&player.post_piles),
        );
    }

    if let Some(blitzer) = &view.blitzer {
        let _ = writeln!(out, "BLITZER: {}", view.player_name(blitzer));
    }
    if !view.winners.is_empty() {
        let names: Vec<String> = view.winners.iter().map(|w| view.player_name(w)).collect();
        let _ = writeln!(out, "WINNERS: {}", names.join(", "));
    }
    out
}

/// Prints the full public board state for `you`.
pub fn board(view: &PublicGameView, you: &str) {
    print!("{}", board_string(view, you));
}

/// Renders per-player scores, one line per score, ordered by seat.
pub fn scores_string(view: &PublicGameView) -> String {
    let mut ordered: Vec<&PlayerScoreView> = view.scores.iter().collect();
    ordered.sort_by(|a, b| {
        let seat_a = view
            .players
            .iter()
            .find(|p| p.player_id == a.player_id)
            .map(|p| p.seat);
        let seat_b = view
            .players
            .iter()
            .find(|p| p.player_id == b.player_id)
            .map(|p| p.seat);
        match (seat_a, seat_b) {
            (Some(sa), Some(sb)) => sa.cmp(&sb),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.player_id.cmp(&b.player_id),
        }
    });

    let mut out = String::new();
    for score in ordered {
        let name = view.player_name(&score.player_id);
        let _ = writeln!(
            out,
            "SCORES: {name}:{} => {}",
            score.round_score, score.score
        );
    }
    out
}

/// Renders the winner line, or an empty string when there are no winners.
pub fn winner_string(view: &PublicGameView) -> String {
    if view.winners.is_empty() {
        return String::new();
    }
    let names: Vec<String> = view.winners.iter().map(|w| view.player_name(w)).collect();
    format!("WINNER: {}\n", names.join(" & "))
}

/// Returns the action line.
pub fn action_line_string(action: &str) -> String {
    format!("ACTION {action}\n")
}

/// Prints the chosen action line.
pub fn action_line(action: &str) {
    print!("{}", action_line_string(action));
}

/// Returns a one-line server summary string.
pub fn server_summary_string(summary: &str) -> String {
    format!("SERVER: {summary}\n")
}

/// Prints a one-line server summary.
pub fn server_line(summary: &str) {
    print!("{}", server_summary_string(summary));
}

/// Builds the applied/no-op/error summary text.
pub fn server_outcome_string(
    state_before: u64,
    result: &Result<dutch_blitz_protocol::ActionResponse, crate::api::ClientError>,
) -> String {
    match result {
        Ok(resp) => {
            if resp.state_version == state_before {
                format!("SERVER: no-op state_version={}\n", resp.state_version)
            } else {
                format!("SERVER: applied state_version={}\n", resp.state_version)
            }
        }
        Err(err) => {
            let code = match err {
                crate::api::ClientError::Http { .. } => {
                    crate::api::error_code(err).unwrap_or_else(|| "http_error".to_string())
                }
                crate::api::ClientError::Transport(_) => "transport_error".to_string(),
                crate::api::ClientError::Parse(_) => "parse_error".to_string(),
            };
            if matches!(code.as_str(), "round_over" | "game_finished") {
                format!("SERVER: {code}\n")
            } else {
                format!("SERVER: error {code}\n")
            }
        }
    }
}

/// Prints the applied/no-op/error summary.
pub fn server_outcome(
    state_before: u64,
    result: &Result<dutch_blitz_protocol::ActionResponse, crate::api::ClientError>,
) {
    print!("{}", server_outcome_string(state_before, result));
}

/// Renders the Dutch-piles line.
pub fn dutch_line(view: &PublicGameView) -> String {
    let dutch = &view.dutch_piles;
    format!(
        "DUTCH: B:{} R:{} Y:{} G:{}",
        color_tops(&dutch.blue),
        color_tops(&dutch.red),
        color_tops(&dutch.yellow),
        color_tops(&dutch.green),
    )
}

/// Renders the acting bot's own state line.
pub fn own_state_line(view: &PublicGameView, you: &str) -> String {
    match view.players.iter().find(|p| p.player_id == you) {
        Some(player) => {
            let overall = view
                .scores
                .iter()
                .find(|s| s.player_id == player.player_id)
                .map(|s| s.score)
                .unwrap_or(0);
            let round_score = view
                .scores
                .iter()
                .find(|s| s.player_id == player.player_id)
                .map(|s| s.round_score)
                .unwrap_or(0);
            format!(
                "{} (you): round {}, score {} (+{}) | blitz {} ({}) wood {} ({}) hand {} posts [{}]",
                player.name,
                view.round,
                overall,
                round_score,
                player.blitz_count,
                card_str(&player.blitz_top),
                player.wood_count,
                card_str(&player.wood_top),
                player.hand_count,
                post_summary(&player.post_piles),
            )
        }
        None => String::new(),
    }
}

/// Renders the full step (current board, action, resulting board, server summary) into a string.
pub fn step_string(
    current: &PublicGameView,
    you: &str,
    action: &str,
    result: &Result<dutch_blitz_protocol::ActionResponse, crate::api::ClientError>,
    verbosity: Verbosity,
) -> String {
    let summary = server_outcome_string(current.state_version, result);
    let summary = summary.trim_end_matches('\n');
    match verbosity {
        Verbosity::Debug => {
            let mut out = String::new();
            out.push_str(&board_string(current, you));
            out.push_str(&action_line_string(action));
            if let Ok(resp) = result {
                out.push_str(&board_string(&resp.view, you));
            }
            out.push_str(&server_outcome_string(current.state_version, result));
            out
        }
        Verbosity::Normal => {
            let mut out = String::new();
            out.push_str(&dutch_line(current));
            out.push('\n');
            let own = own_state_line(current, you);
            if !own.is_empty() {
                out.push_str(&own);
                out.push('\n');
            }
            out.push_str(&format!("ACTION {} | {}\n", action, summary));
            out
        }
        Verbosity::Quiet => {
            format!("ACTION {} | {}\n", action, summary)
        }
    }
}

/// Convenience: prints current board, action, resulting board, and server summary.
pub fn step(
    current: &PublicGameView,
    you: &str,
    action: &str,
    result: &Result<dutch_blitz_protocol::ActionResponse, crate::api::ClientError>,
    verbosity: Verbosity,
) {
    print!("{}", step_string(current, you, action, result, verbosity));
}

fn color_initial(color: &CardColor) -> char {
    match color {
        CardColor::Blue => 'B',
        CardColor::Red => 'R',
        CardColor::Yellow => 'Y',
        CardColor::Green => 'G',
    }
}

fn card_str(card: &Option<PublicCard>) -> String {
    match card {
        Some(card) => format!("{}-{}", color_initial(&card.color), card.number),
        None => "-".to_string(),
    }
}

fn post_summary(piles: &[Vec<PublicCard>]) -> String {
    piles
        .iter()
        .map(|pile| match pile.last() {
            Some(card) => format!("{}:{}", pile.len(), card_short(card)),
            None => "0:-".to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn card_short(card: &PublicCard) -> String {
    format!("{}-{}", color_initial(&card.color), card.number)
}

fn color_tops(piles: &[dutch_blitz_protocol::DutchPileView]) -> String {
    if piles.is_empty() {
        return "-".to_string();
    }
    piles
        .iter()
        .map(|pile| {
            let top = pile
                .top
                .map(|n| n.to_string())
                .unwrap_or_else(|| "-".to_string());
            if pile.complete {
                format!("{top}*")
            } else {
                top
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ClientError;
    use dutch_blitz_protocol::{
        ActionResponse, CardColor, DeckDesign, DutchPileView, DutchPilesView, GamePhase,
        PlayerView, PublicCard, PublicGameView,
    };

    fn sample_view() -> PublicGameView {
        let mut view = PublicGameView::waiting("g-1", 75);
        view.phase = GamePhase::InProgress;
        view.round = 1;
        view.state_version = 42;
        view.dutch_piles = DutchPilesView {
            blue: vec![DutchPileView {
                cards: vec![],
                top: Some(5),
                complete: false,
            }],
            red: vec![],
            yellow: vec![],
            green: vec![],
        };
        view.players = vec![PlayerView {
            player_id: "p1".to_string(),
            name: "Alice".to_string(),
            seat: 0,
            deck_design: DeckDesign::Pump,
            post_piles: vec![vec![]],
            blitz_count: 8,
            blitz_top: Some(PublicCard {
                id: "p1:blue:4".to_string(),
                owner: "p1".to_string(),
                color: CardColor::Blue,
                number: 4,
            }),
            wood_count: 6,
            wood_top: None,
            hand_count: 9,
        }];
        view.scores = vec![PlayerScoreView {
            player_id: "p1".to_string(),
            name: "Alice".to_string(),
            score: 10,
            round_score: 3,
        }];
        view
    }

    #[test]
    fn board_contains_key_substrings() {
        let view = sample_view();
        let rendered = board_string(&view, "p1");
        assert!(rendered.contains("state_version=42"));
        assert!(rendered.contains("blitz 8"));
        assert!(rendered.contains("B:5"));
        assert!(rendered.contains("score 10 (+3)"));
        assert!(rendered.contains("Alice (you): round 1, score 10 (+3)"));
        assert!(rendered.contains("B-4"));
    }

    #[test]
    fn scores_string_uuid_absent() {
        let mut view = sample_view();
        // add a second score whose player_id is a UUID but name resolves via player
        view.players.push(PlayerView {
            player_id: "11111111-2222-3333-4444-555555555555".to_string(),
            name: "Bob".to_string(),
            seat: 1,
            deck_design: DeckDesign::Carriage,
            post_piles: vec![],
            blitz_count: 0,
            blitz_top: None,
            wood_count: 0,
            wood_top: None,
            hand_count: 0,
        });
        view.scores.push(PlayerScoreView {
            player_id: "11111111-2222-3333-4444-555555555555".to_string(),
            name: String::new(),
            score: 5,
            round_score: 1,
        });
        let out = scores_string(&view);
        assert!(!out.contains("11111111-2222-3333-4444-555555555555"));
        assert!(out.contains("Bob"));
    }

    #[test]
    fn scores_string_alice_bob_present() {
        let mut view = sample_view();
        view.players.push(PlayerView {
            player_id: "p2".to_string(),
            name: "Bob".to_string(),
            seat: 1,
            deck_design: DeckDesign::Carriage,
            post_piles: vec![],
            blitz_count: 0,
            blitz_top: None,
            wood_count: 0,
            wood_top: None,
            hand_count: 0,
        });
        view.scores.push(PlayerScoreView {
            player_id: "p2".to_string(),
            name: "Bob".to_string(),
            score: 7,
            round_score: 2,
        });
        let out = scores_string(&view);
        assert!(out.contains("Alice"));
        assert!(out.contains("Bob"));
    }

    #[test]
    fn winner_string_multi_join() {
        let mut view = sample_view();
        view.players.push(PlayerView {
            player_id: "p2".to_string(),
            name: "Bob".to_string(),
            seat: 1,
            deck_design: DeckDesign::Carriage,
            post_piles: vec![],
            blitz_count: 0,
            blitz_top: None,
            wood_count: 0,
            wood_top: None,
            hand_count: 0,
        });
        view.winners = vec!["p1".to_string(), "p2".to_string()];
        let out = winner_string(&view);
        assert_eq!(out, "WINNER: Alice & Bob\n");
    }

    #[test]
    fn scores_string_seat_fallback() {
        let mut view = sample_view();
        // empty names -> seat fallback
        view.players[0].name = String::new();
        view.scores[0].name = String::new();
        let out = scores_string(&view);
        assert!(out.contains("seat 0"));
    }

    #[test]
    fn step_ordering_and_verbosity() {
        let view = sample_view();
        let mut result_view = sample_view();
        result_view.state_version = 43;
        let result = Ok(ActionResponse {
            state_version: 43,
            view: std::sync::Arc::new(result_view),
        });
        let debug = step_string(
            &view,
            "p1",
            "play_to_dutch blitz p1:blue:4 -> blue",
            &result,
            Verbosity::Debug,
        );
        let pos_board1 = debug.find("state_version=42").unwrap();
        let pos_action = debug.find("ACTION ").unwrap();
        let pos_board2 = debug.find("===== state_version=43").unwrap();
        let pos_server = debug.find("SERVER: applied").unwrap();
        assert!(pos_board1 < pos_action);
        assert!(pos_action < pos_board2);
        assert!(pos_board2 < pos_server);

        let normal = step_string(&view, "p1", "x", &result, Verbosity::Normal);
        assert!(!normal.contains("====="));
        assert!(normal.contains("DUTCH:"));
        assert!(normal.contains("ACTION x | SERVER: applied"));

        let quiet = step_string(&view, "p1", "x", &result, Verbosity::Quiet);
        assert!(!quiet.contains("====="));
        assert!(!quiet.contains("DUTCH:"));
        assert!(quiet.contains("ACTION x | SERVER: applied"));
    }

    #[test]
    fn server_outcome_noop_and_error() {
        let noop_view = sample_view();
        let noop = Ok(ActionResponse {
            state_version: 42,
            view: std::sync::Arc::new(noop_view),
        });
        let s = server_outcome_string(42, &noop);
        assert!(s.contains("no-op state_version=42"));

        let err = Err(ClientError::Http {
            status: 409,
            body: "{\"error\":{\"code\":\"round_over\",\"message\":\"x\"}}".to_string(),
        });
        let s = server_outcome_string(42, &err);
        assert!(s.contains("SERVER: round_over"));

        let gf = Err(ClientError::Http {
            status: 409,
            body: "{\"error\":{\"code\":\"game_finished\",\"message\":\"x\"}}".to_string(),
        });
        let s = server_outcome_string(42, &gf);
        assert!(s.contains("SERVER: game_finished"));

        let other = Err(ClientError::Http {
            status: 409,
            body: "{\"error\":{\"code\":\"invalid_move\",\"message\":\"x\"}}".to_string(),
        });
        let s = server_outcome_string(42, &other);
        assert!(s.contains("SERVER: error invalid_move"));

        let parse_err = Err(ClientError::Parse("bad".to_string()));
        let s = server_outcome_string(42, &parse_err);
        assert!(s.contains("SERVER: error parse_error"));
    }
}
