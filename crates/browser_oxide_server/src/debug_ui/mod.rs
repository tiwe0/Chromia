//! Embedded Debug Web Inspector static asset server (`GET /ui` and `GET /ui/assets/{file}`).
//!
//! Compiled strictly under `#[cfg(feature = "debug")]`. Serves only static HTML/CSS/JS
//! frontend assets with strict Content-Security-Policy and `X-Content-Type-Options: nosniff`
//! headers — zero server secrets and zero instance data are ever exposed here.

use crate::error::ApiError;
use axum::extract::Path;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

const INDEX_HTML: &str = include_str!("assets/index.html");
const STYLES_CSS: &str = include_str!("assets/styles.css");
const APP_JS: &str = include_str!("assets/app.js");
const INSPECTOR_JS: &str = include_str!("assets/inspector.js");
const PREVIEW_JS: &str = include_str!("assets/preview.js");

/// Strict Content-Security-Policy applied to `/ui` HTML responses.
pub const UI_CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data: https: http:; frame-src 'self' blob: data:; connect-src 'self' ws: wss:";

/// `GET /ui` and `GET /ui/` — serves the embedded Debug Web Inspector shell.
pub async fn serve_index() -> Response {
    let mut resp = (StatusCode::OK, INDEX_HTML).into_response();
    let headers = resp.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(UI_CONTENT_SECURITY_POLICY),
    );
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// `GET /ui/assets/{file}` — serves allow-listed embedded CSS/JS assets (zero filesystem access).
pub async fn serve_asset(Path(file): Path<String>) -> Result<Response, ApiError> {
    let (content_type, body) = match file.as_str() {
        "styles.css" => ("text/css; charset=utf-8", STYLES_CSS),
        "app.js" => ("application/javascript; charset=utf-8", APP_JS),
        "inspector.js" => ("application/javascript; charset=utf-8", INSPECTOR_JS),
        "preview.js" => ("application/javascript; charset=utf-8", PREVIEW_JS),
        _ => {
            return Err(ApiError::not_found(
                "not_found",
                format!("debug UI asset '{file}' not found"),
            ));
        }
    };

    let mut resp = (StatusCode::OK, body).into_response();
    let headers = resp.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}
