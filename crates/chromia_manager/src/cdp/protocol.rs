//! Flat-session Chrome DevTools Protocol (CDP) JSON-RPC envelope types, error
//! helpers, target ID codec, and URL/timestamp utilities.

use axum::http::HeaderMap;
use chromia::host::HostError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

/// CDP browser product string advertised in `/json/version` and
/// `Browser.getVersion` (matches Chromia's Chrome 160 stealth fingerprint).
pub const CDP_PRODUCT: &str = "Chrome/160.0.0.0";

/// CDP protocol version advertised by discovery and `Browser.getVersion`.
pub const CDP_PROTOCOL_VERSION: &str = "1.3";

/// V8 engine version string advertised by `/json/version` and `Browser.getVersion`.
pub const CDP_V8_VERSION: &str = "15.8.0";

/// WebKit version string advertised by `/json/version`.
pub const CDP_WEBKIT_VERSION: &str = "537.36";

/// JSON-RPC 2.0 parse error code.
pub const ERR_PARSE: i64 = -32700;
/// JSON-RPC 2.0 invalid request code.
pub const ERR_INVALID_REQUEST: i64 = -32600;
/// JSON-RPC 2.0 method not found code.
pub const ERR_METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC 2.0 invalid params code.
pub const ERR_INVALID_PARAMS: i64 = -32602;
/// CDP server/application error code (standard Chrome `-32000`).
pub const ERR_SERVER: i64 = -32000;

/// Incoming CDP JSON-RPC command frame (root or flat-session multiplexed).
#[derive(Debug, Clone, Deserialize)]
pub struct CdpIncoming {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default, rename = "sessionId")]
    pub session_id: Option<String>,
}

/// Outgoing CDP JSON-RPC error object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdpErrorObj {
    pub code: i64,
    pub message: String,
}

/// Outgoing CDP JSON-RPC response frame (success or error), optionally tagged
/// with a flat `sessionId`.
#[derive(Debug, Clone, Serialize)]
pub struct CdpReply {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<CdpErrorObj>,
    #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

impl CdpReply {
    pub fn ok(id: u64, session_id: Option<String>, result: Value) -> Self {
        Self {
            id,
            result: Some(result),
            error: None,
            session_id,
        }
    }

    pub fn err(id: u64, session_id: Option<String>, error: CdpErrorObj) -> Self {
        Self {
            id,
            result: None,
            error: Some(error),
            session_id,
        }
    }

    pub fn to_json_string(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|e| {
            json!({
                "id": self.id,
                "error": { "code": ERR_SERVER, "message": format!("serialization error: {e}") }
            })
            .to_string()
        })
    }
}

/// Outgoing CDP asynchronous event frame, optionally tagged with a flat
/// `sessionId`.
#[derive(Debug, Clone, Serialize)]
pub struct CdpEventMsg {
    pub method: String,
    pub params: Value,
    #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

impl CdpEventMsg {
    pub fn root(method: impl Into<String>, params: Value) -> Self {
        Self {
            method: method.into(),
            params,
            session_id: None,
        }
    }

    pub fn session(session_id: Option<String>, method: impl Into<String>, params: Value) -> Self {
        Self {
            method: method.into(),
            params,
            session_id,
        }
    }

    pub fn to_json_string(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }
}

/// Result alias for CDP command handlers.
pub type CdpResult<T = Value> = Result<T, CdpErrorObj>;

impl CdpErrorObj {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn method_not_found(method: &str) -> Self {
        Self::new(ERR_METHOD_NOT_FOUND, format!("'{method}' wasn't found"))
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(ERR_INVALID_PARAMS, message)
    }

