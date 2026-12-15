//! End-to-end tests for joining a game and the blocking start barrier.

use std::time::Duration;

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Router,
};
use dutch_blitz_server::{build_app, AppState, GameRegistry, ServerConfig};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

fn app_with_timeout(start_timeout_ms: u64) -> Router {
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid test bind address"),
        Some(std::path::PathBuf::from("logs")),
        None,
        start_timeout_ms,
        1_000,
        4,
    )
    .expect("valid test config");
    build_app(AppState::new(config, GameRegistry::new()))
}

async fn json_body(response: axum::response::Response) -> Value {
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should be readable");
    serde_json::from_slice(&bytes).expect("response body should be JSON")
}

async fn create_game(app: &Router, player_count: u8) -> Value {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/games")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"player_count": player_count, "seed": 1234}).to_string(),
                ))
                .expect("valid create request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(response.status(), StatusCode::CREATED);
    json_body(response).await
}

async fn join(app: &Router, game_id: &str, name: &str) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/players"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"name": name}).to_string()))
                .expect("valid join request"),
        )
        .await
        .expect("router should respond")
}

async fn join_succeeded(app: &Router, game_id: &str, name: &str) -> Value {
    let response = join(app, game_id, name).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    json_body(response).await
}

async fn start_with_header(
    app: &Router,
    game_id: &str,
    authorization: &str,
) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/start"))
                .header("authorization", authorization)
                .body(Body::empty())
                .expect("valid start request"),
        )
        .await
        .expect("router should respond")
}

async fn start(app: &Router, game_id: &str, token: &str) -> axum::response::Response {
    start_with_header(app, game_id, &format!("Bearer {token}")).await
}

async fn get_game(app: &Router, game_id: &str) -> Value {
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
    json_body(response).await
}

fn token_of(body: &Value) -> String {
    body["player_token"]
        .as_str()
        .expect("player_token string")
        .to_owned()
}

#[tokio::test]
async fn joining_returns_credentials_seats_and_deck_designs() {
    let app = app_with_timeout(5_000);
    let game_id = create_game(&app, 4).await["game_id"]
        .as_str()
        .expect("game_id string")
        .to_owned();

    let expected_designs = ["pump", "carriage", "pail", "plow"];
    let mut player_ids = Vec::new();
    let mut tokens = Vec::new();

    for (seat, name) in ["Alice", "Bob", "Cara", "Dan"].into_iter().enumerate() {
        let body = join_succeeded(&app, &game_id, name).await;

        let object = body.as_object().expect("join response object");
        assert_eq!(
            object.len(),
            4,
            "join response should expose exactly four fields"
        );

        let player_id = body["player_id"]
            .as_str()
            .expect("player_id string")
            .to_owned();
        let token = token_of(&body);
        assert!(
            Uuid::parse_str(&player_id).is_ok(),
            "player_id should be a UUID"
        );
        assert!(
            Uuid::parse_str(&token).is_ok(),
            "player_token should be opaque UUID"
        );
        assert!(!player_ids.contains(&player_id));
        assert!(!tokens.contains(&token));
        assert_eq!(body["seat"], seat);
        assert_eq!(body["deck_design"], expected_designs[seat]);

        player_ids.push(player_id);
        tokens.push(token);
    }

    let view = get_game(&app, &game_id).await;
    assert_eq!(view["phase"], "ready");
    assert_eq!(view["state_version"], 4);
    assert_eq!(view["players"].as_array().expect("players array").len(), 4);
}

#[tokio::test]
async fn no_further_joins_are_accepted_once_the_game_is_full() {
    let app = app_with_timeout(5_000);
    let game_id = create_game(&app, 2).await["game_id"]
        .as_str()
        .expect("game_id string")
        .to_owned();

    join_succeeded(&app, &game_id, "Alice").await;
    join_succeeded(&app, &game_id, "Bob").await;

    let response = join(&app, &game_id, "Carol").await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(json_body(response).await["error"]["code"], "game_full");

    assert_eq!(get_game(&app, &game_id).await["phase"], "ready");
}

