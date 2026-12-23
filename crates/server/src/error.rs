//! API error mapping.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use dutch_blitz_protocol::{ErrorBody, ErrorResponse};

/// Error returned by HTTP handlers.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    /// Returns a 400 error with the `invalid_request` code.
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_request",
            message: message.into(),
        }
    }

    /// Returns a 404 error with the `game_not_found` code.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "game_not_found",
            message: message.into(),
        }
    }

    /// Returns a 404 error with the `route_not_found` code.
    pub fn route_not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "route_not_found",
            message: message.into(),
        }
    }

    /// Returns a 405 error with the `method_not_allowed` code.
    pub fn method_not_allowed(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::METHOD_NOT_ALLOWED,
            code: "method_not_allowed",
            message: message.into(),
        }
    }

    /// Returns a 403 error with the `not_a_player` code.
    pub fn not_a_player(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: "not_a_player",
            message: message.into(),
        }
    }

    /// Returns a 409 error with the `game_full` code.
    pub fn game_full(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "game_full",
            message: message.into(),
        }
    }

    /// Returns a 409 error with the `not_accepting_players` code.
    pub fn not_accepting_players(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "not_accepting_players",
            message: message.into(),
        }
    }

    /// Returns a 409 error with the `start_not_ready` code.
    pub fn start_not_ready(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "start_not_ready",
            message: message.into(),
        }
    }

    /// Returns a 408 error with the `start_timeout` code.
    pub fn start_timeout(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::REQUEST_TIMEOUT,
            code: "start_timeout",
            message: message.into(),
        }
    }

    /// Returns a 409 error with the `already_started` code.
    pub fn already_started(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "already_started",
            message: message.into(),
        }
    }

    /// Returns a 409 error with the `game_finished` code.
    pub fn game_finished(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "game_finished",
            message: message.into(),
        }
    }

    /// Returns a 409 error with the `round_over` code.
    pub fn round_over(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "round_over",
            message: message.into(),
        }
    }

    /// Returns a 409 error with the `action_id_conflict` code.
    pub fn action_id_conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "action_id_conflict",
            message: message.into(),
        }
    }

    /// Returns a 409 error with the `invalid_move` code.
    pub fn invalid_move(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "invalid_move",
            message: message.into(),
        }
    }

    /// Returns a 409 error with the `join_id_conflict` code.
    pub fn join_id_conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "join_id_conflict",
            message: message.into(),
        }
    }

    /// Returns a 400 error with the `invalid_replay_ref` code.
    pub fn invalid_replay_ref(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_replay_ref",
            message: message.into(),
        }
    }

    /// Returns a 404 error with the `replay_not_found` code.
    pub fn replay_not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "replay_not_found",
            message: message.into(),
        }
    }

    /// Returns a 422 error with the `replay_invalid` code.
    pub fn replay_invalid(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "replay_invalid",
            message: message.into(),
        }
    }

    /// Returns a 500 error with the `internal` code.
    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal",
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status;
        let body = ErrorResponse {
            error: ErrorBody {
                code: self.code.to_owned(),
                message: self.message,
            },
        };
        (status, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;

    use super::*;

    async fn error_body(error: ApiError) -> serde_json::Value {
        let response = error.into_response();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("error body should be readable");
        serde_json::from_slice(&bytes).expect("error body should be JSON")
    }

    #[tokio::test]
    async fn invalid_replay_ref_is_a_400_envelope() {
        let response = ApiError::invalid_replay_ref("bad run").into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = error_body(ApiError::invalid_replay_ref("bad run")).await;
        assert_eq!(
            body,
            serde_json::json!({"error": {"code": "invalid_replay_ref", "message": "bad run"}})
        );
    }

    #[tokio::test]
    async fn replay_not_found_is_a_404_envelope() {
        let response = ApiError::replay_not_found("missing run").into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = error_body(ApiError::replay_not_found("missing run")).await;
        assert_eq!(
            body,
            serde_json::json!({"error": {"code": "replay_not_found", "message": "missing run"}})
        );
    }

    #[tokio::test]
    async fn replay_invalid_is_a_422_envelope() {
        let response = ApiError::replay_invalid("bad JSONL").into_response();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = error_body(ApiError::replay_invalid("bad JSONL")).await;
        assert_eq!(
            body,
            serde_json::json!({"error": {"code": "replay_invalid", "message": "bad JSONL"}})
        );
    }
}
