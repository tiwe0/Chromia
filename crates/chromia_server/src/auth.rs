//! Optional Bearer token authentication middleware.

use crate::error::ApiError;
use axum::extract::{Request, State};
use axum::http::header;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::sync::Arc;

/// Shared authentication configuration injected into the auth middleware layer.
#[derive(Debug, Clone, Default)]
pub struct AuthConfig {
    token: Option<Arc<str>>,
}

impl AuthConfig {
    /// Creates an [`AuthConfig`] from an optional token. Empty tokens are treated as disabled.
    pub fn new(token: Option<String>) -> Self {
        let token = token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .map(Arc::<str>::from);
        Self { token }
    }

    /// Returns true if Bearer authentication is enabled.
    pub fn is_enabled(&self) -> bool {
        self.token.is_some()
    }

    /// Constant-time verification of a candidate token against the configured secret.
    pub fn verify(&self, candidate: &str) -> bool {
        let Some(expected) = self.token.as_deref() else {
            return true;
        };
        constant_time_eq(expected.as_bytes(), candidate.as_bytes())
    }
}

/// Constant-time equality over byte slices to prevent timing side-channels on token checks.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff: u8 = if a.len() == b.len() { 0 } else { 1 };
    for i in 0..max_len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}

/// Extracts `Authorization: Bearer <token>` header value.
fn extract_bearer_header(req: &Request) -> Option<&str> {
    let header_val = req.headers().get(header::AUTHORIZATION)?.to_str().ok()?;
    let trimmed = header_val.trim();
    let (scheme, rest) = trimmed.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// Extracts and percent-decodes `?token=<token>` from query parameters (allowed for
/// WebSocket upgrade routes where browser clients cannot attach custom Authorization headers).
fn extract_ws_query_token(req: &Request) -> Option<String> {
    let path = req.uri().path();
    if path != "/ws" && !path.starts_with("/ws/") {
        return None;
    }
    let query = req.uri().query()?;
    for pair in query.split('&') {
        if let Some((key, val)) = pair.split_once('=') {
            if key == "token" && !val.is_empty() {
                let decoded = percent_decode_utf8(val)?;
                if !decoded.is_empty() {
                    return Some(decoded);
                }
            }
        }
    }
    None
}

/// RFC 3986 percent-decoding into UTF-8 (handles `%2B`, `%2F`, `%3D`, etc. for
/// base64 or special-character bearer tokens; rejects malformed escapes and non-UTF-8).
fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = decode_hex_nibble(bytes[i + 1])?;
            let lo = decode_hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn decode_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Axum middleware enforcing Bearer authentication when `api_token` is configured.
pub async fn require_bearer_auth(
    State(auth): State<AuthConfig>,
    req: Request,
    next: Next,
) -> Response {
    if !auth.is_enabled() {
        return next.run(req).await;
    }

    if let Some(token) = extract_bearer_header(&req) {
        if auth.verify(token) {
            return next.run(req).await;
        }
        return ApiError::unauthorized("invalid bearer token").into_response();
    }

    if let Some(token) = extract_ws_query_token(&req) {
        if auth.verify(&token) {
            return next.run(req).await;
        }
        return ApiError::unauthorized("invalid websocket token").into_response();
    }

    ApiError::unauthorized("missing Authorization: Bearer <token> header").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq(b"secret-token", b"secret-token"));
        assert!(!constant_time_eq(b"secret-token", b"secret-tokeN"));
        assert!(!constant_time_eq(b"short", b"longer-token"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn auth_config_disabled_when_none_or_empty() {
        assert!(!AuthConfig::new(None).is_enabled());
        assert!(!AuthConfig::new(Some("   ".into())).is_enabled());
        let cfg = AuthConfig::new(Some("my-secret".into()));
        assert!(cfg.is_enabled());
        assert!(cfg.verify("my-secret"));
        assert!(!cfg.verify("wrong"));
    }

    #[test]
    fn percent_decode_handles_base64_and_rejects_malformed() {
        assert_eq!(
            percent_decode_utf8("abc%2Bdef%2Fghi%3D").as_deref(),
            Some("abc+def/ghi=")
        );
        assert_eq!(
            percent_decode_utf8("plain+token/ok=").as_deref(),
            Some("plain+token/ok=")
        );
        assert!(percent_decode_utf8("truncated%2").is_none());
        assert!(percent_decode_utf8("invalid%ZZhex").is_none());
        assert!(percent_decode_utf8("bad%FFutf8").is_none());
    }
}