    pub fn server(message: impl Into<String>) -> Self {
        Self::new(ERR_SERVER, message)
    }
}

impl From<HostError> for CdpErrorObj {
    fn from(err: HostError) -> Self {
        let msg = crate::error::redact_proxy_urls_in_text(&err.to_string());
        match err {
            HostError::InvalidConfig(_) => Self::invalid_params(msg),
            _ => Self::server(msg),
        }
    }
}

impl From<crate::error::ApiError> for CdpErrorObj {
    fn from(err: crate::error::ApiError) -> Self {
        let detail = err.detail();
        Self::server(detail.message)
    }
}

/// Encodes `(instance_id, tab_id)` into a URL-safe, unambiguous CDP `targetId`.
///
/// Neither Chromia `instance_id` (`[A-Za-z0-9_-]+`) nor `tab_id` (`tab-<n>`)
/// contains `.`, so `<instance_id>.<tab_id>` round-trips cleanly across HTTP
/// discovery routes, flat-session multiplexing, and main `frameId` references.
pub fn encode_target_id(instance_id: &str, tab_id: &str) -> String {
    format!("{instance_id}.{tab_id}")
}

/// Decodes a CDP `targetId` created by [`encode_target_id`] back into
/// `(instance_id, tab_id)`.
pub fn decode_target_id(target_id: &str) -> Option<(&str, &str)> {
    let (inst, tab) = target_id.rsplit_once('.')?;
    if inst.is_empty()
        || tab.is_empty()
        || inst.contains(['/', '\\', '.'])
        || tab.contains(['/', '\\', '.'])
    {
        return None;
    }
    Some((inst, tab))
}

/// Current monotonic-ish CDP timestamp in floating-point seconds since UNIX epoch.
pub fn cdp_timestamp() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Extracts `(url_without_fragment, optional_fragment_with_hash)` matching
/// Chrome's `Page.Frame` (`url` + `urlFragment`) payload split.
pub fn split_url_fragment(raw: &str) -> (&str, Option<&str>) {
    match raw.find('#') {
        Some(idx) => (&raw[..idx], Some(&raw[idx..])),
        None => (raw, None),
    }
}

/// Derives Chrome-compatible `(security_origin, domain_and_registry)` from a URL.
pub fn url_origin_and_domain(raw: &str) -> (String, String) {
    if raw.is_empty() || raw.eq_ignore_ascii_case("about:blank") {
        return ("://".to_string(), String::new());
    }
    match url::Url::parse(raw) {
        Ok(parsed) => {
            let origin = parsed.origin().ascii_serialization();
            let sec_origin = if origin == "null" || origin.is_empty() {
                "://".to_string()
            } else {
                origin
            };
            let host = parsed.host_str().unwrap_or("").to_string();
            (sec_origin, host)
        }
        Err(_) => ("://".to_string(), String::new()),
    }
}

/// Builds a Chrome-compatible `Page.Frame` JSON object.
pub fn build_frame_payload(
    frame_id: &str,
    parent_id: Option<&str>,
    loader_id: &str,
    url: &str,
    name: Option<&str>,
) -> Value {
    let effective_url = if url.is_empty() { "about:blank" } else { url };
    let (base_url, fragment) = split_url_fragment(effective_url);
    let (security_origin, domain_and_registry) = url_origin_and_domain(effective_url);
    let secure_ctx = if effective_url.starts_with("https://")
        || effective_url.starts_with("http://127.0.0.1")
        || effective_url.starts_with("http://localhost")
    {
        "Secure"
    } else {
        "InsecureScheme"
    };

    let mut obj = json!({
        "id": frame_id,
        "loaderId": loader_id,
        "url": base_url,
        "domainAndRegistry": domain_and_registry,
        "securityOrigin": security_origin,
        "mimeType": "text/html",
        "adFrameStatus": { "adFrameType": "none" },
        "secureContextType": secure_ctx,
        "crossOriginIsolatedContextType": "NotIsolated",
        "gatedAPIFeatures": [],
    });
    if let Some(map) = obj.as_object_mut() {
        if let Some(pid) = parent_id.filter(|s| !s.is_empty()) {
            map.insert("parentId".to_string(), Value::String(pid.to_string()));
        }
        if let Some(frag) = fragment {
            map.insert("urlFragment".to_string(), Value::String(frag.to_string()));
        }
        if let Some(n) = name.filter(|s| !s.is_empty()) {
            map.insert("name".to_string(), Value::String(n.to_string()));
        }
    }
    obj
}

/// Extracts the HTTP `Host` header (sanitized) and WebSocket scheme (`ws` or
/// `wss`) for constructing `webSocketDebuggerUrl` in discovery responses.
pub fn resolve_ws_origin(
    headers: &HeaderMap,
    fallback_addr: std::net::SocketAddr,
) -> (String, String) {
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or("").trim())
        .filter(|s| s.eq_ignore_ascii_case("https") || s.eq_ignore_ascii_case("wss"))
        .map(|_| "wss".to_string())
        .unwrap_or_else(|| "ws".to_string());

    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|h| !h.is_empty() && !h.contains(['\r', '\n', ' ', '/', '@', '?', '#']))
        .map(ToString::to_string)
        .unwrap_or_else(|| fallback_addr.to_string());

    (scheme, host)
}

