//! Server-sent events for watching a live game.
//!
//! Framing (events, keep-alive, resume cursor) lives in [`crate::sse`]; this
//! module owns the subscribe/read/broadcast state machine.

use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    response::sse::Event,
};
use dutch_blitz_protocol::PublicGameView;
use futures_util::stream::Stream;
use tokio::sync::broadcast;

use crate::{
    app::AppState,
    error::ApiError,
    game::{ActivityEvent, GameSlot},
    handlers::parse_game_id,
    sse::{activity_event, resume_after, snapshot_event, with_keep_alive, EventQuery, EventStream},
};

/// Streams a public snapshot followed by live activity for one game.
pub async fn stream_events(
    Path(raw_game_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<EventQuery>,
) -> Result<EventStream<impl Stream<Item = Result<Event, serde_json::Error>>>, ApiError> {
    let game_id = parse_game_id(&raw_game_id)?;
    let slot = state
        .registry()
        .get_slot(game_id)
        .ok_or_else(|| ApiError::not_found(format!("game {game_id} was not found")))?;
    let after = resume_after(&headers, query.after.as_deref())?;

    // Subscribe before reading the snapshot and ring so no event can slip
    // between the two reads and disappear from both.
    let EventSeed {
        receiver,
        view,
        ring,
    } = subscribe_then_read(slot.as_ref());

    let stream = activity_stream(
        receiver,
        view,
        ring,
        after,
        move || slot.view(),
        state.shutdown_receiver(),
    );
    Ok(with_keep_alive(stream))
}

struct EventSeed {
    receiver: broadcast::Receiver<ActivityEvent>,
    view: Arc<PublicGameView>,
    ring: Vec<ActivityEvent>,
}

/// Pieces of a live game needed to seed a stream.
trait LiveActivitySource {
    fn subscribe(&self) -> broadcast::Receiver<ActivityEvent>;
    fn view(&self) -> Arc<PublicGameView>;
    fn ring(&self) -> Vec<ActivityEvent>;
}

impl LiveActivitySource for GameSlot {
    fn subscribe(&self) -> broadcast::Receiver<ActivityEvent> {
        self.subscribe_activity()
    }

    fn view(&self) -> Arc<PublicGameView> {
        self.view()
    }

    fn ring(&self) -> Vec<ActivityEvent> {
        self.activity()
    }
}

/// Subscribes to the broadcast channel before reading the view and ring.
fn subscribe_then_read(source: &impl LiveActivitySource) -> EventSeed {
    let receiver = source.subscribe();
    let view = source.view();
    let ring = source.ring();
    EventSeed {
        receiver,
        view,
        ring,
    }
}

fn activity_stream<F>(
    mut receiver: broadcast::Receiver<ActivityEvent>,
    view: Arc<PublicGameView>,
    ring: Vec<ActivityEvent>,
    after: u64,
    view_now: F,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> impl Stream<Item = Result<Event, serde_json::Error>> + Send + 'static
where
    F: Fn() -> Arc<PublicGameView> + Send + 'static,
{
    async_stream::stream! {
        yield snapshot_event(view);

        // Single source of the dedupe invariant: a frame is emitted only
        // when its seq moves the cursor past everything already sent,
        // whether it comes from the ring or the live broadcast.
        let mut last_seq = after;
        let mut should_emit = |seq: u64| {
            if seq <= last_seq {
                return false;
            }
            last_seq = seq;
            true
        };

        for event in ring {
            if !should_emit(event.seq) {
                continue;
            }
            let seq = event.seq;
            yield activity_event(seq, event, view_now());
        }

        loop {
            // Already shutting down (e.g. the signal fired before this
            // receiver subscribed, so `changed()` would never fire).
            if *shutdown_rx.borrow() {
                break;
            }
            // Resolve the next input outside any `yield` so the select
            // arms stay free of stream suspension points.
            enum Next {
                Event(ActivityEvent),
                Lagged,
                Closed,
                Shutdown,
            }
            let next = tokio::select! {
                result = receiver.recv() => match result {
                    Ok(event) => Next::Event(event),
                    Err(broadcast::error::RecvError::Lagged(_)) => Next::Lagged,
                    Err(broadcast::error::RecvError::Closed) => Next::Closed,
                },
                _ = shutdown_rx.changed() => Next::Shutdown,
            };
            match next {
                Next::Event(event) => {
                    if !should_emit(event.seq) {
                        continue;
                    }
                    let seq = event.seq;
                    yield activity_event(seq, event, view_now());
                }
                Next::Lagged => {
                    yield snapshot_event(view_now());
                }
                // Closed is unreachable while the stream owns
                // `Arc<GameSlot>` through the `view_now` closure (the
                // sender cannot drop until this stream is gone); Shutdown
                // is the normal exit: ending the stream lets axum's
                // graceful shutdown drain this connection and return.
                Next::Closed | Next::Shutdown => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, time::Duration};

    use axum::{body::Body, response::sse::Sse, response::IntoResponse};
    use http_body_util::BodyExt as _;

    use super::*;

    struct RecordingSource {
        order: RefCell<Vec<&'static str>>,
        tx: broadcast::Sender<ActivityEvent>,
        view: Arc<PublicGameView>,
    }

    impl RecordingSource {
        fn new() -> Self {
            let (tx, _) = broadcast::channel(4);
            Self {
                order: RefCell::new(Vec::new()),
                tx,
                view: Arc::new(PublicGameView::waiting("game-id", 7)),
            }
        }
    }

    impl LiveActivitySource for RecordingSource {
        fn subscribe(&self) -> broadcast::Receiver<ActivityEvent> {
            self.order.borrow_mut().push("subscribe");
            self.tx.subscribe()
        }

        fn view(&self) -> Arc<PublicGameView> {
            self.order.borrow_mut().push("view");
            Arc::clone(&self.view)
        }

        fn ring(&self) -> Vec<ActivityEvent> {
            self.order.borrow_mut().push("ring");
            Vec::new()
        }
    }

    fn event(seq: u64) -> ActivityEvent {
        ActivityEvent {
            seq,
            ts: "2026-11-24T12:00:00.000Z".to_owned(),
            game_id: "game-id".to_owned(),
            round: 1,
            kind: "action".to_owned(),
            state_version: seq,
            player: None,
            summary: format!("activity {seq}"),
            details: serde_json::json!({"seq": seq}),
        }
    }

    async fn next_event(body: &mut Body) -> String {
        let frame = tokio::time::timeout(Duration::from_secs(2), body.frame())
            .await
            .expect("event produced before timeout")
            .expect("body frame")
            .expect("body frame is not an error");
        let bytes = frame.into_data().expect("data frame");
        String::from_utf8(bytes.to_vec()).expect("event text")
    }

    #[test]
    fn subscription_precedes_the_snapshot_and_ring_reads() {
        let source = RecordingSource::new();

        let seed = subscribe_then_read(&source);

        assert_eq!(*source.order.borrow(), vec!["subscribe", "view", "ring"]);
        assert!(seed.ring.is_empty());
    }

    #[tokio::test]
    async fn ring_and_live_events_are_deduplicated_by_seq() {
        let (tx, rx) = broadcast::channel(4);
        let view = Arc::new(PublicGameView::waiting("game-id", 7));
        let latest = Arc::clone(&view);
        let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let stream = activity_stream(
            rx,
            Arc::clone(&view),
            vec![event(1)],
            0,
            move || Arc::clone(&latest),
            shutdown_rx,
        );
        let mut body = Sse::new(stream).into_response().into_body();
        tx.send(event(1)).expect("duplicate event sent");
        tx.send(event(2)).expect("new event sent");

        let snapshot = next_event(&mut body).await;
        let first = next_event(&mut body).await;
        let second = next_event(&mut body).await;

        assert!(snapshot.starts_with("event: snapshot\n"));
        assert!(!snapshot.contains("id:"));
        assert!(first.contains("id: 1\n"));
        assert!(second.contains("id: 2\n"));
        assert_eq!(first.matches("id: 1\n").count(), 1);
    }

    #[tokio::test]
    async fn a_lagged_receiver_sends_a_fresh_snapshot_and_continues() {
        let (tx, rx) = broadcast::channel(2);
        let view = Arc::new(PublicGameView::waiting("game-id", 7));
        let latest = Arc::clone(&view);
        let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let stream = activity_stream(
            rx,
            Arc::clone(&view),
            Vec::new(),
            0,
            move || Arc::clone(&latest),
            shutdown_rx,
        );
        let mut body = Sse::new(stream).into_response().into_body();

        assert!(next_event(&mut body).await.starts_with("event: snapshot\n"));
        tx.send(event(1)).expect("event sent");
        assert!(next_event(&mut body).await.contains("id: 1\n"));
        // Overrun the two-slot channel so the receiver reports `Lagged`.
        for seq in 2..=4 {
            tx.send(event(seq)).expect("event sent");
        }

        let recovered = next_event(&mut body).await;
        let first_live = next_event(&mut body).await;
        let second_live = next_event(&mut body).await;

        assert!(recovered.starts_with("event: snapshot\n"));
        assert!(!recovered.contains("id:"));
        assert!(first_live.contains("id: 3\n"));
        assert!(second_live.contains("id: 4\n"));
    }

    /// Issue #1: firing the shutdown signal ends the stream even though
    /// the broadcast sender is still alive — otherwise axum's graceful
    /// shutdown waits forever on this connection.
    #[tokio::test]
    async fn shutdown_signal_ends_the_stream() {
        // `_tx` stays alive for the whole test: the sender never closes.
        let (_tx, rx) = broadcast::channel(4);
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let view = Arc::new(PublicGameView::waiting("game-id", 7));
        let latest = Arc::clone(&view);
        let stream = activity_stream(
            rx,
            Arc::clone(&view),
            Vec::new(),
            0,
            move || Arc::clone(&latest),
            shutdown_rx,
        );
        let mut body = Sse::new(stream).into_response().into_body();

        assert!(next_event(&mut body).await.starts_with("event: snapshot\n"));
        shutdown_tx.send(true).expect("shutdown signal sent");
        let frame = tokio::time::timeout(Duration::from_secs(2), body.frame())
            .await
            .expect("stream should end promptly after shutdown");
        assert!(frame.is_none(), "stream ended, no further frames");
    }
}
