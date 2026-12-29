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
const TABS_JS: &str = include_str!("assets/tabs.js");
const INSPECTOR_JS: &str = include_str!("assets/inspector.js");
const PREVIEW_JS: &str = include_str!("assets/preview.js");
const LOGO_PNG: &[u8] = include_bytes!("assets/logo.png");
const FAVICON_PNG: &[u8] = include_bytes!("assets/favicon.png");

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

/// `GET /ui/assets/{file}` — serves allow-listed embedded CSS/JS/PNG assets (zero filesystem access).
pub async fn serve_asset(Path(file): Path<String>) -> Result<Response, ApiError> {
    let (content_type, body): (&'static str, &'static [u8]) = match file.as_str() {
        "styles.css" => ("text/css; charset=utf-8", STYLES_CSS.as_bytes()),
        "app.js" => ("application/javascript; charset=utf-8", APP_JS.as_bytes()),
        "tabs.js" => ("application/javascript; charset=utf-8", TABS_JS.as_bytes()),
        "inspector.js" => (
            "application/javascript; charset=utf-8",
            INSPECTOR_JS.as_bytes(),
        ),
        "preview.js" => (
            "application/javascript; charset=utf-8",
            PREVIEW_JS.as_bytes(),
        ),
        "logo.png" => ("image/png", LOGO_PNG),
        "favicon.png" => ("image/png", FAVICON_PNG),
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
