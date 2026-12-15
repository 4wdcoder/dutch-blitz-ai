use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    response::IntoResponse,
    Router,
};
use dutch_blitz_protocol::GamePhase;
use dutch_blitz_server::{
    build_app, replay::ReplayCatalog, ApiError, AppState, GameRegistry, ServerConfig,
};
use serde_json::{json, Value};
use tower::ServiceExt;

static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new() -> Self {
        let id = NEXT_ROOT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("dbz-replays-http-{}-{id}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp replay root");
        Self { path }
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.path.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(path, contents).expect("write test file");
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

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

async fn get_json(app: &Router, uri: &str) -> (StatusCode, Value) {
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
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body)
}

fn error_status(error: ApiError) -> StatusCode {
    error.into_response().status()
}

const HIDDEN_CARD_ID: &str = "p1:hidden:777";
const FORBIDDEN_KEYS: [&str; 5] = ["card_id", "hidden", "hidden_cards", "hand_cards", "private"];

fn assert_no_hidden_material(label: &str, value: &Value) {
    fn walk(label: &str, value: &Value) {
        match value {
            Value::Object(entries) => {
                for (key, child) in entries {
                    assert!(
                        !FORBIDDEN_KEYS.contains(&key.as_str()),
                        "{label} leaked hidden field name {key}"
                    );
                    walk(label, child);
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(label, item);
                }
            }
            Value::String(text) => {
                assert!(
                    !text.contains(HIDDEN_CARD_ID),
                    "{label} leaked hidden card id"
                );
            }
            _ => {}
        }
    }
    walk(label, value);
}

#[tokio::test]
async fn run_listing_returns_the_fixture_run() {
    let app = app_with_root(&fixture_root());

    let (status, body) = get_json(&app, "/v1/replays").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        serde_json::json!([{"name": "demo", "seed": 4242, "games": 1}])
    );
}

#[tokio::test]
async fn run_listing_skips_manifests_outside_the_limits() {
    let root = TempRoot::new();
    root.write("good/manifest.json", r#"{"seed": 7, "games": 1}"#);
    root.write(
        "too-many-games/manifest.json",
        r#"{"seed": 8, "games": 10001}"#,
    );
    // Padding beyond replay's derived manifest cap (64 KiB base + 10,000
    // games × 2,048 bytes = 20,545,536 bytes; see replay.rs constants).
    // Keep in sync if that derivation changes.
    let oversized = json!({
        "seed": 9,
        "games": 1,
        "padding": "x".repeat(21 * 1024 * 1024),
    })
    .to_string();
    root.write("too-large/manifest.json", &oversized);
    let app = app_with_root(&root.path);

    let (status, body) = get_json(&app, "/v1/replays").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!([{"name": "good", "seed": 7, "games": 1}]));
}

#[tokio::test]
async fn run_listing_is_empty_when_the_root_is_missing() {
    let app = app_with_root(std::path::Path::new("definitely/not/a/replay/root"));

    let (status, body) = get_json(&app, "/v1/replays").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, serde_json::json!([]));
}

#[tokio::test]
async fn game_listing_reports_file_metadata_and_tail() {
    let app = app_with_root(&fixture_root());

    let (status, body) = get_json(&app, "/v1/replays/demo").await;

    assert_eq!(status, StatusCode::OK);
    let game = &body[0];
    assert_eq!(game["index"], 0);
    assert_eq!(game["file"], "4242-0.jsonl");
    assert!(game["size"].as_u64().expect("size") > 0);
    assert_eq!(game["steps"], 2);
    assert_eq!(game["winner"], "Twin");
}

#[tokio::test]
async fn game_listing_omits_tail_fields_when_there_is_no_tail_data() {
    let root = TempRoot::new();
    root.write("demo/manifest.json", r#"{"seed": 7, "games": 2}"#);
    root.write(
        "demo/7-0.jsonl",
        "{\"kind\": \"transition\", \"step\": 1}\n",
    );
    let app = app_with_root(&root.path);

    let (_status, body) = get_json(&app, "/v1/replays/demo").await;

    let missing = &body[1];
    assert_eq!(missing["index"], 1);
    assert!(missing.get("steps").is_none());
    assert!(missing.get("winner").is_none());
}

#[tokio::test]
async fn replay_listings_reject_path_traversal() {
    let app = app_with_root(&fixture_root());

    for uri in [
        "/v1/replays/%2e%2e",
        "/v1/replays/a%2Fb",
        "/v1/replays/demo%2F",
        "/v1/replays/demo%2F%2F",
        "/v1/replays/demo%2F.",
    ] {
        let (status, body) = get_json(&app, uri).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "uri {uri}");
        assert_eq!(body["error"]["code"], "invalid_replay_ref");
        assert!(
            !body["error"]["message"]
                .as_str()
                .expect("message")
                .contains('/'),
            "uri {uri} produced a path in its client error"
        );
    }
}

