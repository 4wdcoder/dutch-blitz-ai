//! Concurrency tests for shared Dutch-pile plays.

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Router,
};
use dutch_blitz_server::{build_app, AppState, GameRegistry, ServerConfig};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::task::JoinHandle;
use tower::ServiceExt;
use uuid::Uuid;

fn app_with_seed(seed: u64) -> Arc<Router> {
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid test bind address"),
        std::path::PathBuf::from("logs"),
        Some(seed),
        5_000,
        1_000,
        4,
    )
    .expect("valid test config");
    Arc::new(build_app(AppState::new(config, GameRegistry::new())))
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

async fn play(
    app: &Arc<Router>,
    game_id: &str,
    token: &str,
    action_id: &str,
    card_id: &str,
    color: &str,
) -> (StatusCode, Value) {
    let response = app
        .as_ref()
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/actions"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "action_id": action_id,
                        "action": {
                            "type": "play_to_dutch",
                            "source": {"pile": "blitz"},
                            "card_id": card_id,
                            "target_color": color
                        }
                    })
                    .to_string(),
                ))
                .expect("valid action request"),
        )
        .await
        .expect("router should respond");
    let status = response.status();
    let body = json_body(response).await;
    (status, body)
}

async fn get_view(app: &Router, game_id: &str) -> Value {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/games/{game_id}"))
                .body(Body::empty())
                .expect("valid get"),
        )
        .await
        .expect("router should respond");
    json_body(response).await
}

#[tokio::test]
async fn concurrent_plays_for_the_same_dutch_card_apply_exactly_once() {
    // seed 6 gives both players a Blitz top of Blue 1.
    let app = app_with_seed(6);
    let game_id = create_game(&app, 6).await;
    let alice = join(&app, &game_id, "Alice").await;
    let bob = join(&app, &game_id, "Bob").await;
    let alice_token = token_of(&alice);
    let bob_token = token_of(&bob);
    let _ = start(&app, &game_id, &alice_token).await;
    let _ = start(&app, &game_id, &bob_token).await;

    let view = get_view(&app, &game_id).await;
    let version_before = view["state_version"].as_u64().expect("v");
    let alice_blitz_top = view["players"][0]["blitz_top"]["id"]
        .as_str()
        .expect("alice blitz top")
        .to_owned();
    let bob_blitz_top = view["players"][1]["blitz_top"]["id"]
        .as_str()
        .expect("bob blitz top")
        .to_owned();

    let app1 = Arc::clone(&app);
    let app2 = Arc::clone(&app);
    let gid1 = game_id.clone();
    let gid2 = game_id.clone();
    let t1 = alice_token.clone();
    let t2 = bob_token.clone();
    let c1 = alice_blitz_top.clone();
    let c2 = bob_blitz_top.clone();

    let h1: JoinHandle<(StatusCode, Value)> =
        tokio::spawn(async move { play(&app1, &gid1, &t1, "race-a", &c1, "blue").await });
    let h2: JoinHandle<(StatusCode, Value)> =
        tokio::spawn(async move { play(&app2, &gid2, &t2, "race-b", &c2, "blue").await });

    let (r1, r2) = tokio::join!(h1, h2);
    let (s1, b1) = r1.expect("task 1");
    let (s2, b2) = r2.expect("task 2");
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);

    let v1 = b1["state_version"].as_u64().expect("v1");
    let v2 = b2["state_version"].as_u64().expect("v2");

    let view_after = get_view(&app, &game_id).await;
    let version_after = view_after["state_version"].as_u64().expect("va");
    // Exactly one applied play: version increments by exactly 1.
    assert_eq!(
        version_after,
        version_before + 1,
        "expected exactly one apply"
    );

    // Dutch pile holds exactly the winner's card.
    let dutch_top = view_after["dutch_piles"]["blue"]["top"]
        .as_u64()
        .expect("dutch top");
    assert_eq!(dutch_top, 1);

    // The loser's response view should reflect the applied Dutch top.
    let (loser_view, loser_idx, loser_blitz_top) = if v1 == version_before {
        (&b1, 0usize, alice_blitz_top.clone())
    } else {
        (&b2, 1usize, bob_blitz_top.clone())
    };
    assert_eq!(
        loser_view["view"]["dutch_piles"]["blue"]["top"].as_u64(),
        Some(1),
        "loser must see the applied Dutch top"
    );
    // The loser's own Blitz top is unchanged (its card was not consumed).
    assert_eq!(
        loser_view["view"]["players"][loser_idx]["blitz_top"]["id"].as_str(),
        Some(loser_blitz_top.as_str()),
        "loser's blitz top must be unchanged on a no-op"
    );
    // loser's own blitz top unchanged (its card was not consumed on a no-op)
    // (best-effort: the no-op returns the post-apply view, so blitz top may differ;
    //  we only assert the version did not advance beyond +1 globally, already done.)
    let _ = (v1, v2);
}

