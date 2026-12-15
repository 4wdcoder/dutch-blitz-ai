//! Server-sent events for replaying a recorded collector game.
//!
//! Framing lives in [`crate::sse`]; this module owns the paced replay producer.

use std::{sync::Arc, time::Duration};

use axum::http::HeaderMap;
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::sse::Event,
    response::{IntoResponse, Response},
};
use dutch_blitz_protocol::PublicGameView;
use futures_util::stream::Stream;

use crate::{
    app::AppState,
    error::ApiError,
    replay::{ReplayCatalog, ReplayData, ReplayFrame},
    sse::{activity_event, end_event, error_event, resume_after, snapshot_event, with_keep_alive},
};

/// Query parameters for a replay event stream.
#[derive(Debug, Default, serde::Deserialize)]
pub struct ReplayQuery {
    /// 1-based frame number to resume after; the next emitted activity id is
    /// `after + 1`.
    #[serde(default)]
    pub after: Option<String>,
    /// Pacing multiplier: "0.5", "1", or "2".
    #[serde(default)]
    pub speed: Option<String>,
}

/// Streams a recorded game as a paced SSE feed.
///
/// All catalog I/O and parsing completes before streaming starts, so no file
/// handle is held open while the paced generator runs.
pub async fn stream_replay(
    Path((raw_run, raw_index)): Path<(String, String)>,
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ReplayQuery>,
) -> Result<Response, ApiError> {
    // Speed and cursor parse first, so a bad speed always yields the 400
    // envelope even for a missing run.
    let interval = parse_speed(query.speed.as_deref())?;
    let after = resume_after(&headers, query.after.as_deref())?;

    // Malformed index references are invalid replay refs, not axum 400s.
    let index: u32 = raw_index
        .parse()
        .map_err(|_| ApiError::invalid_replay_ref("invalid replay game index"))?;

    let catalog = ReplayCatalog::new(state.config().replay_root());
    let data: ReplayData = catalog.load_game(&raw_run, index).await?;

    let frame_count = data.frames.len() as u64;
    if after >= frame_count {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }

    let snapshot = if after == 0 {
        data.snapshot.clone()
    } else {
        data.frames[(after as usize) - 1].view.clone()
    };

    let frames = data.frames.into_iter().skip(after as usize);

    let stream = paced_replay(
        snapshot,
        frames,
        frame_count,
        interval,
        state.shutdown_receiver(),
    );
    Ok(with_keep_alive(stream).into_response())
}

fn parse_speed(raw: Option<&str>) -> Result<Duration, ApiError> {
    match raw {
        None => Ok(Duration::from_millis(300)),
        Some("0.5") => Ok(Duration::from_millis(600)),
        Some("1") => Ok(Duration::from_millis(300)),
        Some("2") => Ok(Duration::from_millis(150)),
        Some(_) => Err(ApiError::bad_request("speed must be one of 0.5, 1, or 2")),
    }
}