#[tokio::test]
async fn joins_are_rejected_once_the_barrier_has_begun() {
    let app = app_with_timeout(5_000);
    let game_id = create_game(&app, 2).await["game_id"]
        .as_str()
        .expect("game_id string")
        .to_owned();

    let alice = join_succeeded(&app, &game_id, "Alice").await;
    let bob = join_succeeded(&app, &game_id, "Bob").await;

    let alice_token = token_of(&alice);
    let bob_token = token_of(&bob);
    let (alice_response, bob_response) = tokio::join!(
        start(&app, &game_id, &alice_token),
        start(&app, &game_id, &bob_token),
    );
    assert_eq!(alice_response.status(), StatusCode::OK);
    assert_eq!(bob_response.status(), StatusCode::OK);

    let response = join(&app, &game_id, "Carol").await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        json_body(response).await["error"]["code"],
        "not_accepting_players"
    );
}

#[tokio::test]
async fn start_blocks_until_the_last_player_and_releases_together() {
    let app = app_with_timeout(5_000);
    let game_id = create_game(&app, 2).await["game_id"]
        .as_str()
        .expect("game_id string")
        .to_owned();

    let alice = join_succeeded(&app, &game_id, "Alice").await;
    let bob = join_succeeded(&app, &game_id, "Bob").await;
    let alice_token = token_of(&alice);

    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<Value>();
    let blocking_app = app.clone();
    let blocking_game_id = game_id.clone();
    tokio::spawn(async move {
        let response = start(&blocking_app, &blocking_game_id, &alice_token).await;
        let status = response.status();
        let body = json_body(response).await;
        let _ = done_tx.send(json!({"status": status.as_u16(), "body": body}));
    });

    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        done_rx.try_recv().is_err(),
        "the first start call must remain blocked before the second player joins the barrier"
    );

    let second_response = start(&app, &game_id, &token_of(&bob)).await;
    assert_eq!(second_response.status(), StatusCode::OK);
    let second_body = json_body(second_response).await;

    let first_envelope = done_rx.await.expect("blocked start task should finish");
    assert_eq!(first_envelope["status"], 200);
    let first_body = &first_envelope["body"];

    assert_eq!(first_body["you"], alice["player_id"]);
    assert_eq!(first_body["state_version"], second_body["state_version"]);
    assert_eq!(first_body["started_at"], second_body["started_at"]);
    assert_eq!(first_body["view"], second_body["view"]);
    assert_eq!(first_body["view"]["phase"], "in_progress");
    assert_eq!(first_body["view"]["round"], 1);
    assert_eq!(
        first_body["view"]["started_at"].as_str(),
        first_body["started_at"].as_str()
    );
}

#[tokio::test]
async fn a_timed_out_start_does_not_corrupt_the_barrier() {
    let app = app_with_timeout(300);
    let game_id = create_game(&app, 2).await["game_id"]
        .as_str()
        .expect("game_id string")
        .to_owned();

    let alice = join_succeeded(&app, &game_id, "Alice").await;
    let bob = join_succeeded(&app, &game_id, "Bob").await;

    let timed_out = start(&app, &game_id, &token_of(&alice)).await;
    assert_eq!(timed_out.status(), StatusCode::REQUEST_TIMEOUT);
    assert_eq!(json_body(timed_out).await["error"]["code"], "start_timeout");

    let still_waiting = get_game(&app, &game_id).await;
    assert_eq!(still_waiting["phase"], "ready");
    assert_eq!(still_waiting["state_version"], 2);

    let alice_token = token_of(&alice);
    let bob_token = token_of(&bob);
    let (alice_response, bob_response) = tokio::join!(
        start(&app, &game_id, &alice_token),
        start(&app, &game_id, &bob_token),
    );
    assert_eq!(alice_response.status(), StatusCode::OK);
    assert_eq!(bob_response.status(), StatusCode::OK);

    let alice_body = json_body(alice_response).await;
    let bob_body = json_body(bob_response).await;
    assert_eq!(alice_body["state_version"], bob_body["state_version"]);
    assert_eq!(alice_body["started_at"], bob_body["started_at"]);
    assert_eq!(alice_body["view"], bob_body["view"]);
    assert_eq!(alice_body["view"]["phase"], "in_progress");
}

