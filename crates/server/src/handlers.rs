//! HTTP handlers.

use std::sync::Arc;

use axum::{
    extract::{rejection::JsonRejection, Path, Query, State},
    http::{header::AUTHORIZATION, HeaderMap, Method, StatusCode, Uri},
    Json,
};
use dutch_blitz_core::{GameConfig, DEFAULT_TARGET_SCORE};
use dutch_blitz_protocol::{
    ActionRequest, ActionResponse, CreateGameRequest, CreateGameResponse, DerivedConfig, GamePhase,
    HealthResponse, HealthStatus, JoinGameRequest, JoinGameResponse, JoinLobbyRequest,
    JoinLobbyResponse, MeResponse, PublicGameView, StartGameResponse,
};
use uuid::Uuid;

use crate::{
    app::AppState,
    config::ServerConfig,
    error::ApiError,
    game::{ActionError, ActivityEvent, JoinError, StartError},
    registry::StoredGame,
};

/// Returns service liveness.
pub async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: HealthStatus::Ok,
    })
}

/// Creates a game in the in-memory registry.
pub async fn create_game(
    State(state): State<AppState>,
    request: Result<Json<CreateGameRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<CreateGameResponse>), ApiError> {
    let request = request
        .map_err(|rejection| ApiError::bad_request(rejection.to_string()))?
        .0;

    let validated = GameConfig::new(
        request.player_count,
        request.target_score.unwrap_or(DEFAULT_TARGET_SCORE),
        None,
    )
    .map_err(|error| ApiError::bad_request(error.to_string()))?;

    let (seed, seed_source) = resolve_seed(&request, state.config());
    let config = GameConfig::new(
        validated.player_count().get(),
        validated.target_score(),
        Some(seed),
    )
    .map(|config| config.with_post_refill(state.config().post_refill()))
    .map_err(|error| ApiError::bad_request(error.to_string()))?;

    let record = state
        .registry()
        .create(config, Some(state.config().stall_grace()));
    let config = record.config();

    tracing::info!(
        game_id = %record.game_id(),
        player_count = config.player_count().get(),
        target_score = config.target_score(),
        post_piles = config.post_piles(),
        seed_source,
        "game created"
    );

    let response = CreateGameResponse {
        game_id: record.game_id().to_string(),
        status: GamePhase::Waiting,
        config: DerivedConfig {
            player_count: config.player_count().get(),
            target_score: config.target_score(),
            post_piles: config.post_piles(),
            redeal_threshold: config.redeal_threshold(),
        },
    };

    Ok((StatusCode::CREATED, Json(response)))
}

/// Joins the server-configured lobby, creating it on the first call.
///
/// The lobby is created lazily from the server configuration and reused while
/// it is still waiting for players; full or started lobbies are not reused.
pub async fn join_lobby(
    State(state): State<AppState>,
    request: Result<Json<JoinLobbyRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<JoinLobbyResponse>), ApiError> {
    let mut request = request
        .map_err(|rejection| ApiError::bad_request(rejection.to_string()))?
        .0;

    let lobby_handle = state.lobby();
    let mut lobby_guard = lobby_handle.lock().await;

    // Pick the lobby to join. Reuse it only while it is still waiting for
    // players; a finished game yields a fresh lobby, and any other phase
    // (ready / in progress / between rounds) is left alone so the join below
    // surfaces the appropriate game_full / not_accepting_players error.
    let game_id = match *lobby_guard {
        Some(id) => match state.registry().get_slot(id) {
            Some(slot) if slot.phase() == GamePhase::Waiting => id,
            Some(slot) if slot.phase() == GamePhase::Finished => {
                let new_id = create_implicit_lobby(&state)?;
                *lobby_guard = Some(new_id);
                new_id
            }
            Some(_) => id,
            None => {
                let new_id = create_implicit_lobby(&state)?;
                *lobby_guard = Some(new_id);
                new_id
            }
        },
        None => {
            let new_id = create_implicit_lobby(&state)?;
            *lobby_guard = Some(new_id);
            new_id
        }
    };

    let slot = state
        .registry()
        .get_slot(game_id)
        .ok_or_else(|| ApiError::internal("lobby game was not found"))?;

    // Idempotent retry handling (ticket 19).
    if let Some(join_id) = request.join_id.as_ref() {
        if let Some((cached_name, cached_outcome)) = slot.join_id_lookup(join_id) {
            if cached_name == request.name {
                return Ok((
                    StatusCode::CREATED,
                    Json(JoinLobbyResponse {
                        game_id: game_id.to_string(),
                        player_id: cached_outcome.player_id.to_string(),
                        player_token: cached_outcome.token.to_string(),
                        seat: cached_outcome.seat,
                        deck_design: cached_outcome.deck_design,
                    }),
                ));
            }
            return Err(ApiError::join_id_conflict(
                "join_id was already used with a different name",
            ));
        }
    }

    match slot.join(request.name.clone()) {
        Ok(outcome) => {
            if let Some(join_id) = request.join_id.take() {
                slot.join_id_store(join_id, request.name, outcome);
            }
            tracing::info!(
                game_id = %game_id,
                player_id = %outcome.player_id,
                seat = outcome.seat,
                deck_design = ?outcome.deck_design,
                "player joined implicit lobby"
            );
            Ok((
                StatusCode::CREATED,
                Json(JoinLobbyResponse {
                    game_id: game_id.to_string(),
                    player_id: outcome.player_id.to_string(),
                    player_token: outcome.token.to_string(),
                    seat: outcome.seat,
                    deck_design: outcome.deck_design,
                }),
            ))
        }
        Err(error) => Err(match error {
            JoinError::GameFull => ApiError::game_full("game is full"),
            JoinError::NotAcceptingPlayers => {
                ApiError::not_accepting_players("game is not accepting players")
            }
        }),
    }
}

