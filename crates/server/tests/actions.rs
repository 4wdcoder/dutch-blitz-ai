//! Tests for playing a Blitz card to a Dutch pile.

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Router,
};
use dutch_blitz_server::{build_app, AppState, GameRegistry, ServerConfig};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

fn app_with_seed(seed: u64) -> Router {
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid test bind address"),
        Some(std::path::PathBuf::from("logs")),
        Some(seed),
        5_000,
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

async fn create_game(app: &Router, seed: u64) -> String {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/games")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"player_count": 2, "seed": seed}).to_string(),
                ))
                .expect("valid create request"),
        )
        .await
        .expect("router should respond");
    let body = json_body(response).await;
    body["game_id"].as_str().expect("game_id").to_owned()
}

async fn join(app: &Router, game_id: &str, name: &str) -> Value {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/players"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"name": name}).to_string()))
                .expect("valid join request"),
        )
        .await
        .expect("router should respond");
    json_body(response).await
}

async fn start(app: &Router, game_id: &str, token: &str) -> Value {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/start"))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("valid start request"),
        )
        .await
        .expect("router should respond");
    json_body(response).await
}

fn token_of(body: &Value) -> String {
    body["player_token"].as_str().expect("token").to_owned()
}

#[tokio::test]
async fn valid_blitz_play_increments_version_and_reveals_next() {
    // seed 6 has alice blitz top == 1
    let app = app_with_seed(6);
    let game_id = create_game(&app, 6).await;
    let alice = join(&app, &game_id, "Alice").await;
    let bob = join(&app, &game_id, "Bob").await;
    let alice_token = token_of(&alice);
    let bob_token = token_of(&bob);
    let _ = start(&app, &game_id, &alice_token).await;
    let _ = start(&app, &game_id, &bob_token).await;

    // get current view via GET
    let get_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/games/{game_id}"))
                .body(Body::empty())
                .expect("valid get"),
        )
        .await
        .expect("router should respond");
    let view_before = json_body(get_resp).await;
    let version_before = view_before["state_version"].as_u64().expect("v");
    let blitz_top_before = view_before["players"][0]["blitz_top"]["id"]
        .as_str()
        .expect("blitz top")
        .to_owned();

    let card_id = blitz_top_before.clone();
    let action_body = json!({
        "action_id": "act-1",
        "action": {
            "type": "play_to_dutch",
            "source": {"pile": "blitz"},
            "card_id": card_id,
            "target_color": "blue"
        }
    });

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/actions"))
                .header("authorization", format!("Bearer {alice_token}"))
                .header("content-type", "application/json")
                .body(Body::from(action_body.to_string()))
                .expect("valid action request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    let version_after = body["state_version"].as_u64().expect("v");
    assert!(version_after > version_before);
    assert_eq!(
        body["view"]["dutch_piles"]["blue"][0]["cards"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // blitz top revealed
    assert_ne!(
        body["view"]["players"][0]["blitz_top"]["id"]
            .as_str()
            .unwrap(),
        card_id
    );
}

#[tokio::test]
async fn invalid_play_returns_invalid_move_error() {
    let app = app_with_seed(6);
    let game_id = create_game(&app, 6).await;
    let alice = join(&app, &game_id, "Alice").await;
    let bob = join(&app, &game_id, "Bob").await;
    let alice_token = token_of(&alice);
    let bob_token = token_of(&bob);
    let _ = start(&app, &game_id, &alice_token).await;
    let _ = start(&app, &game_id, &bob_token).await;

    // Use a card_id that doesn't match blitz top (invalid)
    let get_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/games/{game_id}"))
                .body(Body::empty())
                .expect("valid get"),
        )
        .await
        .expect("router should respond");
    let view_before = json_body(get_resp).await;
    let version_before = view_before["state_version"].as_u64().expect("v");

    let action_body = json!({
        "action_id": "act-invalid",
        "action": {
            "type": "play_to_dutch",
            "source": {"pile": "blitz"},
            "card_id": "not-a-real-card",
            "target_color": "blue"
        }
    });

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/actions"))
                .header("authorization", format!("Bearer {alice_token}"))
                .header("content-type", "application/json")
                .body(Body::from(action_body.to_string()))
                .expect("valid action request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = json_body(response).await;
    assert_eq!(body["error"]["code"], "invalid_move");

    let get_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/games/{game_id}"))
                .body(Body::empty())
                .expect("valid get"),
        )
        .await
        .expect("router should respond");
    let view_after = json_body(get_resp).await;
    assert_eq!(view_after["state_version"], version_before);
}

#[tokio::test]
async fn idempotent_replay_returns_same_response() {
    let app = app_with_seed(6);
    let game_id = create_game(&app, 6).await;
    let alice = join(&app, &game_id, "Alice").await;
    let bob = join(&app, &game_id, "Bob").await;
    let alice_token = token_of(&alice);
    let bob_token = token_of(&bob);
    let _ = start(&app, &game_id, &alice_token).await;
    let _ = start(&app, &game_id, &bob_token).await;

    let get_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/games/{game_id}"))
                .body(Body::empty())
                .expect("valid get"),
        )
        .await
        .expect("router should respond");
    let view_before = json_body(get_resp).await;
    let card_id = view_before["players"][0]["blitz_top"]["id"]
        .as_str()
        .expect("blitz top")
        .to_owned();

    let action_body = json!({
        "action_id": "act-idem",
        "action": {
            "type": "play_to_dutch",
            "source": {"pile": "blitz"},
            "card_id": card_id,
            "target_color": "blue"
        }
    });

    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/actions"))
                .header("authorization", format!("Bearer {alice_token}"))
                .header("content-type", "application/json")
                .body(Body::from(action_body.to_string()))
                .expect("valid action request"),
        )
        .await
        .expect("router should respond");
    let b1 = json_body(r1).await;

    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/actions"))
                .header("authorization", format!("Bearer {alice_token}"))
                .header("content-type", "application/json")
                .body(Body::from(action_body.to_string()))
                .expect("valid action request"),
        )
        .await
        .expect("router should respond");
    let b2 = json_body(r2).await;

    assert_eq!(b1["state_version"], b2["state_version"]);
    assert_eq!(b1["view"], b2["view"]);
}

