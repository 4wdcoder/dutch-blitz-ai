//! Integration tests for the live game activity SSE stream.

mod common;

use std::{path::PathBuf, time::Duration};

use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
    response::Response,
    Router,
};
use common::{parse_sse, read_more, read_until};
use dutch_blitz_server::{build_app, AppState, GameRegistry, ServerConfig};
use http_body_util::BodyExt as _;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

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

async fn json_body(response: Response) -> Value {
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should be readable");
    serde_json::from_slice(&bytes).expect("body should be JSON")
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
    assert_eq!(response.status(), StatusCode::CREATED);
    json_body(response).await["game_id"]
        .as_str()
        .expect("game_id string")
        .to_owned()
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
    assert_eq!(response.status(), StatusCode::CREATED);
    json_body(response).await
}

async fn start(app: &Router, game_id: &str, token: &str) -> Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/start"))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("valid start request"),
        )
        .await
        .expect("router should respond")
}

fn token_of(body: &Value) -> String {
    body["player_token"]
        .as_str()
        .expect("player_token string")
        .to_owned()
}

async fn get_view(app: &Router, game_id: &str) -> Value {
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
    assert_eq!(response.status(), StatusCode::OK);
    json_body(response).await
}

async fn submit_action(app: &Router, game_id: &str, token: &str, action_id: &str, card_id: &str) {
    let response = app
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
                            "target_color": "blue"
                        }
                    })
                    .to_string(),
                ))
                .expect("valid action request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(response.status(), StatusCode::OK);
}

fn assert_no_hidden_material(raw: &str, hidden_ids: &[String]) {
    for id in hidden_ids {
        assert!(!raw.contains(id), "SSE leaked hidden card id {id}");
    }
    for frame in parse_sse(raw) {
        fn walk(value: &Value) {
            match value {
                Value::Object(entries) => {
                    for (key, child) in entries {
                        assert!(
                            !["hidden", "hidden_cards", "hand_cards", "private"]
                                .contains(&key.as_str()),
                            "SSE leaked hidden field {key}"
                        );
                        walk(child);
                    }
                }
                Value::Array(items) => items.iter().for_each(walk),
                _ => {}
            }
        }
        walk(&frame.data);
    }
}

async fn get_events(app: &Router, game_id: &str, last_event_id: Option<&str>) -> Response {
    let mut builder = Request::builder().uri(format!("/v1/games/{game_id}/events"));
    if let Some(id) = last_event_id {
        builder = builder.header("last-event-id", id);
    }
    app.clone()
        .oneshot(builder.body(Body::empty()).expect("valid SSE request"))
        .await
        .expect("router should respond")
}

#[tokio::test]
async fn unknown_game_returns_the_game_not_found_envelope() {
    let (app, _) = app_with_seed(6);
    let game_id = Uuid::new_v4();

    let response = get_events(&app, &game_id.to_string(), None).await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
    let body = json_body(response).await;
    assert_eq!(body["error"]["code"], json!("game_not_found"));
}

#[tokio::test]
async fn post_to_the_events_route_returns_method_not_allowed() {
    let (app, _) = app_with_seed(6);
    let game_id = create_game(&app, 6).await;

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/events"))
                .body(Body::empty())
                .expect("valid POST request"),
        )
        .await
        .expect("router should respond");

    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
    let body = json_body(response).await;
    assert_eq!(body["error"]["code"], json!("method_not_allowed"));
}

#[tokio::test]
async fn stream_starts_with_an_idless_snapshot() {
    let (app, _) = app_with_seed(6);
    let game_id = create_game(&app, 6).await;

    let response = get_events(&app, &game_id, None).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/event-stream")
    );
    let game_id_for_assert = game_id.clone();
    let raw = read_until(response, |text| {
        parse_sse(text).first().is_some_and(|frame| {
            frame.event == "snapshot" && frame.data["view"]["game_id"] == json!(game_id_for_assert)
        })
    })
    .await;
    let frames = parse_sse(&raw);
    assert_eq!(frames[0].event, "snapshot");
    assert!(frames[0].id.is_none());
    assert_eq!(frames[0].data["view"]["game_id"], json!(game_id));
}

async fn started_game_with_one_action(app: &Router) -> String {
    let game_id = create_game(app, 6).await;
    let alice = join(app, &game_id, "Alice").await;
    let bob = join(app, &game_id, "Bob").await;
    let alice_token = token_of(&alice);
    let bob_token = token_of(&bob);
    let (alice_start, bob_start) = tokio::join!(
        start(app, &game_id, &alice_token),
        start(app, &game_id, &bob_token)
    );
    assert_eq!(alice_start.status(), StatusCode::OK);
    assert_eq!(bob_start.status(), StatusCode::OK);
    let card_id = get_view(app, &game_id).await["players"][0]["blitz_top"]["id"]
        .as_str()
        .expect("blitz top card id")
        .to_owned();
    submit_action(app, &game_id, &alice_token, "act-1", &card_id).await;
    game_id
}