/// Deserializes CDP request `params`, normalizing `null` to `{}`.
pub fn parse_cdp_params<T: serde::de::DeserializeOwned>(params: Value) -> CdpResult<T> {
    let normalized = if params.is_null() {
        Value::Object(serde_json::Map::new())
    } else {
        params
    };
    serde_json::from_value(normalized)
        .map_err(|e| CdpErrorObj::invalid_params(format!("invalid params: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_id_codec_round_trips_and_rejects_malformed() {
        let encoded = encode_target_id("inst-abc123_x", "tab-1");
        assert_eq!(encoded, "inst-abc123_x.tab-1");
        assert_eq!(decode_target_id(&encoded), Some(("inst-abc123_x", "tab-1")));
        assert_eq!(decode_target_id("no-dot"), None);
        assert_eq!(decode_target_id(".tab-1"), None);
        assert_eq!(decode_target_id("inst-1."), None);
        assert_eq!(decode_target_id("a/b.tab-1"), None);
        assert_eq!(decode_target_id("a.b.tab-1"), None);
    }

    #[test]
    fn split_url_fragment_and_origin_work() {
        assert_eq!(
            split_url_fragment("http://127.0.0.1:8080/page#top"),
            ("http://127.0.0.1:8080/page", Some("#top"))
        );
        assert_eq!(
            split_url_fragment("http://127.0.0.1:8080/page"),
            ("http://127.0.0.1:8080/page", None)
        );
        assert_eq!(
            url_origin_and_domain("http://127.0.0.1:8080/next"),
            ("http://127.0.0.1:8080".to_string(), "127.0.0.1".to_string())
        );
        assert_eq!(
            url_origin_and_domain("about:blank"),
            ("://".to_string(), String::new())
        );
    }

    #[test]
    fn resolve_ws_origin_rejects_query_and_fragment_injection_in_host() {
        let fallback: std::net::SocketAddr = "127.0.0.1:8787".parse().unwrap();
        for bad in [
            "evil.com?token=leak",
            "evil.com#frag",
            "evil.com/path",
            "user@evil.com",
        ] {
            let mut hdrs = HeaderMap::new();
            hdrs.insert(axum::http::header::HOST, bad.parse().unwrap());
            let (scheme, host) = resolve_ws_origin(&hdrs, fallback);
            assert_eq!(scheme, "ws");
            assert_eq!(host, "127.0.0.1:8787", "host '{bad}' must be rejected");
        }

        let mut ok_hdrs = HeaderMap::new();
        ok_hdrs.insert(axum::http::header::HOST, "127.0.0.1:9222".parse().unwrap());
        ok_hdrs.insert("x-forwarded-proto", "https".parse().unwrap());
        let (scheme, host) = resolve_ws_origin(&ok_hdrs, fallback);
        assert_eq!(scheme, "wss");
        assert_eq!(host, "127.0.0.1:9222");
    }
}
