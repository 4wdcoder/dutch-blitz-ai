//! Print-only test client for a Dutch Blitz game.
//!
//! The client never submits gameplay actions. It joins the server-configured
//! lobby with a single call, calls the start barrier, and then polls and prints
//! the public view for its player.

use std::thread;
use std::time::Duration;

use clap::Parser;
use dutch_blitz_protocol::{
    ErrorResponse, JoinLobbyRequest, JoinLobbyResponse, PlayerScoreView, PublicGameView,
    StartGameResponse,
};
use serde::Serialize;
use uuid::Uuid;

/// Print-only Dutch Blitz test client.
#[derive(Debug, Parser)]
#[command(name = "dutch-blitz-test-client", version, about)]
struct Cli {
    /// Base URL of the Dutch Blitz server.
    #[arg(long, default_value = "http://127.0.0.1:8080")]
    server: String,

    /// Display name used when joining.
    #[arg(long)]
    name: String,

    /// Polling interval in milliseconds.
    #[arg(long, default_value_t = 1000)]
    poll_ms: u64,
}

#[derive(Debug)]
enum ClientError {
    Http(u16, String),
    Transport(String),
    Parse(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(status, body) => write!(f, "HTTP {status}: {body}"),
            Self::Transport(message) => write!(f, "transport error: {message}"),
            Self::Parse(message) => write!(f, "parse error: {message}"),
        }
    }
}

impl std::error::Error for ClientError {}