async fn ring_seqs(app: &Router, game_id: &str) -> Vec<u64> {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/games/{game_id}/activity"))
                .body(Body::empty())
                .expect("valid activity request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(response.status(), StatusCode::OK);
    json_body(response)
        .await
        .as_array()
        .expect("activity array")
        .iter()
        .map(|event| event["seq"].as_u64().expect("event seq"))
        .collect()
}

fn assert_replays_last_ring_event(raw: &str, last_seq: u64) {
    let frames = parse_sse(raw);
    assert_eq!(frames[0].event, "snapshot");
    let replayed = frames
        .iter()
        .filter(|frame| frame.event == "activity")
        .collect::<Vec<_>>();
    assert_eq!(replayed.len(), 1, "only the missed ring event is replayed");
    let expected_id = last_seq.to_string();
    assert_eq!(replayed[0].id.as_deref(), Some(expected_id.as_str()));
    assert_eq!(replayed[0].data["event"]["seq"], json!(last_seq));
    assert!(replayed[0].data["view"]["game_id"].is_string());
}

#[tokio::test]
async fn after_query_replays_the_missed_ring_event() {
    let (app, _) = app_with_seed(6);
    let game_id = started_game_with_one_action(&app).await;
    let last_seq = *ring_seqs(&app, &game_id)
        .await
        .last()
        .expect("ring has the submitted action");

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/games/{game_id}/events?after={}", last_seq - 1))
                .body(Body::empty())
                .expect("valid SSE request"),
        )
        .await
        .expect("router should respond");
    let raw = read_until(response, |text| {
        parse_sse(text)
            .iter()
            .any(|frame| frame.event == "activity")
    })
    .await;

    assert_replays_last_ring_event(&raw, last_seq);
}

#[tokio::test]
async fn last_event_id_replays_the_missed_ring_event() {
    let (app, _) = app_with_seed(6);
    let game_id = started_game_with_one_action(&app).await;
    let last_seq = *ring_seqs(&app, &game_id)
        .await
        .last()
        .expect("ring has the submitted action");

    let response = get_events(&app, &game_id, Some(&(last_seq - 1).to_string())).await;
    let raw = read_until(response, |text| {
        parse_sse(text)
            .iter()
            .any(|frame| frame.event == "activity")
    })
    .await;

    assert_replays_last_ring_event(&raw, last_seq);
}

async fn assert_after_query_envelope(app: &Router, game_id: &str, query: &str) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/games/{game_id}/events?{query}"))
                .body(Body::empty())
                .expect("valid SSE request"),
        )
        .await
        .expect("router should respond");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json"),
        "malformed ?after= must use the JSON error envelope"
    );
    let body = json_body(response).await;
    assert_eq!(body["error"]["code"], json!("invalid_request"));
}

#[tokio::test]
async fn malformed_after_query_returns_the_error_envelope() {
    let (app, _) = app_with_seed(6);
    let game_id = create_game(&app, 6).await;

    assert_after_query_envelope(&app, &game_id, "after=abc").await;
    assert_after_query_envelope(&app, &game_id, "after=").await;
}

#[tokio::test]
async fn last_event_id_takes_precedence_over_the_after_query() {
    let (app, _) = app_with_seed(6);
    let game_id = started_game_with_one_action(&app).await;
    let last_seq = *ring_seqs(&app, &game_id)
        .await
        .last()
        .expect("ring has the submitted action");

    // `?after=` claims the client is up to date while the reconnect header
    // asks for the missed event: `Last-Event-ID` (what `EventSource` sends
    // automatically) must win over the manual parameter.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/games/{game_id}/events?after={last_seq}"))
                .header("last-event-id", (last_seq - 1).to_string())
                .body(Body::empty())
                .expect("valid SSE request"),
        )
        .await
        .expect("router should respond");
    let raw = read_until(response, |text| {
        parse_sse(text)
            .iter()
            .any(|frame| frame.event == "activity")
    })
    .await;

    assert_replays_last_ring_event(&raw, last_seq);
}

#[tokio::test]
async fn an_up_to_date_client_does_not_receive_ring_events() {
    let (app, _) = app_with_seed(6);
    let game_id = started_game_with_one_action(&app).await;
    let last_seq = *ring_seqs(&app, &game_id)
        .await
        .last()
        .expect("ring has the submitted action");

    let response = get_events(&app, &game_id, Some(&last_seq.to_string())).await;
    let mut body = response.into_body();
    let mut raw = String::new();
    read_more(&mut body, &mut raw, |text| {
        parse_sse(text)
            .first()
            .is_some_and(|frame| frame.event == "snapshot")
    })
    .await;
    assert!(
        tokio::time::timeout(Duration::from_millis(300), body.frame())
            .await
            .is_err(),
        "no ring event should be replayed to an up-to-date client"
    );
}

