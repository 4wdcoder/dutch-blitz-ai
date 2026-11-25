//! Serializable bodies and shared framing for the live and replay SSE streams.

use std::{sync::Arc, time::Duration};

use axum::{
    http::HeaderMap,
    response::sse::{Event, KeepAlive, KeepAliveStream, Sse},
};
use dutch_blitz_protocol::PublicGameView;
use futures_util::stream::Stream;
use serde::Serialize;

use crate::{error::ApiError, game::ActivityEvent};

/// Interval between SSE keep-alive comments.
pub const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(15);

/// Query parameters for an event stream that resumes after a cursor.
///
/// `after` stays a raw string so a malformed value is reported through the
/// app's JSON error envelope instead of axum's plain-text query rejection.
#[derive(Debug, Default, serde::Deserialize)]
pub struct EventQuery {
    /// Events with seq greater than this value.
    #[serde(default)]
    pub after: Option<String>,
}

/// An SSE response body wrapped with the keep-alive comment.
pub type EventStream<S> = Sse<KeepAliveStream<S>>;

/// Wraps an event stream with the 15-second keep-alive comment.
pub fn with_keep_alive<S, E>(stream: S) -> EventStream<S>
where
    S: Stream<Item = Result<Event, E>> + Send + 'static,
    E: Into<Box<dyn std::error::Error + Send + Sync>> + 'static,
{
    keep_alive_every(stream, KEEP_ALIVE_INTERVAL)
}

/// Wraps an event stream with a keep-alive comment at `interval`.
#[cfg(test)]
pub fn with_keep_alive_every<S, E>(stream: S, interval: Duration) -> EventStream<S>
where
    S: Stream<Item = Result<Event, E>> + Send + 'static,
    E: Into<Box<dyn std::error::Error + Send + Sync>> + 'static,
{
    keep_alive_every(stream, interval)
}

fn keep_alive_every<S, E>(stream: S, interval: Duration) -> EventStream<S>
where
    S: Stream<Item = Result<Event, E>> + Send + 'static,
    E: Into<Box<dyn std::error::Error + Send + Sync>> + 'static,
{
    Sse::new(stream).keep_alive(KeepAlive::new().interval(interval))
}

/// Resolves the resume cursor for an event stream.
///
/// `Last-Event-ID` takes precedence over `after` (the client's `?after=`
/// cursor): the header is set automatically by `EventSource` on reconnect
/// and reflects the cursor the browser actually reached, while `after` is a
/// manual parameter that cannot know how far an earlier connection got. A
/// malformed `after` yields the JSON `invalid_request` envelope.
pub fn resume_after(headers: &HeaderMap, after: Option<&str>) -> Result<u64, ApiError> {
    if let Some(cursor) = last_event_id(headers) {
        return Ok(cursor);
    }
    match after {
        None => Ok(0),
        Some(raw) => raw
            .trim()
            .parse()
            .map_err(|_| ApiError::bad_request("after must be a non-negative integer")),
    }
}