#[tokio::test]
async fn no_hidden_card_data_in_action_response() {
    let registry = GameRegistry::new();
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid test bind address"),
        Some(std::path::PathBuf::from("logs")),
        Some(6),
        5_000,
        1_000,
        4,
    )
    .expect("valid test config");
    let app = build_app(AppState::new(config, registry.clone()));

    let game_id = create_game(&app, 6).await;
    let game_uuid = Uuid::parse_str(&game_id).expect("valid game uuid");
    let alice = join(&app, &game_id, "Alice").await;
    let bob = join(&app, &game_id, "Bob").await;
    let alice_token = token_of(&alice);
    let bob_token = token_of(&bob);
    let _ = start(&app, &game_id, &alice_token).await;
    let _ = start(&app, &game_id, &bob_token).await;

    let get_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/games/{game_id}"))
                .body(Body::empty())
                .expect("valid get"),
        )
        .await
        .expect("router should respond");
    let view_before = json_body(get_resp).await;
    let card_id = view_before["players"][0]["blitz_top"]["id"]
        .as_str()
        .expect("blitz top")
        .to_owned();

    let action_body = json!({
        "action_id": "act-hidden",
        "action": {
            "type": "play_to_dutch",
            "source": {"pile": "blitz"},
            "card_id": card_id,
            "target_color": "blue"
        }
    });

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/actions"))
                .header("authorization", format!("Bearer {alice_token}"))
                .header("content-type", "application/json")
                .body(Body::from(action_body.to_string()))
                .expect("valid action request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    let raw = body.to_string();

    if let Some(slot) = registry.get_slot(game_uuid) {
        for hidden_id in slot.hidden_blitz_card_ids() {
            assert!(
                !raw.contains(&hidden_id),
                "action response leaked hidden blitz card {hidden_id}"
            );
        }
        // activity records should not contain hidden ids
        for record in slot.action_records() {
            let rec_json = serde_json::to_string(&record).expect("serialize record");
            for hidden_id in slot.hidden_blitz_card_ids() {
                assert!(
                    !rec_json.contains(&hidden_id),
                    "action record leaked hidden blitz card {hidden_id}"
                );
            }
        }
        // activity events
        for ev in slot.activity() {
            let ev_json = serde_json::to_string(&ev).expect("serialize event");
            for hidden_id in slot.hidden_blitz_card_ids() {
                assert!(
                    !ev_json.contains(&hidden_id),
                    "activity event leaked hidden blitz card {hidden_id}"
                );
            }
        }
    }
    assert!(!raw.contains("player_token"));
}
