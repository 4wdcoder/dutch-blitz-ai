mod common;

use std::{path::PathBuf, time::Duration};

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    response::Response,
    Router,
};
use common::{parse_sse, read_until};
use dutch_blitz_server::{build_app, AppState, GameRegistry, ReplayCatalog, ServerConfig};
use http_body_util::BodyExt as _;
use serde_json::{json, Value};
use tower::ServiceExt;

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

async fn read_full(response: Response) -> String {
    let mut body = response.into_body();
    let mut raw = String::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(5), body.frame()).await {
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

#[tokio::test]
async fn full_stream_emits_snapshot_activities_end_and_closes() {
    let app = app_with_root(&fixture_root());
    let started = std::time::Instant::now();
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
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );

    let raw = read_full(response).await;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(500),
        "paced replay should take at least 500ms at speed=2, took {:?}",
        elapsed
    );
    let frames = parse_sse(&raw);

    assert_eq!(frames[0].event, "snapshot");
    assert!(frames[0].id.is_none());
    assert!(frames[0].data.get("view").is_some());

    let catalog = ReplayCatalog::new(fixture_root());
    let data = catalog.load_game("demo", 0).await.expect("fixture loads");
    let expected_snapshot = serde_json::to_value(&data.snapshot).expect("snapshot serializes");
    assert_eq!(frames[0].data["view"], expected_snapshot);

    let activities: Vec<_> = frames.iter().filter(|f| f.event == "activity").collect();
    assert_eq!(activities.len(), 5);
    let ids: Vec<Option<String>> = activities.iter().map(|f| f.id.clone()).collect();
    assert_eq!(
        ids,
        (1..=5).map(|n| Some(n.to_string())).collect::<Vec<_>>()
    );
    let kinds: Vec<&str> = activities
        .iter()
        .map(|f| f.data["event"]["type"].as_str().expect("type"))
        .collect();
    assert_eq!(
        kinds,
        vec![
            "action",
            "action_rejected",
            "action",
            "round_ended",
            "game_ended"
        ]
    );
    for activity in &activities {
        assert!(activity.data.get("event").is_some());
        assert!(activity.data.get("view").is_some());
    }

    let end = frames.last().expect("end frame");
    assert_eq!(end.event, "end");
    assert_eq!(end.data, json!({"steps": 5}));
}

#[tokio::test]
async fn resume_after_skips_frames_and_selects_snapshot_view() {
    let app = app_with_root(&fixture_root());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/replays/demo/0/events?after=2&speed=2")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");

    let raw = read_until(response, |text| {
        parse_sse(text).iter().any(|f| f.event == "end")
    })
    .await;
    let frames = parse_sse(&raw);

    assert_eq!(frames[0].event, "snapshot");
    let catalog = ReplayCatalog::new(fixture_root());
    let data = catalog.load_game("demo", 0).await.expect("fixture loads");
    let frame2_view = serde_json::to_value(&data.frames[1].view).expect("view serializes");
    assert_eq!(frames[0].data["view"], frame2_view);

    let activities: Vec<_> = frames.iter().filter(|f| f.event == "activity").collect();
    assert_eq!(activities.len(), 3);
    for (i, activity) in activities.iter().enumerate() {
        assert_eq!(activity.id.as_deref(), Some((i + 3).to_string().as_str()));
    }
}

#[tokio::test]
async fn last_event_id_takes_precedence_over_stale_after() {
    let app = app_with_root(&fixture_root());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/replays/demo/0/events?after=0&speed=2")
                .header("last-event-id", "2")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");

    let raw = read_until(response, |text| {
        parse_sse(text).iter().any(|f| f.event == "end")
    })
    .await;
    let frames = parse_sse(&raw);
    let activities: Vec<_> = frames.iter().filter(|f| f.event == "activity").collect();
    assert_eq!(activities.len(), 3);
    for (i, activity) in activities.iter().enumerate() {
        assert_eq!(activity.id.as_deref(), Some((i + 3).to_string().as_str()));
    }
}

#[tokio::test]
async fn after_at_or_beyond_frame_count_returns_no_content() {
    let app = app_with_root(&fixture_root());
    for query in ["after=5", "after=6"] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/replays/demo/0/events?{}&speed=2", query))
                    .body(Body::empty())
                    .expect("valid request"),
            )
            .await
            .expect("router should respond");
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "{}", query);
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body should be readable");
        assert!(bytes.is_empty(), "{}", query);
    }
}

