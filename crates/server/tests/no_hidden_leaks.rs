//! Focused cross-surface hidden-information leak check.
//!
//! Combines the committed `demo` replay fixture and a live game with known
//! hidden Blitz card ids, then asserts that replay JSON, replay SSE, live SSE,
//! and viewer HTML never expose hidden card ids or hidden-state fields.

mod common;

use std::path::PathBuf;

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Router,
};
use common::{parse_sse, read_more};
use dutch_blitz_server::{build_app, AppState, GameRegistry, ServerConfig};
use http_body_util::BodyExt as _;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

const HIDDEN_CARD_ID: &str = "p1:hidden:777";

const JSON_FORBIDDEN_FIELDS: &[&str] = &[
    "hidden",
    "hidden_cards",
    "hand_cards",
    "private",
    "player_token",
    "card_id",
];

fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/replays")
}

fn app_with_root(root: &std::path::Path) -> Router {
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid bind address"),
        Some(PathBuf::from("logs")),
        None,
        30_000,
        1_000,
        4,
    )
    .expect("valid config")
    .with_replay_root(root);
    build_app(AppState::new(config, GameRegistry::new()))
}

fn app_with_seed(seed: u64) -> (Router, GameRegistry) {
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid bind address"),
        Some(PathBuf::from("logs")),
        Some(seed),
        30_000,
        1_000,
        4,
    )
    .expect("valid config");
    let registry = GameRegistry::new();
    (build_app(AppState::new(config, registry.clone())), registry)
}

async fn get_raw(app: &Router, uri: &str) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should be readable");
    (status, String::from_utf8_lossy(&bytes).to_string())
}

async fn read_full(response: axum::response::Response) -> String {
    let mut body = response.into_body();
    let mut raw = String::new();
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), body.frame()).await {
            Ok(Some(Ok(frame))) => {
                let chunk = frame.into_data().expect("SSE data frame");
                raw.push_str(std::str::from_utf8(&chunk).expect("SSE body is UTF-8"));
            }
            Ok(Some(Err(_))) => panic!("SSE body frame error"),
            Ok(None) => break,
            Err(_) => panic!("SSE body did not finish in time"),
        }
    }
    raw
}

fn assert_json_clean(label: &str, value: &Value, hidden_ids: &[String]) {
    fn walk(label: &str, value: &Value, hidden_ids: &[String]) {
        match value {
            Value::Object(entries) => {
                for (key, child) in entries {
                    assert!(
                        !JSON_FORBIDDEN_FIELDS.contains(&key.as_str()),
                        "{label} leaked hidden field name {key}"
                    );
                    walk(label, child, hidden_ids);
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(label, item, hidden_ids);
                }
            }
            Value::String(text) => {
                for id in hidden_ids {
                    assert!(!text.contains(id), "{label} leaked hidden card id {id}");
                }
                // UUID-shaped tokens are not checked here: game ids legitimately appear.
            }
            _ => {}
        }
    }
    walk(label, value, hidden_ids);
}

