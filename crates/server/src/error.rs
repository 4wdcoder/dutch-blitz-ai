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

    /// Returns a 409 error with the `join_id_conflict` code.
    pub fn join_id_conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "join_id_conflict",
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
