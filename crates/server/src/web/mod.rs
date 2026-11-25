//! Embedded web pages and static assets for the monitor and replay viewer.

use axum::{
    extract::Path,
    http::{header, HeaderName, HeaderValue, StatusCode},
    response::Response,
};

use crate::{error::ApiError, handlers::parse_game_id, replay::validate_run_name};

/// Content-Security-Policy applied to every HTML and static-asset response.
pub const CSP: &str =
    "default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'";

pub const VIEWER_HTML: &str = include_str!("viewer.html");
pub const BROWSE_HTML: &str = include_str!("browse.html");
pub const MONITOR_INDEX_HTML: &str = include_str!("monitor_index.html");
pub const APP_CSS: &str = include_str!("app.css");
pub const VIEWER_JS: &str = include_str!("viewer.js");
pub const BROWSE_JS: &str = include_str!("browse.js");
pub const MONITOR_INDEX_JS: &str = include_str!("monitor_index.js");

const HTML_CONTENT_TYPE: HeaderValue = HeaderValue::from_static("text/html; charset=utf-8");
const CSS_CONTENT_TYPE: HeaderValue = HeaderValue::from_static("text/css; charset=utf-8");
const JS_CONTENT_TYPE: HeaderValue =
    HeaderValue::from_static("application/javascript; charset=utf-8");
const CSP_VALUE: HeaderValue = HeaderValue::from_static(CSP);
const NOSNIFF_VALUE: HeaderValue = HeaderValue::from_static("nosniff");
const NOSNIFF_HEADER: HeaderName = HeaderName::from_static("x-content-type-options");

/// Serves the shared viewer page for a live game after validating the id.
pub async fn monitor_page(Path(raw_game_id): Path<String>) -> Result<Response, ApiError> {
    parse_game_id(&raw_game_id)?;
    Ok(response(VIEWER_HTML, HTML_CONTENT_TYPE))
}

/// Serves the shared viewer page for a replayed game.
pub async fn replay_page(Path((run, index)): Path<(String, String)>) -> Result<Response, ApiError> {
    validate_run_name(&run)?;
    index
        .parse::<u32>()
        .map_err(|_| ApiError::invalid_replay_ref("invalid replay game index"))?;
    Ok(response(VIEWER_HTML, HTML_CONTENT_TYPE))
}

/// Serves the run browser page.
pub async fn browse_index_page() -> Result<Response, ApiError> {
    Ok(response(BROWSE_HTML, HTML_CONTENT_TYPE))
}

/// Serves the game browser page for one run.
pub async fn browse_games_page(Path(run): Path<String>) -> Result<Response, ApiError> {
    validate_run_name(&run)?;
    Ok(response(BROWSE_HTML, HTML_CONTENT_TYPE))
}

/// Serves the monitor index page.
pub async fn monitor_index_page() -> Result<Response, ApiError> {
    Ok(response(MONITOR_INDEX_HTML, HTML_CONTENT_TYPE))
}

/// Serves one embedded static asset by allowlisted name.
pub async fn static_asset(Path(asset): Path<String>) -> Result<Response, ApiError> {
    match asset.as_str() {
        "style.css" => Ok(response(APP_CSS, CSS_CONTENT_TYPE)),
        "viewer.js" => Ok(response(VIEWER_JS, JS_CONTENT_TYPE)),
        "browse.js" => Ok(response(BROWSE_JS, JS_CONTENT_TYPE)),
        "monitor_index.js" => Ok(response(MONITOR_INDEX_JS, JS_CONTENT_TYPE)),
        _ => Err(ApiError::route_not_found(format!(
            "unknown static asset: {asset}"
        ))),
    }
}

fn response(body: &'static str, content_type: HeaderValue) -> Response {
    let mut response = Response::new(body.into());
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, content_type);
    headers.insert(header::CONTENT_SECURITY_POLICY, CSP_VALUE);
    headers.insert(NOSNIFF_HEADER, NOSNIFF_VALUE);
    response
}
