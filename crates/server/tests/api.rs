use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Router,
};
use dutch_blitz_server::{build_app, AppState, GameRegistry, ServerConfig};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

fn test_config() -> ServerConfig {
    ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid test bind address"),
        Some(std::path::PathBuf::from("logs")),
        None,
        30_000,
        1_000,
        4,
    )
    .expect("valid test config")
}

fn test_app_and_registry() -> (Router, GameRegistry) {
    let registry = GameRegistry::new();
    let app = build_app(AppState::new(test_config(), registry.clone()));
    (app, registry)
}

async fn json_body(response: axum::response::Response) -> Value {
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should be readable");
    serde_json::from_slice(&bytes).expect("response body should be JSON")
}

async fn post_create(app: &Router, body: Value) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/games")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("valid create request"),
        )
        .await
        .expect("router should respond")
}

async fn create_game(app: &Router, body: Value) -> Value {
    let response = post_create(app, body).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    json_body(response).await
}

#[tokio::test]
async fn healthz_returns_ok() {
    let (app, _registry) = test_app_and_registry();

    let response = app
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .body(Body::empty())
                .expect("valid health request"),
        )
        .await
        .expect("router should respond");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json_body(response).await["status"], "ok");
}

#[tokio::test]
async fn create_game_returns_uuid_and_derived_config() {
    let (app, _registry) = test_app_and_registry();

    let body = create_game(
        &app,
        json!({"player_count": 2, "seed": 12345, "target_score": 50}),
    )
    .await;

    assert!(
        Uuid::parse_str(body["game_id"].as_str().expect("game_id string")).is_ok(),
        "game_id should be a UUID"
    );
    assert_eq!(body["status"], "waiting");
    assert_eq!(body["config"]["player_count"], 2);
    assert_eq!(body["config"]["target_score"], 50);
    assert_eq!(body["config"]["post_piles"], 5);
    assert_eq!(body["config"]["redeal_threshold"], 30);
}

#[tokio::test]
async fn create_game_uses_documented_defaults_when_optional_fields_are_omitted() {
    let (app, _registry) = test_app_and_registry();

    let body = create_game(&app, json!({"player_count": 3})).await;

    assert_eq!(body["config"]["target_score"], 75);
    assert_eq!(body["config"]["post_piles"], 3);
}

#[tokio::test]
async fn create_game_returns_unique_ids() {
    let (app, _registry) = test_app_and_registry();

    let first = create_game(&app, json!({"player_count": 2})).await;
    let second = create_game(&app, json!({"player_count": 2})).await;

    assert_ne!(first["game_id"], second["game_id"]);
}

#[tokio::test]
async fn create_game_rejects_one_player() {
    let (app, _registry) = test_app_and_registry();

    let response = post_create(&app, json!({"player_count": 1})).await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        json_body(response).await["error"]["code"],
        "invalid_request"
    );
}

#[tokio::test]
async fn create_game_rejects_five_players() {
    let (app, _registry) = test_app_and_registry();

    let response = post_create(&app, json!({"player_count": 5})).await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn create_game_rejects_zero_target_score() {
    let (app, _registry) = test_app_and_registry();

    let response = post_create(&app, json!({"player_count": 2, "target_score": 0})).await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn create_game_rejects_malformed_json_as_bad_request() {
    let (app, _registry) = test_app_and_registry();

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/games")
                .header("content-type", "application/json")
                .body(Body::from("{not json"))
                .expect("valid request"),
        )
        .await
        .expect("router should respond");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn get_game_returns_waiting_public_view_without_cards() {
    let (app, _registry) = test_app_and_registry();
    let created = create_game(&app, json!({"player_count": 4, "seed": 7})).await;
    let game_id = created["game_id"].as_str().expect("game_id string");

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/games/{game_id}"))
                .body(Body::empty())
                .expect("valid get request"),
        )
        .await
        .expect("router should respond");

    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    assert_eq!(body["phase"], "waiting");
    assert_eq!(body["round"], 0);
    assert_eq!(body["state_version"], 0);
    assert!(body["players"]
        .as_array()
        .expect("players array")
        .is_empty());

    let json = body.to_string();
    for forbidden in [
        "\"id\"",
        "\"owner\"",
        "\"color\"",
        "\"number\"",
        "post_piles",
        "blitz_top",
        "wood_top",
    ] {
        assert!(!json.contains(forbidden), "public view leaked {forbidden}");
    }
}

#[tokio::test]
async fn get_game_returns_not_found_for_unknown_game() {
    let (app, _registry) = test_app_and_registry();
    let unknown = Uuid::new_v4();

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/games/{unknown}"))
                .body(Body::empty())
                .expect("valid get request"),
        )
        .await
        .expect("router should respond");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(json_body(response).await["error"]["code"], "game_not_found");
}

#[tokio::test]
async fn get_game_rejects_malformed_uuid() {
    let (app, _registry) = test_app_and_registry();

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/games/not-a-uuid")
                .body(Body::empty())
                .expect("valid get request"),
        )
        .await
        .expect("router should respond");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        json_body(response).await["error"]["code"],
        "invalid_request"
    );
}

#[tokio::test]
async fn unknown_route_returns_error_envelope() {
    let (app, _registry) = test_app_and_registry();

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/nope")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = json_body(response).await;
    assert_eq!(body["error"]["code"], "route_not_found");
    assert!(body["error"]["message"]
        .as_str()
        .expect("message string")
        .contains("/v1/nope"));
}

#[tokio::test]
async fn wrong_method_returns_error_envelope() {
    let (app, _registry) = test_app_and_registry();

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/join")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");

    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    let body = json_body(response).await;
    assert_eq!(body["error"]["code"], "method_not_allowed");
}

#[tokio::test]
async fn create_game_uses_request_seed() {
    let (app, registry) = test_app_and_registry();

    let body = create_game(&app, json!({"player_count": 2, "seed": 999})).await;
    let game_id =
        Uuid::parse_str(body["game_id"].as_str().expect("game_id string")).expect("valid game_id");
    let stored = registry
        .get(game_id)
        .expect("created game should be stored");

    assert_eq!(stored.config().seed(), Some(999));
}

#[tokio::test]
async fn create_game_uses_configured_default_seed_when_request_omits_seed() {
    let registry = GameRegistry::new();
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid bind"),
        Some(std::path::PathBuf::from("logs")),
        Some(4242),
        30_000,
        1_000,
        4,
    )
    .expect("valid config");
    let app = build_app(AppState::new(config, registry.clone()));

    let body = create_game(&app, json!({"player_count": 4})).await;
    let game_id =
        Uuid::parse_str(body["game_id"].as_str().expect("game_id string")).expect("valid game_id");
    let stored = registry
        .get(game_id)
        .expect("created game should be stored");

    assert_eq!(stored.config().seed(), Some(4242));
}

#[tokio::test]
async fn create_game_generates_seed_when_none_is_configured() {
    let (app, registry) = test_app_and_registry();

    let body = create_game(&app, json!({"player_count": 3})).await;
    let game_id =
        Uuid::parse_str(body["game_id"].as_str().expect("game_id string")).expect("valid game_id");
    let stored = registry
        .get(game_id)
        .expect("created game should be stored");

    assert!(stored.config().seed().is_some());
}