#[tokio::test]
async fn idempotent_replay_returns_the_original_response() {
    let app = app_with_seed(6);
    let game_id = create_game(&app, 6).await;
    let alice = join(&app, &game_id, "Alice").await;
    let bob = join(&app, &game_id, "Bob").await;
    let alice_token = token_of(&alice);
    let bob_token = token_of(&bob);
    let _ = start(&app, &game_id, &alice_token).await;
    let _ = start(&app, &game_id, &bob_token).await;

    let view = get_view(&app, &game_id).await;
    let card_id = view["players"][0]["blitz_top"]["id"]
        .as_str()
        .expect("blitz top")
        .to_owned();

    let (s1, b1) = play(&app, &game_id, &alice_token, "idem-1", &card_id, "blue").await;
    assert_eq!(s1, StatusCode::OK);
    let v1 = b1["state_version"].as_u64().expect("v1");

    // Replay with the same action_id and payload.
    let (s2, b2) = play(&app, &game_id, &alice_token, "idem-1", &card_id, "blue").await;
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(b2["state_version"].as_u64().expect("v2"), v1);
    assert_eq!(b1["view"], b2["view"]);
}

#[tokio::test]
async fn conflicting_payload_with_same_action_id_is_rejected() {
    let app = app_with_seed(6);
    let game_id = create_game(&app, 6).await;
    let alice = join(&app, &game_id, "Alice").await;
    let bob = join(&app, &game_id, "Bob").await;
    let alice_token = token_of(&alice);
    let bob_token = token_of(&bob);
    let _ = start(&app, &game_id, &alice_token).await;
    let _ = start(&app, &game_id, &bob_token).await;

    let view = get_view(&app, &game_id).await;
    let card_id = view["players"][0]["blitz_top"]["id"]
        .as_str()
        .expect("blitz top")
        .to_owned();

    let (s1, _) = play(&app, &game_id, &alice_token, "conflict-1", &card_id, "blue").await;
    assert_eq!(s1, StatusCode::OK);

    // Reuse the same action_id with a different payload (different target color).
    let (s2, body2) = play(&app, &game_id, &alice_token, "conflict-1", &card_id, "red").await;
    assert_eq!(s2, StatusCode::CONFLICT);
    assert_eq!(body2["error"]["code"], "action_id_conflict");
}

#[tokio::test]
async fn invalid_play_is_a_silent_noop_and_records_no_activity() {
    let registry = GameRegistry::new();
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid test bind address"),
        std::path::PathBuf::from("logs"),
        Some(6),
        5_000,
        1_000,
        4,
    )
    .expect("valid test config");
    let app = Arc::new(build_app(AppState::new(config, registry.clone())));

    let game_id = create_game(&app, 6).await;
    let game_uuid = Uuid::parse_str(&game_id).expect("valid game uuid");

    let alice = join(&app, &game_id, "Alice").await;
    let bob = join(&app, &game_id, "Bob").await;
    let alice_token = token_of(&alice);
    let bob_token = token_of(&bob);
    let _ = start(&app, &game_id, &alice_token).await;
    let _ = start(&app, &game_id, &bob_token).await;

    let view = get_view(&app, &game_id).await;
    let version_before = view["state_version"].as_u64().expect("v");

    let (activity_before, records_before) = if let Some(slot) = registry.get_slot(game_uuid) {
        (slot.activity().len(), slot.action_records().len())
    } else {
        (0, 0)
    };

    // Invalid: wrong color for the card.
    let card_id = view["players"][0]["blitz_top"]["id"]
        .as_str()
        .expect("blitz top")
        .to_owned();
    let (status, body) = play(&app, &game_id, &alice_token, "noop-1", &card_id, "red").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["state_version"].as_u64().expect("v"), version_before);

    if let Some(slot) = registry.get_slot(game_uuid) {
        assert_eq!(
            slot.activity().len(),
            activity_before,
            "invalid play must not emit an activity event"
        );
        assert_eq!(
            slot.action_records().len(),
            records_before,
            "invalid play must not write an action record"
        );
    }
}
