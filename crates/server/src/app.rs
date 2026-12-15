//! Axum router composition.

use std::{sync::Arc, time::Instant};

use axum::{
    extract::Request,
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};

use crate::{
    config::ServerConfig,
    error::ApiError,
    handlers, live,
    registry::GameRegistry,
    replay::{list_games, list_replays},
    replay_stream, web,
};

/// Shared application state.
#[derive(Clone)]
pub struct AppState {
    config: Arc<ServerConfig>,
    registry: GameRegistry,
    lobby: Arc<tokio::sync::Mutex<Option<uuid::Uuid>>>,
    /// Shutdown signal for long-lived streams: `true` once graceful
    /// shutdown begins. The kept-alive receiver guarantees `send` always
    /// stores the value, so late subscribers still observe it via `borrow`.
    shutdown_tx: Arc<tokio::sync::watch::Sender<bool>>,
    _shutdown_keepalive: tokio::sync::watch::Receiver<bool>,
}

impl AppState {
    /// Returns state backed by the given configuration and registry.
    pub fn new(config: ServerConfig, registry: GameRegistry) -> Self {
        let (shutdown_tx, shutdown_keepalive) = tokio::sync::watch::channel(false);
        Self {
            config: Arc::new(config),
            registry,
            lobby: Arc::new(tokio::sync::Mutex::new(None)),
            shutdown_tx: Arc::new(shutdown_tx),
            _shutdown_keepalive: shutdown_keepalive,
        }
    }

    /// Returns a receiver that fires when graceful shutdown begins.
    ///
    /// Long-lived SSE streams select on this so axum's graceful shutdown
    /// can drain them instead of waiting forever on an endless stream.
    pub fn shutdown_receiver(&self) -> tokio::sync::watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    /// Signals that graceful shutdown has begun (idempotent).
    pub fn trigger_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    /// Whether graceful shutdown has begun.
    pub fn is_shutdown(&self) -> bool {
        *self.shutdown_tx.borrow()
    }

    /// Returns the server configuration.
    pub fn config(&self) -> &ServerConfig {
        &self.config
    }

    /// Returns the game registry.
    pub const fn registry(&self) -> &GameRegistry {
        &self.registry
    }

    /// Returns the handle to the current implicit lobby, if any.
    pub fn lobby(&self) -> Arc<tokio::sync::Mutex<Option<uuid::Uuid>>> {
        Arc::clone(&self.lobby)
    }
}

/// Builds the HTTP router.
///
/// Every response — routed or not — carries the stable error envelope.
pub fn build_app(state: AppState) -> Router {
    Router::new()
        .route("/monitor", get(web::monitor_index_page))
        .route("/monitor/", get(web::monitor_index_page))
        .route("/monitor/{game_id}", get(web::monitor_page))
        .route("/replay", get(web::browse_index_page))
        .route("/replay/{run}", get(web::browse_games_page))
        .route("/replay/{run}/{index}", get(web::replay_page))
        .route("/static/{asset}", get(web::static_asset))
        .route("/healthz", get(handlers::health))
        .route("/v1/join", post(handlers::join_lobby))
        .route(
            "/v1/games",
            post(handlers::create_game).get(handlers::list_active_games),
        )
        .route("/v1/games/{game_id}", get(handlers::get_game))
        .route("/v1/games/{game_id}/me", get(handlers::get_me))
        .route("/v1/games/{game_id}/activity", get(handlers::get_activity))
        .route("/v1/games/{game_id}/events", get(live::stream_events))
        .route("/v1/games/{game_id}/players", post(handlers::join_game))
        .route("/v1/games/{game_id}/start", post(handlers::start_game))
        .route("/v1/games/{game_id}/actions", post(handlers::submit_action))
        .route("/v1/replays", get(list_replays))
        .route("/v1/replays/{run}", get(list_games))
        .route(
            "/v1/replays/{run}/{index}/events",
            get(replay_stream::stream_replay),
        )
        .fallback(handlers::route_not_found)
        .layer(middleware::from_fn(log_requests))
        // Axum answers a path that exists with the wrong method with an empty-bodied
        // 405; this app never produces one itself, so rebuild it as an envelope.
        .layer(middleware::from_fn(envelope_method_not_allowed))
        .with_state(state)
}

async fn log_requests(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let uri = request.uri().clone();
    let path = uri.path().to_owned();
    let query = uri.query().map(str::to_owned);
    let started = Instant::now();

    let response = next.run(request).await;
    let status = response.status();
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    tracing::info!(
        method = %method,
        path = %path,
        query = query.as_deref(),
        status = status.as_u16(),
        elapsed_ms,
        "http request"
    );

    response
}

async fn envelope_method_not_allowed(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let response = next.run(request).await;

    if response.status() == StatusCode::METHOD_NOT_ALLOWED {
        return ApiError::method_not_allowed(format!("method {method} is not allowed for {path}"))
            .into_response();
    }

    response
}
