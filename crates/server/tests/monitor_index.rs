use axum::{
    body::{to_bytes, Body},
    http::{HeaderMap, Request, StatusCode},
    Router,
};
use dutch_blitz_server::{build_app, AppState, GameRegistry, ServerConfig};
use serde_json::{json, Value};
use tower::ServiceExt;

fn app() -> Router {
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid bind address"),
        Some(std::path::PathBuf::from("logs")),
        None,
        30_000,
        1_000,
        4,
    )
    .expect("valid config");
    build_app(AppState::new(config, GameRegistry::new()))
}

fn app_with_registry(registry: GameRegistry) -> Router {
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().expect("valid bind address"),
        Some(std::path::PathBuf::from("logs")),
        None,
        30_000,
        1_000,
        4,
    )
    .expect("valid config");
    build_app(AppState::new(config, registry))
}

async fn json_body(response: axum::response::Response) -> Value {
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should be readable");
    serde_json::from_slice(&bytes).expect("response body should be JSON")
}

const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'";

async fn get(app: &Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .body(axum::body::Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router should respond");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should be readable")
        .to_vec();
    (status, headers, bytes)
}

fn assert_security_headers(headers: &HeaderMap, content_type: &str) {
    assert_eq!(
        headers.get("content-type").unwrap().to_str().unwrap(),
        content_type
    );
    assert_eq!(
        headers
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap(),
        CSP
    );
    assert_eq!(
        headers
            .get("x-content-type-options")
            .unwrap()
            .to_str()
            .unwrap(),
        "nosniff"
    );
}

#[tokio::test]
async fn monitor_index_route() {
    let app = app();
    for uri in ["/monitor", "/monitor/"] {
        let (status, headers, body) = get(&app, uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_security_headers(&headers, "text/html; charset=utf-8");
        assert_eq!(
            body,
            include_str!("../src/web/monitor_index.html").as_bytes()
        );
    }
}

#[tokio::test]
async fn monitor_index_asset() {
    let app = app();
    let (status, headers, body) = get(&app, "/static/monitor_index.js").await;
    assert_eq!(status, StatusCode::OK);
    assert_security_headers(&headers, "application/javascript; charset=utf-8");
    assert_eq!(body, include_str!("../src/web/monitor_index.js").as_bytes());
}

#[tokio::test]
async fn unknown_asset_404() {
    let app = app();
    let (status, _, body) = get(&app, "/static/monitor_index.css").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["error"]["code"], "route_not_found");
}

#[tokio::test]
async fn games_endpoint_empty() {
    let app = app();
    let (status, _, body) = get(&app, "/v1/games").await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert!(value.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn games_endpoint_phase_and_counts() {
    use dutch_blitz_core::GameConfig;
    let registry = GameRegistry::new();
    let config = GameConfig::new(4, 75, Some(1)).expect("config");
    let stored = registry.create(config, None);
    let game_id = stored.game_id();

    // create a second finished game
    let config2 = GameConfig::new(2, 75, Some(2)).expect("config");
    let stored2 = registry.create(config2, None);
    let slot2 = registry.get_slot(stored2.game_id()).unwrap();
    slot2.finish_for_testing();

    let app = app_with_registry(registry);
    let (status, _, body) = get(&app, "/v1/games").await;
    assert_eq!(status, StatusCode::OK);
    let arr = serde_json::from_slice::<Value>(&body).unwrap();
    let arr = arr.as_array().unwrap();
    // finished excluded
    assert_eq!(arr.len(), 1);
    let g = &arr[0];
    assert_eq!(g["game_id"], game_id.to_string());
    assert_eq!(g["joined"], 0);
    assert_eq!(g["required"], 4);
    assert_eq!(g["status"], "waiting");

    // method coexistence: POST still works
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/games")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    json!({"player_count":2}).to_string(),
                ))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn page_has_no_inline_script_or_style() {
    let app = app();
    let (_, _, body) = get(&app, "/monitor").await;
    let text = String::from_utf8(body).unwrap();
    let lower = text.to_lowercase();
    assert!(!lower.contains("style="));
    assert!(!lower.contains("<style"));
    for line in text.lines() {
        if line.contains("<script") {
            assert!(line.contains("src="));
        }
    }
    assert!(text.contains("/static/monitor_index.js"));
}

fn contains_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    let is_hex = |b: u8| b.is_ascii_hexdigit();
    let is_dash = |b: u8| b == b'-';
    for i in 0..bytes.len().saturating_sub(35) {
        if is_hex(bytes[i])
            && is_hex(bytes[i + 1])
            && is_hex(bytes[i + 2])
            && is_hex(bytes[i + 3])
            && is_hex(bytes[i + 4])
            && is_hex(bytes[i + 5])
            && is_hex(bytes[i + 6])
            && is_hex(bytes[i + 7])
            && is_dash(bytes[i + 8])
            && is_hex(bytes[i + 9])
            && is_hex(bytes[i + 10])
            && is_hex(bytes[i + 11])
            && is_hex(bytes[i + 12])
            && is_dash(bytes[i + 13])
            && is_hex(bytes[i + 14])
            && is_hex(bytes[i + 15])
            && is_hex(bytes[i + 16])
            && is_hex(bytes[i + 17])
            && is_dash(bytes[i + 18])
            && is_hex(bytes[i + 19])
            && is_hex(bytes[i + 20])
            && is_hex(bytes[i + 21])
            && is_hex(bytes[i + 22])
            && is_dash(bytes[i + 23])
            && is_hex(bytes[i + 24])
            && is_hex(bytes[i + 25])
            && is_hex(bytes[i + 26])
            && is_hex(bytes[i + 27])
            && is_hex(bytes[i + 28])
            && is_hex(bytes[i + 29])
            && is_hex(bytes[i + 30])
            && is_hex(bytes[i + 31])
            && is_hex(bytes[i + 32])
            && is_hex(bytes[i + 33])
            && is_hex(bytes[i + 34])
            && is_hex(bytes[i + 35])
        {
            return true;
        }
    }
    false
}