fn contains_uuid(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 36 {
        return false;
    }
    for i in 0..=bytes.len() - 36 {
        let slice = &bytes[i..i + 36];
        if slice[8] == b'-' && slice[13] == b'-' && slice[18] == b'-' && slice[23] == b'-' {
            let groups = [0usize, 9, 14, 19, 24];
            let lengths = [8usize, 4, 4, 4, 12];
            let mut ok = true;
            for (g, len) in groups.iter().zip(lengths.iter()) {
                for j in 0..*len {
                    let b = slice[*g + j];
                    if !b.is_ascii_hexdigit() {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    break;
                }
            }
            if ok {
                let before_ok = i == 0 || !bytes[i - 1].is_ascii_hexdigit();
                let after_ok = i + 36 == bytes.len() || !bytes[i + 36].is_ascii_hexdigit();
                if before_ok && after_ok {
                    return true;
                }
            }
        }
    }
    false
}

fn contains_card_id_pattern(s: &str) -> bool {
    let bytes = s.as_bytes();
    let colors: [&[u8]; 4] = [b"blue", b"red", b"yellow", b"green"];
    for color in colors {
        let mut search_from = 0;
        while let Some(pos) = find_subslice(bytes, color, search_from) {
            if pos > 0 && bytes[pos - 1] == b':' {
                let mut j = pos as isize - 2;
                while j >= 0 && bytes[j as usize].is_ascii_digit() {
                    j -= 1;
                }
                if j >= 0 && bytes[j as usize].is_ascii_alphabetic() {
                    let boundary_ok = j == 0 || !bytes[(j - 1) as usize].is_ascii_alphanumeric();
                    if boundary_ok {
                        let after = pos + color.len();
                        if after + 1 < bytes.len()
                            && bytes[after] == b':'
                            && bytes[after + 1].is_ascii_digit()
                        {
                            return true;
                        }
                    }
                }
            }
            search_from = pos + color.len();
        }
    }
    false
}

fn find_subslice(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from > haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

#[tokio::test]
async fn cross_surface_no_hidden_leaks() {
    // ---- Replay catalog JSON surfaces ----
    let app = app_with_root(&fixture_root());
    let replay_hidden = vec![HIDDEN_CARD_ID.to_string()];

    // Non-vacuity: the committed fixture must actually contain the hidden card id.
    let fixture_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/replays/demo/4242-0.jsonl");
    let fixture_text = std::fs::read_to_string(&fixture_path).expect("fixture should be readable");
    assert!(
        fixture_text.contains(HIDDEN_CARD_ID),
        "fixture must contain the hidden card id for leak checks to be meaningful"
    );

    for uri in ["/v1/replays", "/v1/replays/demo"] {
        let (status, raw) = get_raw(&app, uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(
            !raw.contains(HIDDEN_CARD_ID),
            "replay catalog JSON {uri} leaked hidden card id"
        );
        let value: Value = serde_json::from_str(&raw).expect("valid JSON");
        assert_json_clean(
            &format!("replay catalog JSON {uri}"),
            &value,
            &replay_hidden,
        );
    }

    // ---- Replay SSE surface ----
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/replays/demo/0/events?speed=2")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(response.status(), StatusCode::OK);
    let raw = read_full(response).await;
    assert!(
        !raw.contains(HIDDEN_CARD_ID),
        "replay SSE leaked hidden card id"
    );
    for frame in parse_sse(&raw) {
        assert_json_clean("replay SSE frame", &frame.data, &replay_hidden);
    }

    // ---- Live SSE surface ----
    let (app, registry) = app_with_seed(6);
    // create + join + start a 2-player game
    let game_id = {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/games")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"player_count": 2, "seed": 6}).to_string(),
                    ))
                    .expect("valid create request"),
            )
            .await
            .expect("router should respond");
        assert_eq!(response.status(), StatusCode::CREATED);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        body["game_id"].as_str().unwrap().to_owned()
    };
    let (alice_token, bob_token) = {
        let mut tokens = Vec::new();
        for name in ["Alice", "Bob"] {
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
            assert_eq!(response.status(), StatusCode::CREATED);
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            tokens.push(body["player_token"].as_str().unwrap().to_owned());
        }
        (tokens[0].clone(), tokens[1].clone())
    };
    // start barrier
    let (a, b) = tokio::join!(
        app.clone().oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/start"))
                .header("authorization", format!("Bearer {alice_token}"))
                .body(Body::empty())
                .expect("valid start")
        ),
        app.clone().oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/start"))
                .header("authorization", format!("Bearer {bob_token}"))
                .body(Body::empty())
                .expect("valid start")
        )
    );
    assert_eq!(a.unwrap().status(), StatusCode::OK);
    assert_eq!(b.unwrap().status(), StatusCode::OK);

    // read blitz top card id for alice
    let (card_id, card_color) = {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/games/{game_id}"))
                    .body(Body::empty())
                    .expect("valid view request"),
            )
            .await
            .expect("router should respond");
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let card_id = body["players"][0]["blitz_top"]["id"]
            .as_str()
            .expect("blitz top card id")
            .to_owned();
        let card_color = body["players"][0]["blitz_top"]["color"]
            .as_str()
            .expect("blitz top card color")
            .to_owned();
        (card_id, card_color)
    };

    // subscribe to SSE
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/games/{game_id}/events"))
                .body(Body::empty())
                .expect("valid SSE request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let mut raw = String::new();
    read_more(&mut body, &mut raw, |text| {
        parse_sse(text)
            .first()
            .is_some_and(|f| f.event == "snapshot")
    })
    .await;

    // submit an action
    let action_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/actions"))
                .header("authorization", format!("Bearer {alice_token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "action_id": "act-1",
                        "action": {
                            "type": "play_to_dutch",
                            "source": {"pile": "blitz"},
                            "card_id": card_id,
                            "target_color": card_color
                        }
                    })
                    .to_string(),
                ))
                .expect("valid action request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(action_resp.status(), StatusCode::OK);

    let hidden_ids = registry
        .get_slot(Uuid::parse_str(&game_id).expect("game id"))
        .expect("game slot")
        .hidden_blitz_card_ids();
    assert!(!hidden_ids.is_empty(), "fixture should have hidden cards");

    read_more(&mut body, &mut raw, |text| {
        parse_sse(text).iter().any(|f| {
            f.event == "activity" && f.data["event"]["details"]["action"] == json!("play_to_dutch")
        })
    })
    .await;

    for id in &hidden_ids {
        assert!(!raw.contains(id), "live SSE leaked hidden card id {id}");
    }
    for frame in parse_sse(&raw) {
        assert_json_clean("live SSE frame", &frame.data, &hidden_ids);
    }

    // ---- Viewer HTML surfaces ----
    let (status, text) = get_raw(&app, &format!("/monitor/{game_id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_viewer_clean("viewer HTML (live monitor)", &text, &hidden_ids);

    let fixture_app = app_with_root(&fixture_root());
    for uri in [
        "/replay/demo/0",
        "/replay",
        "/replay/demo",
        "/monitor/00000000-0000-0000-0000-000000000000",
    ] {
        let (status, text) = get_raw(&fixture_app, uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_viewer_clean(&format!("viewer HTML {uri}"), &text, &replay_hidden);
    }
}

fn assert_viewer_clean(label: &str, text: &str, hidden_ids: &[String]) {
    for id in hidden_ids {
        assert!(!text.contains(id), "{label} leaked hidden card id {id}");
    }
    for forbidden in [
        "innerHTML",
        ".id",
        ".owner",
        "player_token",
        "card_id",
        "hidden:",
    ] {
        assert!(!text.contains(forbidden), "{label} leaked {forbidden}");
    }
    assert!(!contains_card_id_pattern(text), "{label} leaked a card id");
    assert!(!contains_uuid(text), "{label} leaked a UUID");
}