#[tokio::test]
async fn duplicate_concurrent_starts_do_not_double_count_the_barrier() {
    let app = app_with_timeout(5_000);
    let game_id = create_game(&app, 2).await["game_id"]
        .as_str()
        .expect("game_id string")
        .to_owned();

    let alice = join_succeeded(&app, &game_id, "Alice").await;
    let bob = join_succeeded(&app, &game_id, "Bob").await;
    let alice_token = token_of(&alice);

    let bob_token = token_of(&bob);
    let (first, second, third) = tokio::join!(
        start(&app, &game_id, &alice_token),
        start(&app, &game_id, &alice_token),
        start(&app, &game_id, &bob_token),
    );

    let mut bodies = Vec::new();
    for response in [first, second, third] {
        assert_eq!(response.status(), StatusCode::OK);
        bodies.push(json_body(response).await);
    }

    let state_version = bodies[0]["state_version"].clone();
    let started_at = bodies[0]["started_at"].clone();
    for body in &bodies {
        assert_eq!(body["state_version"], state_version);
        assert_eq!(body["started_at"], started_at);
    }
}

#[tokio::test]
async fn start_before_the_roster_is_full_is_not_ready() {
    let app = app_with_timeout(5_000);
    let game_id = create_game(&app, 2).await["game_id"]
        .as_str()
        .expect("game_id string")
        .to_owned();

    let alice = join_succeeded(&app, &game_id, "Alice").await;

    let response = start(&app, &game_id, &token_of(&alice)).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        json_body(response).await["error"]["code"],
        "start_not_ready"
    );
}

#[tokio::test]
async fn start_rejects_missing_malformed_and_foreign_tokens() {
    let app = app_with_timeout(5_000);
    let game_id = create_game(&app, 2).await["game_id"]
        .as_str()
        .expect("game_id string")
        .to_owned();
    let other_game_id = create_game(&app, 2).await["game_id"]
        .as_str()
        .expect("game_id string")
        .to_owned();

    let alice = join_succeeded(&app, &game_id, "Alice").await;
    let outsider = join_succeeded(&app, &other_game_id, "Eve").await;

    let cases = [
        ("missing header".to_owned(), None),
        (
            "malformed token".to_owned(),
            Some("Bearer not-a-token".to_owned()),
        ),
        (
            "unknown token".to_owned(),
            Some(format!("Bearer {}", Uuid::new_v4())),
        ),
        (
            "token from another game".to_owned(),
            Some(format!("Bearer {}", token_of(&outsider))),
        ),
    ];

    for (case, authorization) in cases {
        let response = match authorization {
            Some(header) => start_with_header(&app, &game_id, &header).await,
            None => app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/v1/games/{game_id}/start"))
                        .body(Body::empty())
                        .expect("valid start request"),
                )
                .await
                .expect("router should respond"),
        };

        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{case}");
        assert_eq!(
            json_body(response).await["error"]["code"],
            "not_a_player",
            "{case}"
        );
    }

    // The rejected token never counted as a registration.
    let response = start(&app, &game_id, &token_of(&alice)).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        json_body(response).await["error"]["code"],
        "start_not_ready"
    );
}

