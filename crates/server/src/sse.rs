//! Serializable bodies for the live and replay SSE streams.

use std::sync::Arc;

use dutch_blitz_protocol::PublicGameView;
use serde::Serialize;

use crate::game::ActivityEvent;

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
}