#[tokio::test]
async fn invalid_speed_returns_400_envelope_before_streaming() {
    let app = app_with_root(&fixture_root());
    for speed in ["3", "1.5", ""] {
        let uri = if speed.is_empty() {
            "/v1/replays/demo/0/events?speed=".to_string()
        } else {
            format!("/v1/replays/demo/0/events?speed={}", speed)
        };
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&uri)
                    .body(Body::empty())
                    .expect("valid request"),
            )
            .await
            .expect("router should respond");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{}", uri);
        assert_eq!(
            response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("application/json"),
            "{}",
            uri
        );
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body should be readable");
        let body: Value = serde_json::from_slice(&bytes).expect("JSON body");
        assert_eq!(body["error"]["code"], json!("invalid_request"), "{}", uri);
    }

    // Validation happens before catalog resolution.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/replays/missing/0/events?speed=3")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should be readable");
    let body: Value = serde_json::from_slice(&bytes).expect("JSON body");
    assert_eq!(body["error"]["code"], json!("invalid_request"));
}

#[tokio::test]
async fn traversal_missing_and_malformed_index_return_expected_errors() {
    let app = app_with_root(&fixture_root());

    // traversal
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/replays/%2e%2e/0/events?speed=2")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should be readable");
    let body: Value = serde_json::from_slice(&bytes).expect("JSON body");
    assert_eq!(body["error"]["code"], json!("invalid_replay_ref"));

    // malformed index
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/replays/demo/abc/events?speed=2")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should be readable");
    let body: Value = serde_json::from_slice(&bytes).expect("JSON body");
    assert_eq!(body["error"]["code"], json!("invalid_replay_ref"));

    // missing run
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/replays/missing/0/events?speed=2")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should be readable");
    let body: Value = serde_json::from_slice(&bytes).expect("JSON body");
    assert_eq!(body["error"]["code"], json!("replay_not_found"));

    // missing index in manifest
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/replays/demo/1/events?speed=2")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should be readable");
    let body: Value = serde_json::from_slice(&bytes).expect("JSON body");
    assert_eq!(body["error"]["code"], json!("replay_not_found"));
}

#[tokio::test]
async fn malformed_jsonl_returns_replay_invalid() {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let id = N.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("dbz-replay-sse-{}-{}", std::process::id(), id));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("demo")).expect("create run");
    fs::write(root.join("demo/manifest.json"), r#"{"seed":1,"games":1}"#).expect("manifest");
    fs::write(root.join("demo/1-0.jsonl"), "{not json\n").expect("bad jsonl");

    let app = app_with_root(&root);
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
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should be readable");
    let body: Value = serde_json::from_slice(&bytes).expect("JSON body");
    assert_eq!(body["error"]["code"], json!("replay_invalid"));

    let _ = fs::remove_dir_all(&root);
}

#[tokio::test]
async fn raw_body_has_no_hidden_material() {
    let app = app_with_root(&fixture_root());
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
    let raw = read_full(response).await;
    assert!(!raw.contains("p1:hidden:777"));
    for frame in parse_sse(&raw) {
        fn walk(value: &Value) {
            match value {
                Value::Object(entries) => {
                    for (key, child) in entries {
                        assert!(
                            !["card_id", "hidden", "hidden_cards", "hand_cards", "private"]
                                .contains(&key.as_str()),
                            "leaked hidden field {key}"
                        );
                        walk(child);
                    }
                }
                Value::Array(items) => items.iter().for_each(walk),
                Value::String(text) => assert!(!text.contains("p1:hidden:777")),
                _ => {}
            }
        }
        walk(&frame.data);
    }
}

#[tokio::test]
async fn synthetic_timestamps_are_strictly_increasing() {
    let app = app_with_root(&fixture_root());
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
    let raw = read_full(response).await;
    let frames = parse_sse(&raw);
    let activities: Vec<_> = frames.iter().filter(|f| f.event == "activity").collect();

    assert_eq!(activities.len(), 5);
    let timestamps: Vec<&str> = activities
        .iter()
        .map(|f| f.data["event"]["ts"].as_str().expect("ts"))
        .collect();
    for window in timestamps.windows(2) {
        assert!(
            window[0] < window[1],
            "emitted timestamps must be strictly increasing: {:?}",
            timestamps
        );
    }
}

#[tokio::test]
async fn dropped_client_does_not_break_subsequent_requests() {
    let app = app_with_root(&fixture_root());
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

    // Read the snapshot, then drop the body mid-pacing.
    let mut body = response.into_body();
    let mut raw = String::new();
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(2), body.frame())
            .await
            .expect("frame before timeout")
            .expect("body frame")
            .expect("frame ok");
        let chunk = frame.into_data().expect("data frame");
        raw.push_str(std::str::from_utf8(&chunk).expect("utf8"));
        if parse_sse(&raw).iter().any(|f| f.event == "snapshot") {
            break;
        }
    }
    drop(body);

    // Give the dropped generator a moment to cancel.
    tokio::time::sleep(Duration::from_millis(100)).await;

    // A second request must complete normally.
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
    let raw = read_full(response).await;
    let frames = parse_sse(&raw);
    assert!(frames.iter().any(|f| f.event == "end"));
}