fn main() {
    let cli = Cli::parse();
    if let Err(error) = run(cli) {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<(), ClientError> {
    let server = normalize_server(&cli.server);

    const JOIN_MAX_ATTEMPTS: usize = 5;
    const JOIN_RETRY_DELAY_MS: u64 = 500;

    // Join the server-configured lobby in one call. A generated join_id makes
    // the request safe to retry after a dropped response.
    let join_id = Uuid::new_v4().to_string();
    let join_url = lobby_join_url(&server);

    let request_body = JoinLobbyRequest {
        name: cli.name.clone(),
        join_id: Some(join_id.clone()),
    };

    // Retry the join on transport failures, reusing the same join_id so the
    // server returns the original credentials instead of creating a new seat.
    let mut last_error = None;
    let mut attempts = 0;
    let joined: JoinLobbyResponse = loop {
        if attempts >= JOIN_MAX_ATTEMPTS {
            return Err(
                last_error.unwrap_or_else(|| ClientError::Transport("join failed".to_string()))
            );
        }
        attempts += 1;
        match post_json(&join_url, &request_body, None) {
            Ok(response) => break response,
            Err(ClientError::Transport(message)) => {
                last_error = Some(ClientError::Transport(message));
                thread::sleep(Duration::from_millis(JOIN_RETRY_DELAY_MS));
                continue;
            }
            Err(error) => return Err(error),
        }
    };
    println!("joined game: {}", joined.game_id);
    println!("join_id: {join_id}");
    print_join(&joined);

    let game_id = joined.game_id;
    let player_id = joined.player_id;
    let token = joined.player_token;

    // Call the blocking start barrier. Retry while the roster is still filling
    // so clients launched at different times can converge on the same barrier.
    let start_url = start_url(&server, &game_id);
    let released: StartGameResponse = loop {
        match post_empty_with_auth(&start_url, &token) {
            Ok(response) => break response,
            Err(ClientError::Http(status, body)) => {
                let retry = status == 409
                    && serde_json::from_str::<ErrorResponse>(&body)
                        .map(|parsed| {
                            parsed.error.code == "start_not_ready"
                                || parsed.error.code == "start_timeout"
                        })
                        .unwrap_or(false);
                if retry {
                    thread::sleep(Duration::from_millis(500));
                    continue;
                }
                return Err(ClientError::Http(status, body));
            }
            Err(error) => return Err(error),
        }
    };
    println!(
        "start barrier released: you={} state_version={} started_at={}",
        released.you, released.state_version, released.started_at
    );
    print_view(&released.view, &player_id);

    // Poll and print the public view. Runs until interrupted (Ctrl+C). After a
    // round ends, re-register for the next start barrier so this client stays
    // a participant in multi-round games; once the game is finished, stop
    // trying to start new rounds.
    const MIN_POLL_MS: u64 = 100;
    let poll_interval = Duration::from_millis(cli.poll_ms.max(MIN_POLL_MS));
    let mut finished = false;
    loop {
        let url = game_url(&server, &game_id);
        match get_json::<PublicGameView>(&url) {
            Ok(view) => {
                print_view(&view, &player_id);
                if !finished && view.phase == dutch_blitz_protocol::GamePhase::RoundOver {
                    let resp = call_start(&server, &game_id, &token);
                    match resp {
                        Ok(released) => {
                            println!(
                                "start barrier released: you={} state_version={} started_at={}",
                                released.you, released.state_version, released.started_at
                            );
                            print_view(&released.view, &player_id);
                        }
                        Err(ClientError::Http(_status, body)) => {
                            let code = serde_json::from_str::<ErrorResponse>(&body)
                                .map(|e| e.error.code)
                                .unwrap_or_default();
                            if code == "game_finished" {
                                finished = true;
                            } else if code != "already_started" {
                                eprintln!("start error: {code}");
                            }
                        }
                        Err(error) => eprintln!("start error: {error}"),
                    }
                } else if view.phase == dutch_blitz_protocol::GamePhase::Finished {
                    finished = true;
                }
            }
            Err(error) => eprintln!("poll error: {error}"),
        }
        thread::sleep(poll_interval);
    }
}

fn call_start(server: &str, game_id: &str, token: &str) -> Result<StartGameResponse, ClientError> {
    let start_url = start_url(server, game_id);
    loop {
        match post_empty_with_auth(&start_url, token) {
            Ok(response) => return Ok(response),
            Err(ClientError::Http(status, body)) => {
                let retry = status == 409
                    && serde_json::from_str::<ErrorResponse>(&body)
                        .map(|parsed| {
                            parsed.error.code == "start_not_ready"
                                || parsed.error.code == "start_timeout"
                        })
                        .unwrap_or(false);
                if retry {
                    thread::sleep(Duration::from_millis(500));
                    continue;
                }
                return Err(ClientError::Http(status, body));
            }
            Err(error) => return Err(error),
        }
    }
}

fn print_join(joined: &JoinLobbyResponse) {
    println!(
        "JOINED: game_id={} player_id={} seat={} deck_design={:?}",
        joined.game_id, joined.player_id, joined.seat, joined.deck_design
    );
}

fn print_view(view: &PublicGameView, you: &str) {
    println!(
        "=== state_version={} phase={:?} round={} started_at={} ===",
        view.state_version,
        view.phase,
        view.round,
        view.started_at.as_deref().unwrap_or("-")
    );

    if let Some(me) = view.players.iter().find(|player| player.player_id == you) {
        println!(
            "YOU: player_id={} name={} seat={} deck={:?} hand={} blitz={} ({}) wood={} ({}) posts=[{}]",
            me.player_id,
            me.name,
            me.seat,
            me.deck_design,
            me.hand_count,
            me.blitz_count,
            card_str(&me.blitz_top),
            me.wood_count,
            card_str(&me.wood_top),
            post_summary(&me.post_piles)
        );
    }

    println!("PLAYERS:");
    for player in &view.players {
        println!(
            "  {} {} seat={} {:?} hand={} blitz={} ({}) wood={} ({}) posts=[{}]",
            player.player_id,
            player.name,
            player.seat,
            player.deck_design,
            player.hand_count,
            player.blitz_count,
            card_str(&player.blitz_top),
            player.wood_count,
            card_str(&player.wood_top),
            post_summary(&player.post_piles)
        );
    }

    println!(
        "DUTCH: B:{} R:{} Y:{} G:{}",
        dutch_summary(&view.dutch_piles.blue),
        dutch_summary(&view.dutch_piles.red),
        dutch_summary(&view.dutch_piles.yellow),
        dutch_summary(&view.dutch_piles.green)
    );

    if !view.scores.is_empty() {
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
        for score in ordered {
            let name = view.player_name(&score.player_id);
            println!("SCORES: {name}:{} => {}", score.round_score, score.score);
        }
    }

    if let Some(blitzer) = &view.blitzer {
        println!("BLITZER: {}", view.player_name(blitzer));
    }
    if !view.winners.is_empty() {
        let names: Vec<String> = view.winners.iter().map(|w| view.player_name(w)).collect();
        println!("WINNER: {}", names.join(" & "));
    }
}

fn dutch_summary(piles: &[dutch_blitz_protocol::DutchPileView]) -> String {
    if piles.is_empty() {
        return "-".to_string();
    }
    piles
        .iter()
        .map(|pile| match pile.top {
            Some(top) if pile.complete => format!("{top}*"),
            Some(top) => top.to_string(),
            None => "-".to_string(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn color_initial(color: &dutch_blitz_protocol::CardColor) -> char {
    match color {
        dutch_blitz_protocol::CardColor::Blue => 'B',
        dutch_blitz_protocol::CardColor::Red => 'R',
        dutch_blitz_protocol::CardColor::Yellow => 'Y',
        dutch_blitz_protocol::CardColor::Green => 'G',
    }
}

fn card_str(card: &Option<dutch_blitz_protocol::PublicCard>) -> String {
    match card {
        Some(card) => format!("{}-{}", color_initial(&card.color), card.number),
        None => "-".to_string(),
    }
}

fn post_summary(piles: &[Vec<dutch_blitz_protocol::PublicCard>]) -> String {
    piles
        .iter()
        .map(|pile| match pile.last() {
            Some(card) => format!("{}:{}", pile.len(), card_short(card)),
            None => "0:-".to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn card_short(card: &dutch_blitz_protocol::PublicCard) -> String {
    format!("{}-{}", color_initial(&card.color), card.number)
}

// ---------------------------------------------------------------------------
// URL helpers
// ---------------------------------------------------------------------------

fn normalize_server(server: &str) -> String {
    server.trim_end_matches('/').to_owned()
}

fn lobby_join_url(server: &str) -> String {
    format!("{}/v1/join", normalize_server(server))
}

fn start_url(server: &str, game_id: &str) -> String {
    format!("{}/v1/games/{}/start", normalize_server(server), game_id)
}

fn game_url(server: &str, game_id: &str) -> String {
    format!("{}/v1/games/{}", normalize_server(server), game_id)
}

// ---------------------------------------------------------------------------
// HTTP helpers
// ---------------------------------------------------------------------------

fn post_json<T, B>(url: &str, body: &B, token: Option<&str>) -> Result<T, ClientError>
where
    T: serde::de::DeserializeOwned,
    B: Serialize,
{
    let payload =
        serde_json::to_string(body).map_err(|error| ClientError::Parse(error.to_string()))?;

    let mut request = ureq::post(url)
        .timeout(Duration::from_secs(60))
        .set("content-type", "application/json");
    if let Some(token) = token {
        request = request.set("authorization", &format!("Bearer {token}"));
    }

    match request.send_string(&payload) {
        Ok(response) => {
            let text = response
                .into_string()
                .map_err(|error| ClientError::Transport(error.to_string()))?;
            serde_json::from_str(&text)
                .map_err(|error| ClientError::Parse(format!("{error}: {text}")))
        }
        Err(ureq::Error::Status(code, response)) => {
            let text = response.into_string().unwrap_or_default();
            Err(ClientError::Http(code, text))
        }
        Err(error) => Err(ClientError::Transport(error.to_string())),
    }
}

fn post_empty_with_auth<T>(url: &str, token: &str) -> Result<T, ClientError>
where
    T: serde::de::DeserializeOwned,
{
    let request = ureq::post(url)
        .timeout(Duration::from_secs(60))
        .set("authorization", &format!("Bearer {token}"));
    match request.call() {
        Ok(response) => {
            let text = response
                .into_string()
                .map_err(|error| ClientError::Transport(error.to_string()))?;
            serde_json::from_str(&text)
                .map_err(|error| ClientError::Parse(format!("{error}: {text}")))
        }
        Err(ureq::Error::Status(code, response)) => {
            let text = response.into_string().unwrap_or_default();
            Err(ClientError::Http(code, text))
        }
        Err(error) => Err(ClientError::Transport(error.to_string())),
    }
}

fn get_json<T>(url: &str) -> Result<T, ClientError>
where
    T: serde::de::DeserializeOwned,
{
    match ureq::get(url).timeout(Duration::from_secs(60)).call() {
        Ok(response) => {
            let text = response
                .into_string()
                .map_err(|error| ClientError::Transport(error.to_string()))?;
            serde_json::from_str(&text)
                .map_err(|error| ClientError::Parse(format!("{error}: {text}")))
        }
        Err(ureq::Error::Status(code, response)) => {
            let text = response.into_string().unwrap_or_default();
            Err(ClientError::Http(code, text))
        }
        Err(error) => Err(ClientError::Transport(error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_trailing_slash() {
        assert_eq!(
            normalize_server("http://127.0.0.1:8080/"),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            normalize_server("http://127.0.0.1:8080"),
            "http://127.0.0.1:8080"
        );
    }

    #[test]
    fn builds_expected_urls() {
        let server = "http://127.0.0.1:8080";
        assert_eq!(lobby_join_url(server), "http://127.0.0.1:8080/v1/join");
        assert_eq!(
            start_url(server, "abc"),
            "http://127.0.0.1:8080/v1/games/abc/start"
        );
        assert_eq!(
            game_url(server, "abc"),
            "http://127.0.0.1:8080/v1/games/abc"
        );
    }

    #[test]
    fn rejects_missing_name() {
        // The client requires --name; clap enforces it.
        let result = Cli::try_parse_from(["dutch-blitz-test-client"]);
        assert!(result.is_err());
    }

    #[test]
    fn rejects_removed_flags() {
        for args in [
            vec!["dutch-blitz-test-client", "--name", "Alice", "--create"],
            vec!["dutch-blitz-test-client", "--name", "Alice", "--join", "g"],
            vec![
                "dutch-blitz-test-client",
                "--name",
                "Alice",
                "--players",
                "4",
            ],
            vec![
                "dutch-blitz-test-client",
                "--name",
                "Alice",
                "--target-score",
                "50",
            ],
            vec!["dutch-blitz-test-client", "--name", "Alice", "--seed", "1"],
        ] {
            let result = Cli::try_parse_from(args);
            assert!(result.is_err(), "removed flag should be rejected");
        }
    }
}
