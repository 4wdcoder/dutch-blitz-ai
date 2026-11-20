//! HTTP handlers.

use std::sync::Arc;

use axum::{
    extract::{rejection::JsonRejection, Path, State},
    http::{Method, StatusCode, Uri},
    Json,
};
use dutch_blitz_core::{GameConfig, DEFAULT_TARGET_SCORE};
use dutch_blitz_protocol::{
    CreateGameRequest, CreateGameResponse, DerivedConfig, GamePhase, HealthResponse, HealthStatus,
    PublicGameView,
};
use uuid::Uuid;

use crate::{app::AppState, config::ServerConfig, error::ApiError};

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
    .map_err(|error| ApiError::bad_request(error.to_string()))?;

    let record = state.registry().create(config);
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

/// Returns the public view of a game.
///
/// The view is served straight from its `Arc` so the handler never deep-clones
/// the shared snapshot.
pub async fn get_game(
    Path(raw_game_id): Path<String>,
    State(state): State<AppState>,
) -> Result<Json<Arc<PublicGameView>>, ApiError> {
    let game_id = Uuid::parse_str(&raw_game_id)
        .map_err(|_| ApiError::bad_request("game_id must be a UUID"))?;
    let stored = state
        .registry()
        .get(game_id)
        .ok_or_else(|| ApiError::not_found(format!("game {game_id} was not found")))?;

    tracing::debug!(game_id = %game_id, "public game view requested");

    Ok(Json(stored.view()))
}

/// Returns the error envelope for any request that matches no route.
pub async fn route_not_found(method: Method, uri: Uri) -> ApiError {
    ApiError::route_not_found(format!("no route matches {method} {uri}"))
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