#[tokio::test]
async fn embedded_page_has_no_game_specific_data() {
    let app = app();
    let (_, _, body) = get(&app, "/monitor").await;
    let html = String::from_utf8(body).unwrap();
    assert!(!contains_uuid(&html), "html contains a UUID");
    for forbidden in ["player_id", "card_id", "player_token", "hidden"] {
        assert!(!html.contains(forbidden), "html contains {forbidden}");
    }
    let lower = html.to_lowercase();
    assert!(!lower.contains("waiting"), "html contains waiting");
    assert!(!lower.contains("playing"), "html contains playing");

    let (_, _, jsbody) = get(&app, "/static/monitor_index.js").await;
    let js = String::from_utf8(jsbody).unwrap();
    assert!(js.contains("\"No active games\""));
    assert!(js.contains("15000"));
    assert!(js.contains("\"/v1/games\""));
    assert!(js.contains("textContent"));
    assert!(!js.contains("innerHTML"));
}

#[tokio::test]
async fn games_endpoint_phase_mapping_http() {
    let app = app();

    // create 2-player game
    let create_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/games")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"player_count": 2, "seed": 1234}).to_string(),
                ))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(create_res.status(), StatusCode::CREATED);
    let create_body = json_body(create_res).await;
    let game_id = create_body["game_id"].as_str().expect("game_id").to_owned();

    // join two players -> Ready
    let mut tokens = Vec::new();
    for name in ["Alice", "Bob"] {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/games/{game_id}/players"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"name": name}).to_string()))
                    .expect("req"),
            )
            .await
            .expect("resp");
        assert_eq!(res.status(), StatusCode::CREATED);
        let b = json_body(res).await;
        tokens.push(b["player_token"].as_str().expect("token").to_owned());
    }

    // Ready => waiting
    let (status, _, body) = get(&app, "/v1/games").await;
    assert_eq!(status, StatusCode::OK);
    let arr: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(arr[0]["status"], "waiting");

    // start both -> InProgress => playing
    let app1 = app.clone();
    let gid = game_id.clone();
    let tok0 = tokens[0].clone();
    let handle = tokio::spawn(async move {
        app1.oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{gid}/start"))
                .header("authorization", format!("Bearer {tok0}"))
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp")
    });
    let res2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/games/{game_id}/start"))
                .header("authorization", format!("Bearer {}", tokens[1]))
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert!(res2.status().is_success());
    assert_eq!(handle.await.expect("task").status(), StatusCode::OK);

    let (status, _, body) = get(&app, "/v1/games").await;
    assert_eq!(status, StatusCode::OK);
    let arr: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(arr[0]["status"], "playing");
}
