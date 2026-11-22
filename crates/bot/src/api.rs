//! HTTP helpers shared by both bot binaries.

use dutch_blitz_protocol::{
    ErrorResponse, JoinLobbyRequest, JoinLobbyResponse, PublicGameView, StartGameResponse,
};
use serde::de::DeserializeOwned;
use serde::Serialize;

/// Errors produced by the bot HTTP client.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The server returned a non-2xx status.
    #[error("HTTP {status}: {body}")]
    Http {
        /// HTTP status code.
        status: u16,
        /// Response body.
        body: String,
    },
    /// A transport-level failure.
    #[error("transport error: {0}")]
    Transport(String),
    /// A JSON parse failure.
    #[error("parse error: {0}")]
    Parse(String),
}

/// Trims a trailing slash from a server URL.
pub fn normalize_server(server: &str) -> String {
    server.trim_end_matches('/').to_owned()
}

/// Builds the URL for `POST /v1/join`.
pub fn lobby_join_url(server: &str) -> String {
    format!("{}/v1/join", normalize_server(server))
}

/// Builds the URL for the blocking start barrier.
pub fn start_url(server: &str, game_id: &str) -> String {
    format!("{}/v1/games/{}/start", normalize_server(server), game_id)
}

/// Builds the URL for the public game view.
pub fn game_url(server: &str, game_id: &str) -> String {
    format!("{}/v1/games/{}", normalize_server(server), game_id)
}

/// Builds the URL for submitting an action.
pub fn action_url(server: &str, game_id: &str) -> String {
    format!("{}/v1/games/{}/actions", normalize_server(server), game_id)
}

/// Joins the server-configured lobby, retrying transport errors.
pub fn join_lobby(
    server: &str,
    name: &str,
    join_id: &str,
) -> Result<JoinLobbyResponse, ClientError> {
    const JOIN_MAX_ATTEMPTS: usize = 5;
    const JOIN_RETRY_DELAY_MS: u64 = 500;

    let url = lobby_join_url(server);
    let body = JoinLobbyRequest {
        name: name.to_owned(),
        join_id: Some(join_id.to_owned()),
    };

    let mut last_error = None;
    let mut attempts = 0;
    loop {
        if attempts >= JOIN_MAX_ATTEMPTS {
            return Err(
                last_error.unwrap_or_else(|| ClientError::Transport("join failed".to_string()))
            );
        }
        attempts += 1;
        match post_json(&url, &body, None) {
            Ok(response) => return Ok(response),
            Err(ClientError::Transport(message)) => {
                last_error = Some(ClientError::Transport(message));
                std::thread::sleep(std::time::Duration::from_millis(JOIN_RETRY_DELAY_MS));
            }
            Err(error) => return Err(error),
        }
    }
}

/// Calls the blocking start barrier, retrying `start_not_ready`.
pub fn start_game(
    server: &str,
    game_id: &str,
    token: &str,
) -> Result<StartGameResponse, ClientError> {
    const START_RETRY_DELAY_MS: u64 = 500;
    let url = start_url(server, game_id);
    loop {
        match post_empty_with_auth(&url, token) {
            Ok(response) => return Ok(response),
            Err(ClientError::Http { status, body }) => {
                let retry = status == 409
                    && serde_json::from_str::<ErrorResponse>(&body)
                        .map(|parsed| parsed.error.code == "start_not_ready")
                        .unwrap_or(false);
                if retry {
                    std::thread::sleep(std::time::Duration::from_millis(START_RETRY_DELAY_MS));
                    continue;
                }
                return Err(ClientError::Http { status, body });
            }
            Err(error) => return Err(error),
        }
    }
}

/// Fetches the public view for a game.
pub fn get_view(server: &str, game_id: &str) -> Result<PublicGameView, ClientError> {
    get_json(&game_url(server, game_id))
}

/// Submits an action. Returns the parsed response or the error.
pub fn submit_action(
    server: &str,
    game_id: &str,
    token: &str,
    action_id: &str,
    action: &dutch_blitz_protocol::GameAction,
) -> Result<dutch_blitz_protocol::ActionResponse, ClientError> {
    let url = action_url(server, game_id);
    let body = dutch_blitz_protocol::ActionRequest {
        action_id: action_id.to_owned(),
        action: action.clone(),
    };
    post_json(&url, &body, Some(token))
}

fn post_json<T, B>(url: &str, body: &B, token: Option<&str>) -> Result<T, ClientError>
where
    T: DeserializeOwned,
    B: Serialize,
{
    let payload =
        serde_json::to_string(body).map_err(|error| ClientError::Parse(error.to_string()))?;

    let mut request = ureq::post(url)
        .timeout(std::time::Duration::from_secs(60))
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
            let text = response
                .into_string()
                .map_err(|error| ClientError::Transport(error.to_string()))?;
            Err(ClientError::Http {
                status: code,
                body: text,
            })
        }
        Err(error) => Err(ClientError::Transport(error.to_string())),
    }
}

fn post_empty_with_auth<T>(url: &str, token: &str) -> Result<T, ClientError>
where
    T: DeserializeOwned,
{
    let request = ureq::post(url)
        .timeout(std::time::Duration::from_secs(60))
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
            let text = response
                .into_string()
                .map_err(|error| ClientError::Transport(error.to_string()))?;
            Err(ClientError::Http {
                status: code,
                body: text,
            })
        }
        Err(error) => Err(ClientError::Transport(error.to_string())),
    }
}

fn get_json<T>(url: &str) -> Result<T, ClientError>
where
    T: DeserializeOwned,
{
    match ureq::get(url)
        .timeout(std::time::Duration::from_secs(60))
        .call()
    {
        Ok(response) => {
            let text = response
                .into_string()
                .map_err(|error| ClientError::Transport(error.to_string()))?;
            serde_json::from_str(&text)
                .map_err(|error| ClientError::Parse(format!("{error}: {text}")))
        }
        Err(ureq::Error::Status(code, response)) => {
            let text = response
                .into_string()
                .map_err(|error| ClientError::Transport(error.to_string()))?;
            Err(ClientError::Http {
                status: code,
                body: text,
            })
        }
        Err(error) => Err(ClientError::Transport(error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_expected_urls() {
        let server = "http://127.0.0.1:8080";
        assert_eq!(lobby_join_url(server), "http://127.0.0.1:8080/v1/join");
        assert_eq!(
            start_url(server, "g"),
            "http://127.0.0.1:8080/v1/games/g/start"
        );
        assert_eq!(game_url(server, "g"), "http://127.0.0.1:8080/v1/games/g");
        assert_eq!(
            action_url(server, "g"),
            "http://127.0.0.1:8080/v1/games/g/actions"
        );
        assert_eq!(normalize_server("http://x/"), "http://x");
    }
}