#[tokio::test]
async fn a_second_start_after_release_is_already_started() {
    let app = app_with_timeout(5_000);
    let game_id = create_game(&app, 2).await["game_id"]
        .as_str()
        .expect("game_id string")
        .to_owned();

    let alice = join_succeeded(&app, &game_id, "Alice").await;
    let bob = join_succeeded(&app, &game_id, "Bob").await;

    let alice_token = token_of(&alice);
    let bob_token = token_of(&bob);
    let (alice_response, bob_response) = tokio::join!(
        start(&app, &game_id, &alice_token),
        start(&app, &game_id, &bob_token),
    );
    assert_eq!(alice_response.status(), StatusCode::OK);
    assert_eq!(bob_response.status(), StatusCode::OK);

    let response = start(&app, &game_id, &token_of(&alice)).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        json_body(response).await["error"]["code"],
        "already_started"
    );
}

#[tokio::test]
async fn public_views_expose_no_tokens_or_card_data_after_join_and_start() {
    let registry = GameRegistry::new();
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid test bind address"),
        Some(std::path::PathBuf::from("logs")),
        None,
        5_000,
        1_000,
        4,
    )
    .expect("valid test config");
    let app = build_app(AppState::new(config, registry.clone()));

    let game_id = create_game(&app, 2).await["game_id"]
        .as_str()
        .expect("game_id string")
        .to_owned();
    let game_uuid = uuid::Uuid::parse_str(&game_id).expect("valid game uuid");

    let alice = join_succeeded(&app, &game_id, "Alice").await;
    let bob = join_succeeded(&app, &game_id, "Bob").await;
    let alice_token = token_of(&alice);
    let bob_token = token_of(&bob);

    let (_, _) = tokio::join!(
        start(&app, &game_id, &alice_token),
        start(&app, &game_id, &bob_token),
    );

    let view = get_game(&app, &game_id).await;
    let raw = view.to_string();

    // The nine hidden Blitz cards per player must never appear in the public view.
    if let Some(slot) = registry.get_slot(game_uuid) {
        for hidden_id in slot.hidden_blitz_card_ids() {
            assert!(
                !raw.contains(&hidden_id),
                "public view leaked hidden blitz card {hidden_id}"
            );
        }
    }

    assert!(
        !raw.contains(&alice_token),
        "public view leaked a bearer token"
    );
    assert!(
        !raw.contains(&bob_token),
        "public view leaked a bearer token"
    );
    assert!(!raw.contains("player_token"));

    for color in ["blue", "red", "yellow", "green"] {
        assert_eq!(view["dutch_piles"][color], json!([]));
    }
    for player in view["players"].as_array().expect("players array") {
        assert_eq!(
            player["post_piles"].as_array().expect("post piles").len(),
            5
        );
        assert_eq!(player["blitz_count"], 10);
        assert!(player["blitz_top"].is_object());
        assert_eq!(player["wood_count"], 0);
        assert!(player["wood_top"].is_null());
        assert_eq!(player["hand_count"], 25);
        // Hidden card identities below public tops must not be serialized; only
        // the public Blitz top is exposed, never the remaining nine.
        let post_piles = player["post_piles"].as_array().expect("post piles");
        for pile in post_piles {
            assert_eq!(pile.as_array().expect("pile").len(), 1);
        }
    }
}

#[tokio::test]
async fn join_requires_a_name_field() {
    let app = app_with_timeout(5_000);
    let game_id = create_game(&app, 2).await["game_id"]
        .as_str()
        .expect("game_id string")
        .to_owned();

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/players"))
                .header("content-type", "application/json")
                .body(Body::from(json!({}).to_string()))
                .expect("valid request"),
        )
        .await
        .expect("router should respond");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        json_body(response).await["error"]["code"],
        "invalid_request"
    );
}

fn app_with_players(players: u8, start_timeout_ms: u64) -> Router {
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid test bind address"),
        Some(std::path::PathBuf::from("logs")),
        None,
        start_timeout_ms,
        1_000,
        players,
    )
    .expect("valid test config");
    build_app(AppState::new(config, GameRegistry::new()))
}

async fn join_lobby(app: &Router, name: &str) -> (StatusCode, Value) {
    join_lobby_with_id(app, name, "").await
}