fn paced_replay<I>(
    snapshot: Arc<PublicGameView>,
    frames: I,
    frame_count: u64,
    interval: Duration,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> impl Stream<Item = Result<Event, serde_json::Error>> + Send + 'static
where
    I: Iterator<Item = ReplayFrame> + Send + 'static,
{
    async_stream::stream! {
        match snapshot_event(snapshot) {
            Ok(event) => yield Ok(event),
            Err(error) => {
                tracing::warn!(%error, "replay snapshot serialization failed");
                yield Ok(fallback_error());
                return;
            }
        }

        for frame in frames {
            // End promptly on shutdown instead of pacing through every
            // remaining frame (issue #1): a long replay must not hold
            // axum's graceful shutdown open. The borrow check covers a
            // signal fired before this receiver subscribed.
            if *shutdown_rx.borrow() {
                return;
            }
            tokio::select! {
                _ = tokio::time::sleep(interval) => {}
                _ = shutdown_rx.changed() => return,
            }
            let emitted = frame.emitted_event();
            let view = frame.view.clone();
            match activity_event(frame.seq, emitted, view) {
                Ok(event) => yield Ok(event),
                Err(error) => {
                    tracing::warn!(%error, "replay activity serialization failed");
                    if let Ok(event) = error_event("internal", "serialization failed") {
                        yield Ok(event);
                    } else {
                        yield Ok(fallback_error());
                    }
                    return;
                }
            }
        }

        match end_event(frame_count) {
            Ok(event) => yield Ok(event),
            Err(error) => {
                tracing::warn!(%error, "replay end-event serialization failed");
                if let Ok(event) = error_event("internal", "serialization failed") {
                    yield Ok(event);
                } else {
                    yield Ok(fallback_error());
                }
            }
        }
    }
}

fn fallback_error() -> Event {
    Event::default()
        .event("error")
        .data("{\"code\":\"internal\",\"message\":\"serialization failed\"}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{build_app, AppState, GameRegistry, ServerConfig};
    use axum::{body::to_bytes, http::StatusCode, response::IntoResponse, Router};
    use dutch_blitz_protocol::PublicGameView;
    use futures_util::pin_mut;
    use futures_util::stream::StreamExt;
    use std::fs;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;
    use tower::ServiceExt;

    struct DropFlagIter {
        frames: Vec<ReplayFrame>,
        dropped: Arc<AtomicBool>,
    }

    impl Iterator for DropFlagIter {
        type Item = ReplayFrame;
        fn next(&mut self) -> Option<Self::Item> {
            self.frames.pop()
        }
    }

    impl Drop for DropFlagIter {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn parse_speed_accepts_the_three_supported_values() {
        assert_eq!(parse_speed(None).unwrap(), Duration::from_millis(300));
        assert_eq!(
            parse_speed(Some("0.5")).unwrap(),
            Duration::from_millis(600)
        );
        assert_eq!(parse_speed(Some("1")).unwrap(), Duration::from_millis(300));
        assert_eq!(parse_speed(Some("2")).unwrap(), Duration::from_millis(150));
    }

    #[test]
    fn parse_speed_rejects_other_values() {
        for raw in ["", "3", "1.5", "0.25", "fast"] {
            let error = parse_speed(Some(raw)).expect_err("speed should be rejected");
            assert_eq!(error.into_response().status(), StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn zero_frames_returns_no_content() {
        static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_ROOT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "dbz-replay-stream-unit-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("demo")).expect("create run dir");
        fs::write(root.join("demo/manifest.json"), r#"{"seed":1,"games":1}"#)
            .expect("write manifest");
        fs::write(root.join("demo/1-0.jsonl"), "").expect("write empty game");

        let config = ServerConfig::from_parts(
            "127.0.0.1:0".parse().expect("valid bind address"),
            Some(std::path::PathBuf::from("logs")),
            None,
            30_000,
            1_000,
            4,
        )
        .expect("valid config")
        .with_replay_root(&root);
        let app: Router = build_app(AppState::new(config, GameRegistry::new()));

        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/v1/replays/demo/0/events?speed=2")
                    .body(axum::body::Body::empty())
                    .expect("valid request"),
            )
            .await
            .expect("router should respond");

        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body should be readable");
        assert!(bytes.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn dropping_the_stream_drops_the_frame_iterator() {
        let dropped = Arc::new(AtomicBool::new(false));
        let iter = DropFlagIter {
            frames: Vec::new(),
            dropped: dropped.clone(),
        };
        let snapshot = Arc::new(PublicGameView::waiting("game", 1));
        let first = {
            let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
            let stream = paced_replay(snapshot, iter, 0, Duration::from_millis(300), shutdown_rx);
            pin_mut!(stream);
            let first = stream.next().await;
            first
        };
        assert!(first.is_some(), "snapshot should be yielded first");
        assert!(
            dropped.load(Ordering::SeqCst),
            "dropping the stream must drop the frame iterator"
        );
    }

    /// Issue #1: shutdown ends a paced replay promptly instead of letting
    /// it hold graceful shutdown open for the whole frame schedule.
    #[tokio::test]
    async fn shutdown_signal_ends_a_paced_replay_promptly() {
        let view = Arc::new(PublicGameView::waiting("game", 1));
        let frame = ReplayFrame {
            seq: 1,
            event: crate::game::ActivityEvent {
                seq: 1,
                ts: "2026-11-24T12:00:00.000Z".to_owned(),
                game_id: "game".to_owned(),
                round: 1,
                kind: "action".to_owned(),
                state_version: 1,
                player: None,
                summary: "frame".to_owned(),
                details: serde_json::json!({}),
            },
            view: Arc::clone(&view),
            state_version: 1,
        };
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let stream = paced_replay(
            view,
            std::iter::once(frame),
            1,
            Duration::from_secs(3600),
            shutdown_rx,
        );
        pin_mut!(stream);
        assert!(stream.next().await.is_some(), "snapshot yielded first");

        shutdown_tx.send(true).expect("shutdown signal sent");
        let next = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("replay should end promptly after shutdown");
        assert!(next.is_none(), "no frame is emitted after shutdown");
    }
}