#[tokio::test]
async fn submitted_action_appears_as_public_activity() {
    let (app, registry) = app_with_seed(6);
    let game_id = create_game(&app, 6).await;
    let alice = join(&app, &game_id, "Alice").await;
    let bob = join(&app, &game_id, "Bob").await;
    let alice_token = token_of(&alice);
    let bob_token = token_of(&bob);
    let (alice_start, bob_start) = tokio::join!(
        start(&app, &game_id, &alice_token),
        start(&app, &game_id, &bob_token)
    );
    assert_eq!(alice_start.status(), StatusCode::OK);
    assert_eq!(bob_start.status(), StatusCode::OK);
    let card_id = get_view(&app, &game_id).await["players"][0]["blitz_top"]["id"]
        .as_str()
        .expect("blitz top card id")
        .to_owned();
    let response = get_events(&app, &game_id, None).await;
    let mut body = response.into_body();
    let mut raw = String::new();
    read_more(&mut body, &mut raw, |text| {
        parse_sse(text)
            .first()
            .is_some_and(|frame| frame.event == "snapshot")
    })
    .await;
    submit_action(&app, &game_id, &alice_token, "act-1", &card_id).await;
    let hidden_ids = registry
        .get_slot(Uuid::parse_str(&game_id).expect("game id"))
        .expect("game slot")
        .hidden_blitz_card_ids();
    assert!(!hidden_ids.is_empty(), "fixture should have hidden cards");
    read_more(&mut body, &mut raw, |text| {
        parse_sse(text).iter().any(|frame| {
            frame.event == "activity"
                && frame.data["event"]["details"]["action"] == json!("play_to_dutch")
        })
    })
    .await;

    let frames = parse_sse(&raw);
    assert_eq!(frames[0].event, "snapshot");
    let snapshot_version = frames[0].data["view"]["state_version"]
        .as_u64()
        .expect("snapshot view state_version");
    let activity = frames
        .iter()
        .find(|frame| frame.event == "activity")
        .expect("activity frame");
    let id = activity.id.as_deref().expect("activity id");
    let seq = activity.data["event"]["seq"].as_u64().expect("event seq");
    assert_eq!(id, seq.to_string());
    assert_eq!(activity.data["event"]["type"], json!("action"));
    assert_eq!(activity.data["event"]["game_id"], json!(game_id));
    assert_eq!(activity.data["view"]["game_id"], json!(game_id));
    // The activity view must be the latest view at send time (post-action),
    // not the view captured in the seed snapshot before the action.
    assert!(
        activity.data["view"]["state_version"]
            .as_u64()
            .is_some_and(|version| version > snapshot_version),
        "activity view state_version {} must exceed snapshot state_version {snapshot_version}",
        activity.data["view"]["state_version"]
    );
    assert_no_hidden_material(&raw, &hidden_ids);
}

/// Issue #1 regression: with a monitoring client connected to the live
/// events stream, firing the shutdown signal must end the stream and let
/// the serve future complete — before the fix, graceful shutdown waited
/// forever on the endless SSE response.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn graceful_shutdown_closes_live_stream_and_serve_exits() {
    use tokio::net::TcpStream;

    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid bind address"),
        Some(PathBuf::from("logs")),
        Some(7),
        30_000,
        1_000,
        4,
    )
    .expect("valid config");
    let state = AppState::new(config, GameRegistry::new());
    let router = build_app(state.clone());
    let game_id = create_game(&router, 7).await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test listener");
    let addr = listener.local_addr().expect("listener address");
    let serve_state = state.clone();
    let serve_task = tokio::spawn(async move {
        axum::serve(listener, build_app(serve_state.clone()))
            .with_graceful_shutdown(async move {
                let mut rx = serve_state.shutdown_receiver();
                let _ = rx.changed().await;
            })
            .await
    });

    let stream = TcpStream::connect(addr).await.expect("connect");
    let request = format!(
        "GET /v1/games/{game_id}/events HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\nConnection: close\r\n\r\n"
    );
    let mut written = 0;
    while written < request.len() {
        stream.writable().await.expect("stream writable");
        match stream.try_write(&request.as_bytes()[written..]) {
            Ok(n) => written += n,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(error) => panic!("write events request: {error}"),
        }
    }

    // Read (via readable/try_read, avoiding an io-util feature) until the
    // snapshot frame proves the stream is established.
    let mut received = Vec::new();
    let mut buf = [0u8; 1024];
    let read_until_snapshot = async {
        while !String::from_utf8_lossy(&received).contains("event: snapshot") {
            stream.readable().await.expect("stream readable");
            match stream.try_read(&mut buf) {
                Ok(0) => break,
                Ok(n) => received.extend_from_slice(&buf[..n]),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => panic!("read snapshot: {error}"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), read_until_snapshot)
        .await
        .expect("snapshot should arrive before shutdown");
    assert!(
        String::from_utf8_lossy(&received).contains("event: snapshot"),
        "stream established before shutdown"
    );

    state.trigger_shutdown();

    // The server ends the SSE stream and closes the connection: reads
    // reach EOF promptly instead of hanging on keep-alives.
    let read_to_eof = async {
        loop {
            stream.readable().await.expect("stream readable");
            match stream.try_read(&mut buf) {
                Ok(0) => break,
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => panic!("read to EOF: {error}"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), read_to_eof)
        .await
        .expect("stream should EOF promptly after shutdown");

    let serve_result = tokio::time::timeout(Duration::from_secs(5), serve_task)
        .await
        .expect("serve should exit promptly after shutdown");
    serve_result
        .expect("serve task should not panic")
        .expect("serve should succeed");
}
