//! Shared SSE test helpers for the server integration tests.

use std::time::Duration;

use axum::body::Body;
use http_body_util::BodyExt as _;
use serde_json::Value;

// Each integration-test binary compiles its own copy of this shared module, so
// individual helpers/fields are unused in some binaries; allow that per binary.
/// One parsed SSE frame.
#[allow(dead_code)]
pub struct SseFrame {
    pub event: String,
    pub id: Option<String>,
    pub data: Value,
}

/// Parses a raw SSE body into frames.
pub fn parse_sse(raw: &str) -> Vec<SseFrame> {
    raw.split("\n\n")
        .filter(|block| !block.trim().is_empty())
        .map(|block| {
            let mut event = String::new();
            let mut id = None;
            let mut data = String::new();
            for line in block.lines() {
                if let Some(value) = line.strip_prefix("event:") {
                    event = value.trim().to_owned();
                } else if let Some(value) = line.strip_prefix("id:") {
                    id = Some(value.trim().to_owned());
                } else if let Some(value) = line.strip_prefix("data:") {
                    if !data.is_empty() {
                        data.push('\n');
                    }
                    data.push_str(value.strip_prefix(' ').unwrap_or(value));
                }
            }
            SseFrame {
                event,
                id,
                data: serde_json::from_str(&data).unwrap_or(Value::Null),
            }
        })
        .collect()
}

/// Appends body frames to `raw` until `done` is satisfied.
pub async fn read_more(body: &mut Body, raw: &mut String, done: impl Fn(&str) -> bool) {
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(3), body.frame())
            .await
            .expect("SSE body produced a frame before the timeout")
            .expect("SSE body frame")
            .expect("SSE body frame is not an error");
        let chunk = frame.into_data().expect("SSE data frame");
        raw.push_str(std::str::from_utf8(&chunk).expect("SSE body is UTF-8"));
        if done(raw) {
            return;
        }
    }
}

// See the note above: per-binary compilation means this helper is unused in
// some test binaries.
/// Reads body frames until `done` is satisfied.
#[allow(dead_code)]
pub async fn read_until(response: axum::response::Response, done: impl Fn(&str) -> bool) -> String {
    let mut body = response.into_body();
    let mut raw = String::new();
    read_more(&mut body, &mut raw, done).await;
    raw
}