#[tokio::test]
async fn game_listing_reports_a_missing_run() {
    let app = app_with_root(&fixture_root());

    let (status, body) = get_json(&app, "/v1/replays/missing").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "replay_not_found");
}

#[tokio::test]
async fn game_listing_reports_a_run_without_a_manifest() {
    let root = TempRoot::new();
    fs::create_dir_all(root.path.join("demo")).expect("create run");
    let app = app_with_root(&root.path);

    let (status, body) = get_json(&app, "/v1/replays/demo").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "replay_not_found");
}

#[tokio::test]
async fn fixture_frames_cover_every_mapping() {
    let catalog = ReplayCatalog::new(fixture_root());

    let data = catalog
        .load_game("demo", 0)
        .await
        .expect("fixture should load");
    let kinds: Vec<&str> = data
        .frames
        .iter()
        .map(|frame| frame.event.kind.as_str())
        .collect();

    assert_eq!(
        kinds,
        vec![
            "action",
            "action_rejected",
            "action",
            "round_ended",
            "game_ended",
        ]
    );
    assert_eq!(data.frames[0].event.summary, "Twin dealt 2 cards to Wood");
    assert_eq!(data.frames[0].state_version, 2);
    assert_eq!(data.frames[1].event.details["card"]["id"], "p2:wood:9");
    assert_eq!(
        data.frames[1].event.details["candidates"][0]["label"],
        "move blue 9 to post"
    );
    assert_eq!(data.frames[1].state_version, 2);
    assert_eq!(data.frames[3].event.details["blitzer"], "p2");
    assert_eq!(data.frames[3].view.blitzer.as_deref(), Some("p2"));
    assert_eq!(data.frames[3].state_version, 3);
    let game_end = data.game_end.expect("game end");
    assert_eq!(game_end.details["winners"], serde_json::json!(["Twin"]));
    let final_frame = data.frames.last().expect("final frame");
    assert_eq!(final_frame.event.summary, "Game ended");
    assert_eq!(final_frame.view.phase, GamePhase::Finished);
    assert_eq!(final_frame.view.blitzer.as_deref(), Some("p2"));
    assert_eq!(final_frame.view.scores[1].score, 42);
    assert_eq!(
        serde_json::to_value(&game_end).expect("game end should serialize"),
        serde_json::to_value(&final_frame.event).expect("final frame should serialize")
    );
}

#[tokio::test]
async fn replay_payloads_do_not_leak_hidden_cards_or_fields() {
    let app = app_with_root(&fixture_root());
    let (_, runs) = get_json(&app, "/v1/replays").await;
    let (_, games) = get_json(&app, "/v1/replays/demo").await;
    assert_no_hidden_material("run listing", &runs);
    assert_no_hidden_material("game listing", &games);

    let catalog = ReplayCatalog::new(fixture_root());
    let data = catalog
        .load_game("demo", 0)
        .await
        .expect("fixture should load");
    let events = Value::Array(
        data.frames
            .iter()
            .map(|frame| serde_json::to_value(&frame.event).expect("event should serialize"))
            .collect(),
    );
    assert_no_hidden_material("replay events", &events);
    assert_no_hidden_material(
        "game end",
        &serde_json::to_value(&data.game_end).expect("game end should serialize"),
    );
    let views = json!({
        "snapshot": data.snapshot,
        "frames": data.frames.iter().map(|frame| &frame.view).collect::<Vec<_>>(),
    });
    assert_no_hidden_material("public views", &views);

    let candidates = data.frames[1].event.details["candidates"]
        .as_array()
        .expect("candidate list");
    assert_eq!(candidates.len(), 2);
    assert!(!candidates[1]["label"].as_str().expect("label").is_empty());
}

#[tokio::test]
async fn resolver_reports_a_missing_index() {
    let catalog = ReplayCatalog::new(fixture_root());

    let error = catalog
        .resolve_game("demo", 1)
        .expect_err("index 1 is not in the fixture manifest");

    assert_eq!(error_status(error), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn malformed_jsonl_returns_replay_invalid() {
    let root = TempRoot::new();
    root.write("demo/manifest.json", r#"{"seed": 1, "games": 1}"#);
    root.write("demo/1-0.jsonl", "{not json\n");
    let catalog = ReplayCatalog::new(&root.path);

    let error = catalog
        .load_game("demo", 0)
        .await
        .expect_err("malformed JSONL should fail");

    assert_eq!(error_status(error), StatusCode::UNPROCESSABLE_ENTITY);
}