async fn join_lobby_with_id(app: &Router, name: &str, join_id: &str) -> (StatusCode, Value) {
    let body = if join_id.is_empty() {
        json!({"name": name})
    } else {
        json!({"name": name, "join_id": join_id})
    };
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/join")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("valid join request"),
        )
        .await
        .expect("router should respond");
    let status = response.status();
    let body = json_body(response).await;
    (status, body)
}

#[tokio::test]
async fn lobby_join_creates_one_game_for_two_players() {
    let app = app_with_players(2, 30_000);

    let (status1, body1) = join_lobby(&app, "Alice").await;
    assert_eq!(status1, StatusCode::CREATED);
    let game_id1 = body1["game_id"].as_str().unwrap().to_string();
    assert_eq!(body1["seat"], 0);
    let token1 = body1["player_token"].as_str().unwrap().to_string();

    let (status2, body2) = join_lobby(&app, "Bob").await;
    assert_eq!(status2, StatusCode::CREATED);
    let game_id2 = body2["game_id"].as_str().unwrap().to_string();
    assert_eq!(game_id1, game_id2);
    assert_eq!(body2["seat"], 1);

    // Roster is full: phase should be ready.
    let view_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/games/{game_id1}"))
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(view_response.status(), StatusCode::OK);
    let view = json_body(view_response).await;
    assert_eq!(view["phase"], "ready");

    // /me works with the returned token.
    let me_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/games/{game_id1}/me"))
                .header("authorization", format!("Bearer {token1}"))
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(me_response.status(), StatusCode::OK);
    let me = json_body(me_response).await;
    assert_eq!(me["you"], body1["player_id"]);
}

#[tokio::test]
async fn lobby_join_full_returns_game_full() {
    let app = app_with_players(2, 30_000);
    let (s1, b1) = join_lobby(&app, "Alice").await;
    assert_eq!(s1, StatusCode::CREATED);
    let (s2, _) = join_lobby(&app, "Bob").await;
    assert_eq!(s2, StatusCode::CREATED);
    let (s3, b3) = join_lobby(&app, "Carol").await;
    assert_eq!(s3, StatusCode::CONFLICT);
    assert_eq!(b3["error"]["code"], "game_full");
    let _ = b1;
}

#[tokio::test]
async fn lobby_join_does_not_select_explicit_game() {
    let app = app_with_players(2, 30_000);
    // Create an explicit waiting game.
    let explicit = create_game(&app, 2).await;
    let explicit_id = explicit["game_id"].as_str().unwrap();

    // Implicit join creates a different lobby.
    let (status, body) = join_lobby(&app, "Alice").await;
    assert_eq!(status, StatusCode::CREATED);
    let implicit_id = body["game_id"].as_str().unwrap();
    assert_ne!(implicit_id, explicit_id);
}

fn app_with_players_and_registry(players: u8) -> (Router, GameRegistry) {
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid test bind address"),
        Some(std::path::PathBuf::from("logs")),
        None,
        30_000,
        1_000,
        players,
    )
    .expect("valid test config");
    let registry = GameRegistry::new();
    let app = build_app(AppState::new(config, registry.clone()));
    (app, registry)
}

#[tokio::test]
async fn lobby_finished_creates_new_lobby_and_keeps_old() {
    let (app, registry) = app_with_players_and_registry(2);
    let (s1, b1) = join_lobby(&app, "Alice").await;
    assert_eq!(s1, StatusCode::CREATED);
    let old_id = b1["game_id"].as_str().unwrap().to_string();
    let alice_token = b1["player_token"].as_str().unwrap().to_string();
    let old_uuid = Uuid::parse_str(&old_id).unwrap();

    // Force the lobby to finished without playing a full game.
    let slot = registry.get_slot(old_uuid).expect("slot");
    slot.finish_for_testing();

    // Next join creates a fresh lobby.
    let (s2, b2) = join_lobby(&app, "Bob").await;
    assert_eq!(s2, StatusCode::CREATED);
    let new_id = b2["game_id"].as_str().unwrap().to_string();
    assert_ne!(new_id, old_id);

    // The finished game remains queryable with finished phase.
    let view_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/games/{old_id}"))
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(view_response.status(), StatusCode::OK);
    let old_view = json_body(view_response).await;
    assert_eq!(old_view["phase"], "finished");

    // /me still works on the finished game.
    let me_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/games/{old_id}/me"))
                .header("authorization", format!("Bearer {alice_token}"))
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(me_response.status(), StatusCode::OK);

    // Activity endpoint still works.
    let activity_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/games/{old_id}/activity"))
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(activity_response.status(), StatusCode::OK);
}