/// Creates a new implicit lobby from server configuration and returns its id.
fn create_implicit_lobby(state: &AppState) -> Result<uuid::Uuid, ApiError> {
    let seed = state.config().default_seed().unwrap_or_else(generated_seed);
    let config = GameConfig::new(state.config().players(), DEFAULT_TARGET_SCORE, Some(seed))
        .map(|config| config.with_post_refill(state.config().post_refill()))
        .map_err(|error| ApiError::bad_request(error.to_string()))?;

    let record = state
        .registry()
        .create(config, Some(state.config().stall_grace()));
    Ok(record.game_id())
}

/// Query parameters for the activity endpoint.
#[derive(Debug, serde::Deserialize)]
pub struct ActivityQuery {
    /// Return events with seq greater than this value.
    #[serde(default)]
    pub after: Option<u64>,
    /// Maximum number of events to return.
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Returns activity events for a game.
pub async fn get_activity(
    Path(raw_game_id): Path<String>,
    State(state): State<AppState>,
    Query(params): Query<ActivityQuery>,
) -> Result<Json<Vec<ActivityEvent>>, ApiError> {
    let game_id = parse_game_id(&raw_game_id)?;
    let slot = state
        .registry()
        .get_slot(game_id)
        .ok_or_else(|| ApiError::not_found(format!("game {game_id} was not found")))?;

    let after = params.after.unwrap_or(0);
    let limit = params.limit.unwrap_or(100).min(1000);
    let events: Vec<ActivityEvent> = slot
        .activity()
        .into_iter()
        .filter(|event| event.seq > after)
        .take(limit)
        .collect();

    Ok(Json(events))
}

/// Returns the public view for a single game.
///
/// The view is served straight from its `Arc` so the handler never deep-clones
/// the shared snapshot.
pub async fn get_game(
    Path(raw_game_id): Path<String>,
    State(state): State<AppState>,
) -> Result<Json<Arc<PublicGameView>>, ApiError> {
    let game_id = parse_game_id(&raw_game_id)?;
    let stored = state
        .registry()
        .get(game_id)
        .ok_or_else(|| ApiError::not_found(format!("game {game_id} was not found")))?;

    tracing::debug!(game_id = %game_id, "public game view requested");

    Ok(Json(stored.view()))
}

/// Returns the authenticated player's view plus their identity.
pub async fn get_me(
    Path(raw_game_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<MeResponse>, ApiError> {
    let game_id = parse_game_id(&raw_game_id)?;
    let token = bearer_token(&headers)
        .ok_or_else(|| ApiError::not_a_player("missing or malformed bearer token"))?;
    let slot = state
        .registry()
        .get_slot(game_id)
        .ok_or_else(|| ApiError::not_found(format!("game {game_id} was not found")))?;

    let you = slot
        .player_id_for_token(token)
        .ok_or_else(|| ApiError::not_a_player("player token does not belong to this game"))?;

    Ok(Json(MeResponse {
        you: you.to_string(),
        view: slot.view(),
    }))
}

/// Joins a game and returns the player's credentials.
///
/// The bearer token is returned only in this response. It is never written to
/// public views or logs.
pub async fn join_game(
    Path(raw_game_id): Path<String>,
    State(state): State<AppState>,
    request: Result<Json<JoinGameRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<JoinGameResponse>), ApiError> {
    let request = request
        .map_err(|rejection| ApiError::bad_request(rejection.to_string()))?
        .0;
    let game_id = parse_game_id(&raw_game_id)?;
    let slot = state
        .registry()
        .get_slot(game_id)
        .ok_or_else(|| ApiError::not_found(format!("game {game_id} was not found")))?;

    let outcome = slot.join(request.name).map_err(|error| match error {
        JoinError::GameFull => ApiError::game_full(error.to_string()),
        JoinError::NotAcceptingPlayers => ApiError::not_accepting_players(error.to_string()),
    })?;

    tracing::info!(
        game_id = %game_id,
        player_id = %outcome.player_id,
        seat = outcome.seat,
        deck_design = ?outcome.deck_design,
        "player joined"
    );

    Ok((
        StatusCode::CREATED,
        Json(JoinGameResponse {
            player_id: outcome.player_id.to_string(),
            player_token: outcome.token.to_string(),
            seat: outcome.seat,
            deck_design: outcome.deck_design,
        }),
    ))
}

/// Registers the caller for the current start barrier and waits for release.
pub async fn start_game(
    Path(raw_game_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<StartGameResponse>, ApiError> {
    let game_id = parse_game_id(&raw_game_id)?;
    let token = bearer_token(&headers)
        .ok_or_else(|| ApiError::not_a_player("missing or malformed bearer token"))?;
    let slot = state
        .registry()
        .get_slot(game_id)
        .ok_or_else(|| ApiError::not_found(format!("game {game_id} was not found")))?;

    let timeout = state.config().start_timeout();
    let outcome = slot
        .start(token, timeout)
        .await
        .map_err(|error| match error {
            StartError::NotAPlayer => ApiError::not_a_player(error.to_string()),
            StartError::NotReady => ApiError::start_not_ready(error.to_string()),
            StartError::AlreadyStarted => ApiError::already_started(error.to_string()),
            StartError::Finished => ApiError::game_finished(error.to_string()),
            StartError::Timeout => ApiError::start_timeout(error.to_string()),
            StartError::Internal => ApiError::internal(error.to_string()),
        })?;

    let you = outcome.player_id;

    tracing::info!(
        game_id = %game_id,
        player_id = %you,
        state_version = outcome.view.state_version,
        started_at = %outcome.started_at,
        "start barrier released"
    );

    Ok(Json(StartGameResponse {
        you: you.to_string(),
        started_at: outcome.started_at,
        state_version: outcome.view.state_version,
        view: outcome.view,
    }))
}

/// Submits one action for the authenticated player.
pub async fn submit_action(
    Path(raw_game_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<ActionRequest>, JsonRejection>,
) -> Result<Json<ActionResponse>, ApiError> {
    let request = request
        .map_err(|rejection| ApiError::bad_request(rejection.to_string()))?
        .0;
    let game_id = parse_game_id(&raw_game_id)?;
    let token = bearer_token(&headers)
        .ok_or_else(|| ApiError::not_a_player("missing or malformed bearer token"))?;
    let slot = state
        .registry()
        .get_slot(game_id)
        .ok_or_else(|| ApiError::not_found(format!("game {game_id} was not found")))?;

    let player_id = slot
        .player_id_for_token(token)
        .ok_or_else(|| ApiError::not_a_player("player token does not belong to this game"))?;

    let outcome = slot
        .apply_action(player_id, request.action_id, request.action)
        .map_err(|error| match error {
            ActionError::NotAPlayer => ApiError::not_a_player(error.to_string()),
            ActionError::RoundOver => ApiError::round_over(error.to_string()),
            ActionError::GameFinished => ApiError::game_finished(error.to_string()),
            ActionError::ActionIdConflict => ApiError::action_id_conflict(error.to_string()),
            ActionError::InvalidRequest => ApiError::bad_request(error.to_string()),
            ActionError::InvalidMove => ApiError::invalid_move(error.to_string()),
        })?;

    Ok(Json(ActionResponse {
        state_version: outcome.state_version,
        view: outcome.view,
    }))
}

/// Returns the error envelope for any request that matches no route.
pub async fn route_not_found(method: Method, uri: Uri) -> ApiError {
    ApiError::route_not_found(format!("no route matches {method} {uri}"))
}

/// Summary of one active (non-finished) game for the monitor index.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct GameSummary {
    pub game_id: String,
    pub joined: usize,
    pub required: usize,
    pub status: String,
}

/// Pure mapping from a stored game to an active-game summary.
///
/// Returns `None` for finished games. Uses only public view data and performs
/// no I/O.
pub fn active_game_summary(stored: &StoredGame) -> Option<GameSummary> {
    let view = stored.view();
    let status = match view.phase {
        GamePhase::Waiting | GamePhase::Ready => "waiting",
        GamePhase::InProgress | GamePhase::RoundOver => "playing",
        GamePhase::Finished => return None,
    };
    let joined = view.players.len();
    let required = stored.config().player_count().get() as usize;
    Some(GameSummary {
        game_id: stored.game_id().to_string(),
        joined,
        required,
        status: status.to_owned(),
    })
}

/// HTTP handler for `GET /v1/games`.
pub async fn list_active_games(
    State(state): State<AppState>,
) -> Result<axum::Json<Vec<GameSummary>>, ApiError> {
    let summaries = state
        .registry()
        .list()
        .into_iter()
        .filter_map(|g| active_game_summary(&g))
        .collect();
    Ok(axum::Json(summaries))
}

pub(crate) fn parse_game_id(raw_game_id: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw_game_id).map_err(|_| ApiError::bad_request("game_id must be a UUID"))
}

/// Extracts and parses the opaque bearer token from the authorization header.
fn bearer_token(headers: &HeaderMap) -> Option<Uuid> {
    let raw = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, credentials) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    Uuid::parse_str(credentials.trim()).ok()
}

fn resolve_seed(request: &CreateGameRequest, config: &ServerConfig) -> (u64, &'static str) {
    if let Some(seed) = request.seed {
        (seed, "request")
    } else if let Some(seed) = config.default_seed() {
        (seed, "server_default")
    } else {
        (generated_seed(), "generated")
    }
}

fn generated_seed() -> u64 {
    let id = Uuid::new_v4();
    let mut bytes = [0_u8; 8];
    bytes.copy_from_slice(&id.as_bytes()[..8]);
    u64::from_le_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dutch_blitz_core::GameConfig;
    use dutch_blitz_protocol::{GamePhase, PublicGameView};
    use std::sync::Arc;
    use uuid::Uuid;

    fn stored_with_phase(phase: GamePhase, players: usize) -> StoredGame {
        let config = GameConfig::new(4, 75, None).expect("config");
        let mut view = PublicGameView::waiting("game", 75);
        view.phase = phase;
        view.players = (0..players)
            .map(|i| dutch_blitz_protocol::PlayerView {
                player_id: format!("p{i}"),
                name: format!("P{i}"),
                seat: i as u8,
                deck_design: dutch_blitz_protocol::DeckDesign::Pump,
                post_piles: Vec::new(),
                blitz_count: 0,
                blitz_top: None,
                wood_count: 0,
                wood_top: None,
                hand_count: 0,
            })
            .collect();
        StoredGame::new(Uuid::new_v4(), config, Arc::new(view))
    }

    #[test]
    fn active_summary_phase_mapping() {
        for (phase, expected) in [
            (GamePhase::Waiting, Some("waiting")),
            (GamePhase::Ready, Some("waiting")),
            (GamePhase::InProgress, Some("playing")),
            (GamePhase::RoundOver, Some("playing")),
            (GamePhase::Finished, None),
        ] {
            let stored = stored_with_phase(phase, 2);
            let summary = active_game_summary(&stored);
            match expected {
                Some(status) => {
                    let s = summary.expect("summary");
                    assert_eq!(s.status, status);
                    assert_eq!(s.joined, 2);
                    assert_eq!(s.required, 4);
                }
                None => assert!(summary.is_none()),
            }
        }
    }
}
