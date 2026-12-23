//! Concurrency tests for shared Dutch-pile plays.

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Router,
};
use dutch_blitz_server::{build_app, AppState, GameRegistry, ServerConfig};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

fn app_with_seed(seed: u64) -> Arc<Router> {
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid test bind address"),
        Some(std::path::PathBuf::from("logs")),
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
async fn concurrent_same_color_ones_both_apply() {
    use dutch_blitz_core::{Card, Color, HiddenGameState, PlayerState};
    use dutch_blitz_protocol::GameAction;
    use dutch_blitz_server::GameSlot;
    use std::sync::Arc;
    use uuid::Uuid;

    let config = dutch_blitz_core::GameConfig::new(2, 75, Some(1)).expect("valid test config");
    let slot = Arc::new(GameSlot::new(config));

    let alice_id = Uuid::new_v4();
    let bob_id = Uuid::new_v4();
    let dummy = |owner: &str| Card {
        id: format!("{}:red:9", owner),
        owner: owner.to_string(),
        color: Color::Red,
        number: 9,
    };
    let alice_card = Card {
        id: format!("{}:blue:1", alice_id),
        owner: alice_id.to_string(),
        color: Color::Blue,
        number: 1,
    };
    let bob_card = Card {
        id: format!("{}:blue:1", bob_id),
        owner: bob_id.to_string(),
        color: Color::Blue,
        number: 1,
    };

    let hidden = HiddenGameState {
        round: 1,
        players: vec![
            PlayerState {
                player_id: alice_id.to_string(),
                seat: 0,
                post_piles: vec![],
                blitz: vec![dummy(&alice_id.to_string()), alice_card.clone()],
                hand: vec![],
                wood: vec![],
            },
            PlayerState {
                player_id: bob_id.to_string(),
                seat: 1,
                post_piles: vec![],
                blitz: vec![dummy(&bob_id.to_string()), bob_card.clone()],
                hand: vec![],
                wood: vec![],
            },
        ],
        dutch_piles: vec![],
    };

    slot.load_hidden_state(hidden).expect("load hidden state");

    let slot1 = Arc::clone(&slot);
    let slot2 = Arc::clone(&slot);
    let a1 = alice_id;
    let a2 = bob_id;
    let c1 = alice_card.id.clone();
    let c2 = bob_card.id.clone();

    let h1 = tokio::spawn(async move {
        slot1.apply_action(
            a1,
            "ra".to_string(),
            GameAction::PlayToDutch {
                source: dutch_blitz_protocol::ActionSource::Blitz,
                card_id: c1,
                target_color: dutch_blitz_protocol::CardColor::Blue,
            },
        )
    });
    let h2 = tokio::spawn(async move {
        slot2.apply_action(
            a2,
            "rb".to_string(),
            GameAction::PlayToDutch {
                source: dutch_blitz_protocol::ActionSource::Blitz,
                card_id: c2,
                target_color: dutch_blitz_protocol::CardColor::Blue,
            },
        )
    });

    let (r1, r2) = tokio::join!(h1, h2);
    let o1 = r1.unwrap().unwrap();
    let o2 = r2.unwrap().unwrap();
    let _ = (o1, o2);

    let view_after = slot.view();
    let blue_piles = &view_after.dutch_piles.blue;
    assert_eq!(blue_piles.len(), 2, "expected two blue piles");
    for pile in blue_piles {
        assert_eq!(pile.top, Some(1));
    }
}

#[tokio::test]
async fn complete_pile_is_skipped_when_extending() {
    use dutch_blitz_core::{Card, Color, DutchPile, HiddenGameState, PlayerState};
    use dutch_blitz_protocol::GameAction;
    use dutch_blitz_server::GameSlot;
    use std::sync::Arc;
    use uuid::Uuid;

    let config = dutch_blitz_core::GameConfig::new(2, 75, Some(1)).expect("valid test config");
    let slot = Arc::new(GameSlot::new(config));

    let player_id = Uuid::new_v4();
    let play_card = Card {
        id: format!("{}:blue:4", player_id),
        owner: player_id.to_string(),
        color: Color::Blue,
        number: 4,
    };

    let complete_pile = DutchPile {
        color: Color::Blue,
        cards: (1..=10)
            .map(|n| Card {
                id: format!("x:blue:{}", n),
                owner: "x".to_string(),
                color: Color::Blue,
                number: n,
            })
            .collect(),
    };
    let accepting_pile = DutchPile {
        color: Color::Blue,
        cards: vec![
            Card {
                id: "y:blue:1".to_string(),
                owner: "y".to_string(),
                color: Color::Blue,
                number: 1,
            },
            Card {
                id: "y:blue:2".to_string(),
                owner: "y".to_string(),
                color: Color::Blue,
                number: 2,
            },
            Card {
                id: "y:blue:3".to_string(),
                owner: "y".to_string(),
                color: Color::Blue,
                number: 3,
            },
        ],
    };

    let hidden = HiddenGameState {
        round: 1,
        players: vec![PlayerState {
            player_id: player_id.to_string(),
            seat: 0,
            post_piles: vec![],
            blitz: vec![
                Card {
                    id: "dummy:red:9".to_string(),
                    owner: player_id.to_string(),
                    color: Color::Red,
                    number: 9,
                },
                play_card.clone(),
            ],
            hand: vec![],
            wood: vec![],
        }],
        dutch_piles: vec![complete_pile, accepting_pile],
    };

    slot.load_hidden_state(hidden).expect("load hidden state");

    let outcome = slot
        .apply_action(
            player_id,
            "a1".to_string(),
            GameAction::PlayToDutch {
                source: dutch_blitz_protocol::ActionSource::Blitz,
                card_id: play_card.id.clone(),
                target_color: dutch_blitz_protocol::CardColor::Blue,
            },
        )
        .expect("play should apply");

    let view = outcome.view;
    let blue = &view.dutch_piles.blue;
    assert_eq!(blue.len(), 2);
    // Complete pile untouched.
    assert_eq!(blue[0].top, Some(10));
    assert!(blue[0].complete);
    // Accepting pile extended to 4.
    assert_eq!(blue[1].top, Some(4));
    assert!(!blue[1].complete);
}

#[tokio::test]
async fn concurrent_plays_for_the_same_accepting_pile_apply_exactly_once() {
    use dutch_blitz_core::{Card, Color, DutchPile, HiddenGameState, PlayerState};
    use dutch_blitz_protocol::GameAction;
    use dutch_blitz_server::GameSlot;
    use std::sync::Arc;
    use uuid::Uuid;

    let config = dutch_blitz_core::GameConfig::new(2, 75, Some(1)).expect("valid test config");
    let slot = Arc::new(GameSlot::new(config));

    let alice_id = Uuid::new_v4();
    let bob_id = Uuid::new_v4();
    let blue1 = Card {
        id: "shared:blue:1".to_string(),
        owner: "shared".to_string(),
        color: Color::Blue,
        number: 1,
    };
    let dummy = |owner: &str| Card {
        id: format!("{}:red:9", owner),
        owner: owner.to_string(),
        color: Color::Red,
        number: 9,
    };
    let alice_card = Card {
        id: format!("{}:blue:2", alice_id),
        owner: alice_id.to_string(),
        color: Color::Blue,
        number: 2,
    };
    let bob_card = Card {
        id: format!("{}:blue:2", bob_id),
        owner: bob_id.to_string(),
        color: Color::Blue,
        number: 2,
    };

    let hidden = HiddenGameState {
        round: 1,
        players: vec![
            PlayerState {
                player_id: alice_id.to_string(),
                seat: 0,
                post_piles: vec![],
                blitz: vec![dummy(&alice_id.to_string()), alice_card.clone()],
                hand: vec![],
                wood: vec![],
            },
            PlayerState {
                player_id: bob_id.to_string(),
                seat: 1,
                post_piles: vec![],
                blitz: vec![dummy(&bob_id.to_string()), bob_card.clone()],
                hand: vec![],
                wood: vec![],
            },
        ],
        dutch_piles: vec![DutchPile {
            color: Color::Blue,
            cards: vec![blue1],
        }],
    };

    slot.load_hidden_state(hidden).expect("load hidden state");

    let slot1 = Arc::clone(&slot);
    let slot2 = Arc::clone(&slot);
    let a1 = alice_id;
    let a2 = bob_id;
    let c1 = alice_card.id.clone();
    let c2 = bob_card.id.clone();

    let h1 = tokio::spawn(async move {
        slot1.apply_action(
            a1,
            "ra".to_string(),
            GameAction::PlayToDutch {
                source: dutch_blitz_protocol::ActionSource::Blitz,
                card_id: c1,
                target_color: dutch_blitz_protocol::CardColor::Blue,
            },
        )
    });
    let h2 = tokio::spawn(async move {
        slot2.apply_action(
            a2,
            "rb".to_string(),
            GameAction::PlayToDutch {
                source: dutch_blitz_protocol::ActionSource::Blitz,
                card_id: c2,
                target_color: dutch_blitz_protocol::CardColor::Blue,
            },
        )
    });

    let (r1, r2) = tokio::join!(h1, h2);
    let r1 = r1.unwrap();
    let r2 = r2.unwrap();
    let ok_count = [&r1, &r2].iter().filter(|r| r.is_ok()).count();
    let invalid_count = [&r1, &r2]
        .iter()
        .filter(|r| matches!(r, Err(dutch_blitz_server::ActionError::InvalidMove)))
        .count();
    assert_eq!(ok_count, 1, "exactly one concurrent play should apply");
    assert_eq!(
        invalid_count, 1,
        "the losing concurrent play should be rejected as invalid"
    );

    let view_after = slot.view();
    // Exactly one applied: the first Blue 2 extends the pile to 2; the second
    // sees a top of 2 and cannot play a 2.
    let blue_piles = &view_after.dutch_piles.blue;
    assert_eq!(blue_piles.len(), 1);
    assert_eq!(blue_piles[0].top, Some(2));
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
async fn invalid_play_returns_error_and_records_no_activity() {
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
    let (status, body) = play(&app, &game_id, &alice_token, "bad-1", &card_id, "red").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "invalid_move");

    let view_after = get_view(&app, &game_id).await;
    assert_eq!(view_after["state_version"].as_u64().expect("v"), version_before);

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