/// Reads the browser's reconnect cursor from `Last-Event-ID`, ignoring
/// malformed values.
pub fn last_event_id(headers: &HeaderMap) -> Option<u64> {
    headers
        .get("last-event-id")?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Frames a `snapshot` event carrying `view` with no `id`.
pub fn snapshot_event(view: Arc<PublicGameView>) -> Result<Event, serde_json::Error> {
    let data = serde_json::to_string(&SnapshotPayload { view })?;
    Ok(Event::default().event("snapshot").data(data))
}

/// Frames an `activity` event with an explicit SSE `id`.
///
/// Live streams pass the activity `seq`; replay passes the 1-based frame
/// number, so the id is a parameter rather than being read from `event`.
pub fn activity_event(
    id: u64,
    event: ActivityEvent,
    view: Arc<PublicGameView>,
) -> Result<Event, serde_json::Error> {
    let data = serde_json::to_string(&ActivityPayload { event, view })?;
    Ok(Event::default()
        .event("activity")
        .id(id.to_string())
        .data(data))
}

/// Frames the terminal `end` event of a replay stream.
///
/// Only the replay stream emits `end`.
pub fn end_event(steps: u64) -> Result<Event, serde_json::Error> {
    let data = serde_json::to_string(&EndPayload { steps })?;
    Ok(Event::default().event("end").data(data))
}

/// Frames a stream-terminating `error` event.
///
/// Only the replay stream emits `error`.
pub fn error_event(
    code: impl Into<String>,
    message: impl Into<String>,
) -> Result<Event, serde_json::Error> {
    let data = serde_json::to_string(&ErrorPayload {
        code: code.into(),
        message: message.into(),
    })?;
    Ok(Event::default().event("error").data(data))
}

/// Body of a `snapshot` event.
#[derive(Debug, Clone, Serialize)]
pub struct SnapshotPayload {
    /// Public view at snapshot time.
    pub view: Arc<PublicGameView>,
}

/// Body of an `activity` event.
#[derive(Debug, Clone, Serialize)]
pub struct ActivityPayload {
    /// The activity itself.
    pub event: ActivityEvent,
    /// Public view the activity leaves behind.
    pub view: Arc<PublicGameView>,
}

/// Body of a replay `end` event.
#[derive(Debug, Clone, Serialize)]
pub struct EndPayload {
    /// Number of frames emitted.
    pub steps: u64,
}

/// Body of an `error` event.
#[derive(Debug, Clone, Serialize)]
pub struct ErrorPayload {
    /// Stable machine-readable code.
    pub code: String,
    /// Human-readable message.
    pub message: String,
}

#[cfg(test)]
mod tests {
    use axum::{http::StatusCode, response::IntoResponse};
    use futures_util::stream;
    use http_body_util::BodyExt as _;

    use super::*;
    use serde_json::{json, Value};

    fn test_view() -> Arc<PublicGameView> {
        Arc::new(PublicGameView::waiting("game-id", 75))
    }

    fn test_event() -> ActivityEvent {
        ActivityEvent {
            seq: 42,
            ts: "2026-11-24T12:00:00.000Z".to_owned(),
            game_id: "game-id".to_owned(),
            round: 3,
            kind: "action".to_owned(),
            state_version: 17,
            player: None,
            summary: "Alice played Blue 5 to a Blue Dutch Pile".to_owned(),
            details: json!({"action": "play_to_dutch"}),
        }
    }

    fn encoded<T: serde::Serialize>(payload: T) -> Value {
        serde_json::to_value(payload).expect("payload should serialize")
    }

    #[test]
    fn snapshot_payload_serializes_the_view() {
        let snapshot = encoded(SnapshotPayload { view: test_view() });

        assert_eq!(snapshot["view"]["game_id"], json!("game-id"));
        assert_eq!(snapshot["view"]["phase"], json!("waiting"));
    }

    #[test]
    fn activity_payload_serializes_event_and_view() {
        let activity = encoded(ActivityPayload {
            event: test_event(),
            view: test_view(),
        });

        assert_eq!(activity["event"]["seq"], json!(42));
        assert_eq!(
            activity["event"]["summary"],
            json!("Alice played Blue 5 to a Blue Dutch Pile")
        );
        assert_eq!(activity["view"]["game_id"], json!("game-id"));
    }

    #[test]
    fn end_payload_serializes_the_step_count() {
        assert_eq!(encoded(EndPayload { steps: 1145 }), json!({"steps": 1145}));
    }

    #[test]
    fn error_payload_serializes_code_and_message() {
        assert_eq!(
            encoded(ErrorPayload {
                code: "replay_not_found".to_owned(),
                message: "run is missing".to_owned(),
            }),
            json!({"code": "replay_not_found", "message": "run is missing"})
        );
    }

    fn headers_with_last_event_id(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("last-event-id", value.parse().expect("valid header"));
        headers
    }

    #[test]
    fn resume_after_defaults_to_zero_without_a_cursor() {
        assert_eq!(resume_after(&HeaderMap::new(), None).expect("cursor"), 0);
    }

    #[test]
    fn resume_after_parses_the_query_cursor() {
        assert_eq!(
            resume_after(&HeaderMap::new(), Some("41")).expect("cursor"),
            41
        );
    }

    #[test]
    fn resume_after_prefers_last_event_id_over_the_query() {
        let headers = headers_with_last_event_id("7");

        // `EventSource` reconnects with the header; a stale manual `?after=`
        // must not override the cursor the browser actually reached.
        assert_eq!(resume_after(&headers, Some("41")).expect("cursor"), 7);
    }

    #[test]
    fn resume_after_ignores_a_malformed_last_event_id() {
        let headers = headers_with_last_event_id("not-a-number");

        assert_eq!(resume_after(&headers, Some("41")).expect("cursor"), 41);
    }

    #[tokio::test]
    async fn resume_after_rejects_a_malformed_after_query_with_the_envelope() {
        for raw in ["abc", ""] {
            let error = resume_after(&HeaderMap::new(), Some(raw))
                .expect_err("malformed after must be rejected");
            let response = error.into_response();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("error body should be readable");
            let body: Value = serde_json::from_slice(&bytes).expect("error body should be JSON");
            assert_eq!(body["error"]["code"], json!("invalid_request"));
        }
    }

    #[tokio::test]
    async fn keep_alive_sends_a_comment_at_the_configured_interval() {
        assert_eq!(KEEP_ALIVE_INTERVAL, Duration::from_secs(15));

        let pending = stream::pending::<Result<Event, serde_json::Error>>();
        let mut body = with_keep_alive_every(pending, Duration::from_millis(20))
            .into_response()
            .into_body();
        let frame = tokio::time::timeout(Duration::from_secs(2), body.frame())
            .await
            .expect("keep-alive produced before timeout")
            .expect("body frame")
            .expect("body frame is not an error");
        let bytes = frame.into_data().expect("data frame");

        assert_eq!(bytes, ":\n\n");
    }

    /// Renders one framed event through an SSE response body.
    async fn render(event: Event) -> String {
        let stream = stream::iter([Ok::<Event, serde_json::Error>(event)]);
        let mut body = Sse::new(stream).into_response().into_body();
        let frame = tokio::time::timeout(Duration::from_secs(2), body.frame())
            .await
            .expect("event produced before timeout")
            .expect("body frame")
            .expect("body frame is not an error");
        let bytes = frame.into_data().expect("data frame");
        String::from_utf8(bytes.to_vec()).expect("event text")
    }

    #[tokio::test]
    async fn snapshot_event_carries_no_id() {
        let rendered =
            render(snapshot_event(test_view()).expect("snapshot should serialize")).await;

        assert!(rendered.starts_with("event: snapshot\n"));
        assert!(!rendered.contains("id:"));
        assert!(rendered.contains("\"game_id\":\"game-id\""));
    }

    #[tokio::test]
    async fn activity_event_uses_the_explicit_id_not_the_event_seq() {
        let rendered = render(
            activity_event(7, test_event(), test_view()).expect("activity should serialize"),
        )
        .await;

        assert!(rendered.starts_with("event: activity\nid: 7\n"));
        // The payload still carries the event's own seq (42); only the SSE
        // frame id comes from the caller.
        assert!(rendered.contains("\"seq\":42"));
    }

    #[tokio::test]
    async fn end_and_error_events_use_their_event_names() {
        let end = render(end_event(1145).expect("end should serialize")).await;
        assert!(end.starts_with("event: end\n"));
        assert!(end.contains("{\"steps\":1145}"));

        let error =
            render(error_event("replay_invalid", "bad frame").expect("error should serialize"))
                .await;
        assert!(error.starts_with("event: error\n"));
        assert!(error.contains("\"code\":\"replay_invalid\""));
    }
}