#[tokio::test]
async fn lobby_started_returns_not_accepting_players() {
    let (app, _registry) = app_with_players_and_registry(2);

    let (s1, b1) = join_lobby(&app, "Alice").await;
    assert_eq!(s1, StatusCode::CREATED);
    let alice_token = b1["player_token"].as_str().unwrap().to_string();
    let game_id = b1["game_id"].as_str().unwrap().to_string();

    let (s2, b2) = join_lobby(&app, "Bob").await;
    assert_eq!(s2, StatusCode::CREATED);
    let bob_token = b2["player_token"].as_str().unwrap().to_string();

    // Start both players to move the game to in_progress.
    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
    let blocking_app = app.clone();
    let blocking_game_id = game_id.clone();
    let blocking_token = alice_token.clone();
    tokio::spawn(async move {
        let _ = start(&blocking_app, &blocking_game_id, &blocking_token).await;
        let _ = done_tx.send(());
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let _ = start(&app, &game_id, &bob_token).await;
    let _ = done_rx.await;

    // Now a third join is rejected.
    let (s3, b3) = join_lobby(&app, "Carol").await;
    assert_eq!(s3, StatusCode::CONFLICT);
    assert_eq!(b3["error"]["code"], "not_accepting_players");
}

#[tokio::test]
async fn lobby_join_idempotent_retry_returns_original() {
    let app = app_with_players(2, 30_000);

    let (s1, b1) = join_lobby_with_id(&app, "Alice", "join-1").await;
    assert_eq!(s1, StatusCode::CREATED);
    let game_id = b1["game_id"].as_str().unwrap().to_string();
    let player_id = b1["player_id"].as_str().unwrap().to_string();
    let token = b1["player_token"].as_str().unwrap().to_string();

    let (s2, _) = join_lobby_with_id(&app, "Bob", "join-2").await;
    assert_eq!(s2, StatusCode::CREATED);

    // Retry Alice with the same join_id and name.
    // Capture state_version before retry.
    let before_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/games/{game_id}"))
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    let before_view = json_body(before_response).await;
    let before_version = before_view["state_version"].as_u64().unwrap();
    let before_deck = b1["deck_design"].clone();

    let (s3, b3) = join_lobby_with_id(&app, "Alice", "join-1").await;
    assert_eq!(s3, StatusCode::CREATED);
    assert_eq!(b3["game_id"].as_str().unwrap(), game_id);
    assert_eq!(b3["player_id"].as_str().unwrap(), player_id);
    assert_eq!(b3["player_token"].as_str().unwrap(), token);
    assert_eq!(b3["seat"], 0);
    assert_eq!(b3["deck_design"], before_deck);

    // No extra seat consumed and state_version unchanged.
    let after_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/games/{game_id}"))
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    let after_view = json_body(after_response).await;
    assert_eq!(
        after_view["state_version"].as_u64().unwrap(),
        before_version
    );
    assert_eq!(after_view["players"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn lobby_join_id_conflict_on_different_name() {
    let app = app_with_players(2, 30_000);

    let (s1, b1) = join_lobby_with_id(&app, "Alice", "join-x").await;
    assert_eq!(s1, StatusCode::CREATED);
    let game_id = b1["game_id"].as_str().unwrap().to_string();

    let before_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/games/{game_id}"))
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    let before_view = json_body(before_response).await;
    let before_version = before_view["state_version"].as_u64().unwrap();
    let before_count = before_view["players"].as_array().unwrap().len();

    let (s2, b2) = join_lobby_with_id(&app, "Bob", "join-x").await;
    assert_eq!(s2, StatusCode::CONFLICT);
    assert_eq!(b2["error"]["code"], "join_id_conflict");

    // No side effects: player count and state_version unchanged.
    let after_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/games/{game_id}"))
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    let after_view = json_body(after_response).await;
    assert_eq!(
        after_view["state_version"].as_u64().unwrap(),
        before_version
    );
    assert_eq!(
        after_view["players"].as_array().unwrap().len(),
        before_count
    );
}

#[tokio::test]
async fn explicit_game_flows_work_while_implicit_lobby_waits() {
    let app = app_with_players(2, 30_000);

    // Implicit lobby waiting.
    let (s, b) = join_lobby(&app, "Alice").await;
    assert_eq!(s, StatusCode::CREATED);
    let _ = b;

    // Explicit create still works.
    let explicit = create_game(&app, 2).await;
    let explicit_id = explicit["game_id"].as_str().unwrap();

    // Explicit join-by-id works.
    let join_resp = join(&app, explicit_id, "Eve").await;
    assert_eq!(join_resp.status(), StatusCode::CREATED);

    // Implicit lobby is untouched: still the same waiting lobby.
    let (s2, b2) = join_lobby(&app, "Bob").await;
    assert_eq!(s2, StatusCode::CREATED);
    assert_ne!(b2["game_id"].as_str().unwrap(), explicit_id);
}

#[tokio::test]
async fn lobby_join_id_not_replayed_after_finish() {
    let (app, registry) = app_with_players_and_registry(2);

    let (s1, b1) = join_lobby_with_id(&app, "Alice", "old-id").await;
    assert_eq!(s1, StatusCode::CREATED);
    let old_id = b1["game_id"].as_str().unwrap().to_string();
    let alice_player_id = b1["player_id"].as_str().unwrap().to_string();

    // Finish the lobby.
    let slot = registry
        .get_slot(Uuid::parse_str(&old_id).unwrap())
        .unwrap();
    slot.finish_for_testing();

    // A join with the old join_id creates a new lobby and a new player.
    let (s2, b2) = join_lobby_with_id(&app, "Alice", "old-id").await;
    assert_eq!(s2, StatusCode::CREATED);
    let new_id = b2["game_id"].as_str().unwrap().to_string();
    assert_ne!(new_id, old_id);
    assert_ne!(b2["player_id"].as_str().unwrap(), alice_player_id);
}

#[tokio::test]
async fn lobby_concurrent_first_joins_one_lobby() {
    let app = app_with_players(4, 30_000);

    let mut handles = Vec::new();
    for i in 0..4 {
        let app = app.clone();
        handles.push(tokio::spawn(async move {
            join_lobby_with_id(&app, &format!("P{i}"), &format!("j{i}")).await
        }));
    }

    let mut results = Vec::new();
    for h in handles {
        results.push(h.await.unwrap());
    }

    // All succeeded.
    for (status, _) in &results {
        assert_eq!(*status, StatusCode::CREATED);
    }

    // All share one game id.
    let game_ids: std::collections::HashSet<_> = results
        .iter()
        .map(|(_, b)| b["game_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(game_ids.len(), 1);

    // Seats are 0..4 distinct.
    let mut seats: Vec<u64> = results
        .iter()
        .map(|(_, b)| b["seat"].as_u64().unwrap())
        .collect();
    seats.sort();
    assert_eq!(seats, vec![0, 1, 2, 3]);
}

#[tokio::test]
async fn lobby_concurrent_final_seat_one_success() {
    let app = app_with_players(2, 30_000);

    // Pre-fill one seat.
    let (s0, _) = join_lobby(&app, "First").await;
    assert_eq!(s0, StatusCode::CREATED);

    // Two concurrent joins race for the last seat.
    let app1 = app.clone();
    let app2 = app.clone();
    let h1 = tokio::spawn(async move { join_lobby_with_id(&app1, "A", "ja").await });
    let h2 = tokio::spawn(async move { join_lobby_with_id(&app2, "B", "jb").await });

    let r1 = h1.await.unwrap();
    let r2 = h2.await.unwrap();

    let statuses = [r1.0, r2.0];
    let successes = statuses
        .iter()
        .filter(|s| **s == StatusCode::CREATED)
        .count();
    let conflicts = statuses
        .iter()
        .filter(|s| **s == StatusCode::CONFLICT)
        .count();
    assert_eq!(successes, 1);
    assert_eq!(conflicts, 1);

    // The conflict is game_full.
    let conflict_body = if r1.0 == StatusCode::CONFLICT {
        &r1.1
    } else {
        &r2.1
    };
    assert_eq!(conflict_body["error"]["code"], "game_full");

    // The successful join's game roster did not exceed the configured player count.
    let success_body = if r1.0 == StatusCode::CREATED {
        &r1.1
    } else {
        &r2.1
    };
    let success_game_id = success_body["game_id"].as_str().unwrap();
    let view_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/games/{success_game_id}"))
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    let view = json_body(view_response).await;
    assert_eq!(view["players"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn lobby_concurrent_first_joins_no_join_id() {
    let app = app_with_players(4, 30_000);

    let mut handles = Vec::new();
    for i in 0..4 {
        let app = app.clone();
        handles.push(tokio::spawn(async move {
            join_lobby(&app, &format!("P{i}")).await
        }));
    }

    let mut results = Vec::new();
    for h in handles {
        results.push(h.await.unwrap());
    }

    for (status, _) in &results {
        assert_eq!(*status, StatusCode::CREATED);
    }

    let game_ids: std::collections::HashSet<_> = results
        .iter()
        .map(|(_, b)| b["game_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(game_ids.len(), 1);

    let mut seats: Vec<u64> = results
        .iter()
        .map(|(_, b)| b["seat"].as_u64().unwrap())
        .collect();
    seats.sort();
    assert_eq!(seats, vec![0, 1, 2, 3]);
}

#[tokio::test]
async fn lobby_concurrent_explicit_vs_implicit_final_seat() {
    // Pre-create an explicit game and fill it to one seat left, then race an
    // explicit join against an implicit join. Both target different games, so
    // neither should corrupt the other's roster.
    let app = app_with_players(2, 30_000);

    // Implicit lobby with one seat taken.
    let (s0, _) = join_lobby(&app, "ImplFirst").await;
    assert_eq!(s0, StatusCode::CREATED);

    // Explicit game with one seat taken.
    let explicit = create_game(&app, 2).await;
    let explicit_id = explicit["game_id"].as_str().unwrap().to_string();
    let join_resp = join(&app, &explicit_id, "ExplFirst").await;
    assert_eq!(join_resp.status(), StatusCode::CREATED);

    // Race: implicit join for the last implicit seat vs explicit join for the
    // last explicit seat.
    let app1 = app.clone();
    let app2 = app.clone();
    let explicit_id2 = explicit_id.clone();
    let h_impl = tokio::spawn(async move { join_lobby(&app1, "ImplSecond").await });
    let h_expl = tokio::spawn(async move {
        let resp = join(&app2, &explicit_id2, "ExplSecond").await;
        let status = resp.status();
        let body = json_body(resp).await;
        (status, body)
    });

    let r_impl = h_impl.await.unwrap();
    let r_expl = h_expl.await.unwrap();
    assert_eq!(r_impl.0, StatusCode::CREATED);
    assert_eq!(r_expl.0, StatusCode::CREATED);

    // Implicit roster stayed at 2.
    let impl_game_id = r_impl.1["game_id"].as_str().unwrap();
    let view_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/games/{impl_game_id}"))
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    let view = json_body(view_response).await;
    assert_eq!(view["players"].as_array().unwrap().len(), 2);
}
