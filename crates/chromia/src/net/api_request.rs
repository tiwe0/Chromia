//! Direct `APIRequestContext` (`HttpClient::send_api_request`) that reuses an
//! instance's BoringSSL TLS/H2 fingerprint, proxy + bypass rules, shared
//! `CookieJar`, `BandwidthMeter`, and `NetworkInterceptor` without spinning up
//! V8 or mutating any JS globals.

use super::capture::{detect_binary, header_value_ci};
use super::intercept_hooks::{
    HookMeta, check_policy, record_mock_capture, record_network_completion, response_from_mock,
    send_method_over_transport,
};
use super::lock::lock;
use super::policy::{PolicyDecision, ResourceType, validate_header_pair};
use super::{
    HttpClient, has_header, headers, insert_before_priority, merge_headers, resolve_redirect,
};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use url::Url;

/// Default timeout for [`HttpClient::send_api_request`] (`30s`).
pub const DEFAULT_API_REQUEST_TIMEOUT_MS: u64 = 30_000;
/// Maximum timeout accepted by [`HttpClient::send_api_request`] (`120s`).
pub const MAX_API_REQUEST_TIMEOUT_MS: u64 = 120_000;
/// Maximum outbound request body bytes (`16 MiB`).
pub const MAX_API_REQUEST_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Pre-decode upper bound on base64-encoded request bodies to avoid huge
/// transient heap allocations before size enforcement.
const MAX_API_REQUEST_BODY_BASE64_LEN: usize = (MAX_API_REQUEST_BODY_BYTES / 3 + 2) * 4;
/// Maximum response body bytes returned by [`HttpClient::send_api_request`] (`32 MiB`).
pub const MAX_API_RESPONSE_BODY_BYTES: usize = 32 * 1024 * 1024;
/// Maximum HTTP redirect hops followed when `follow_redirects: true`.
pub const MAX_API_REDIRECTS: u8 = 10;

fn default_get() -> String {
    "GET".to_string()
}

fn default_true() -> bool {
    true
}

/// Header profile strategy for [`ApiRequestOptions`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApiHeaderMode {
    /// Emulate browser `fetch()` headers (`Sec-Fetch-Dest: empty`, `Accept: */*`).
    #[default]
    Fetch,
    /// Emulate top-level navigation headers (`Accept: text/html,...`, Client Hints).
    Navigate,
    /// Send only caller-provided headers (plus `CookieJar` cookies unless supplied).
    Raw,
}

/// Request specification for [`HttpClient::send_api_request`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiRequestOptions {
    #[serde(default = "default_get")]
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub body_base64: Option<String>,
    #[serde(default)]
    pub header_mode: ApiHeaderMode,
    #[serde(default)]
    pub referer: Option<String>,
    #[serde(default = "default_true")]
    pub follow_redirects: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl ApiRequestOptions {
    /// Convenience constructor for a GET request in [`ApiHeaderMode::Fetch`] mode.
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: "GET".to_string(),
            url: url.into(),
            headers: HashMap::new(),
            body: None,
            body_base64: None,
            header_mode: ApiHeaderMode::Fetch,
            referer: None,
            follow_redirects: true,
            timeout_ms: None,
        }
    }
}

/// Response returned by [`HttpClient::send_api_request`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiResponse {
    pub url: String,
    pub status: u16,
    pub headers: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_base64: Option<String>,
    pub is_binary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub duration_ms: u64,
    pub bytes_rx: usize,
    pub redirects: u8,
}

/// Errors surfaced by [`HttpClient::send_api_request`].
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum ApiRequestError {
    #[error("{0}")]
    InvalidRequest(String),
    #[error("{0}")]
    Blocked(String),
    #[error("{0}")]
    Timeout(String),
    #[error("{0}")]
    Network(String),
}

struct ValidatedRequest {
    method: String,
    url: Url,
    extra_headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    referer: Option<String>,
    origin: Option<String>,
    timeout: Duration,
}

fn validate_options(opts: &ApiRequestOptions) -> Result<ValidatedRequest, ApiRequestError> {
    let method = opts.method.trim().to_ascii_uppercase();
    if !matches!(
        method.as_str(),
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
    ) {
        return Err(ApiRequestError::InvalidRequest(format!(
            "unsupported HTTP method '{}'",
            opts.method
        )));
    }
    let parsed = Url::parse(opts.url.trim())
        .map_err(|e| ApiRequestError::InvalidRequest(format!("invalid URL: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ApiRequestError::InvalidRequest(format!(
            "unsupported URL scheme '{}': only http and https are allowed",
            parsed.scheme()
        )));
    }
    if parsed.host_str().is_none() {
        return Err(ApiRequestError::InvalidRequest(
            "URL must contain a host".to_string(),
        ));
    }

    if opts.body.is_some() && opts.body_base64.is_some() {
        return Err(ApiRequestError::InvalidRequest(
            "cannot specify both body and body_base64".to_string(),
        ));
    }
    let body = if let Some(b64) = &opts.body_base64 {
        if b64.len() > MAX_API_REQUEST_BODY_BASE64_LEN {
            return Err(ApiRequestError::InvalidRequest(format!(
                "request body exceeds {MAX_API_REQUEST_BODY_BYTES} bytes"
            )));
        }
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(b64.as_bytes())
            .map_err(|e| ApiRequestError::InvalidRequest(format!("invalid body_base64: {e}")))?;
        if decoded.len() > MAX_API_REQUEST_BODY_BYTES {
            return Err(ApiRequestError::InvalidRequest(format!(
                "request body exceeds {MAX_API_REQUEST_BODY_BYTES} bytes"
            )));
        }
        Some(decoded)
    } else if let Some(text) = &opts.body {
        if text.len() > MAX_API_REQUEST_BODY_BYTES {
            return Err(ApiRequestError::InvalidRequest(format!(
                "request body exceeds {MAX_API_REQUEST_BODY_BYTES} bytes"
            )));
        }
        Some(text.as_bytes().to_vec())
    } else {
        None
    };

    let mut extra_headers = Vec::with_capacity(opts.headers.len());
    for (k, v) in &opts.headers {
        validate_header_pair(k, v).map_err(|e| ApiRequestError::InvalidRequest(e.to_string()))?;
        let lower = k.trim().to_ascii_lowercase();
        if lower == "host" || lower == "connection" {
            continue;
        }
        extra_headers.push((lower, v.clone()));
    }

    let (referer, origin) = if let Some(raw_ref) = &opts.referer {
        let trimmed = raw_ref.trim();
        if trimmed.contains(['\r', '\n', '\0']) {
            return Err(ApiRequestError::InvalidRequest(
                "referer contains invalid control characters".to_string(),
            ));
        }
        let mut ref_url = Url::parse(trimmed)
            .map_err(|e| ApiRequestError::InvalidRequest(format!("invalid referer URL: {e}")))?;
        if !matches!(ref_url.scheme(), "http" | "https") {
            return Err(ApiRequestError::InvalidRequest(
                "referer must use http or https scheme".to_string(),
            ));
        }
        ref_url.set_fragment(None);
        let orig = ref_url.origin().ascii_serialization();
        (Some(ref_url.to_string()), Some(orig))
    } else {
        (None, None)
    };

    let timeout_ms = match opts.timeout_ms {
        None => DEFAULT_API_REQUEST_TIMEOUT_MS,
        Some(0) => {
            return Err(ApiRequestError::InvalidRequest(
                "timeout_ms must be greater than 0".to_string(),
            ));
        }
        Some(ms) if ms > MAX_API_REQUEST_TIMEOUT_MS => {
            return Err(ApiRequestError::InvalidRequest(format!(
                "timeout_ms must not exceed {MAX_API_REQUEST_TIMEOUT_MS}"
            )));
        }
        Some(ms) => ms,
    };

    Ok(ValidatedRequest {
        method,
        url: parsed,
        extra_headers,
        body,
        referer,
        origin,
        timeout: Duration::from_millis(timeout_ms),
    })
}

/// Enforce RFC 9110 / Fetch redirect hygiene:
/// - Cross-origin redirects strip caller `authorization`, `proxy-authorization`,
///   and `cookie` (jar cookies for the destination origin are re-injected).
/// - HTTPS → HTTP downgrades clear `current_referer`, `current_origin`, and
///   caller-supplied `referer` / `origin` so sensitive HTTPS paths are never
///   leaked over plaintext HTTP.
fn sanitize_redirect_state(
    current_url: &Url,
    next_url: &Url,
    caller_headers: &mut Vec<(String, String)>,
    current_referer: &mut Option<String>,
    current_origin: &mut Option<String>,
) {
    if next_url.origin() != current_url.origin() {
        caller_headers.retain(|(k, _)| {
            !k.eq_ignore_ascii_case("authorization")
                && !k.eq_ignore_ascii_case("proxy-authorization")
                && !k.eq_ignore_ascii_case("cookie")
        });
    }
    if current_url.scheme() == "https" && next_url.scheme() == "http" {
        *current_referer = None;
        *current_origin = None;
        caller_headers.retain(|(k, _)| {
            !k.eq_ignore_ascii_case("referer") && !k.eq_ignore_ascii_case("origin")
        });
    }
}

impl HttpClient {
    /// Execute a direct HTTP(S) request using this client's exact BoringSSL
    /// TLS/HTTP2 fingerprint, proxy + bypass configuration, shared `CookieJar`,
    /// `BandwidthMeter`, and `NetworkInterceptor` (policy + capture).
    pub async fn send_api_request(
        &self,
        opts: &ApiRequestOptions,
    ) -> Result<ApiResponse, ApiRequestError> {
        let req = validate_options(opts)?;
        let started = Instant::now();
        let timeout = req.timeout;
        let max_hops = if opts.follow_redirects {
            MAX_API_REDIRECTS
        } else {
            0
        };

        let fut = async {
            let mut current_url = req.url;
            let mut current_method = req.method;
            let mut current_body = req.body;
            let mut caller_headers = req.extra_headers;
            let mut current_referer = req.referer;
            let mut current_origin = req.origin;
            let mut redirects = 0u8;

            loop {
                let hop_started = Instant::now();
                let url_str = current_url.as_str().to_string();
                if current_url.scheme() == "http"
                    && current_referer
                        .as_deref()
                        .is_some_and(|r| r.starts_with("https://"))
                {
                    current_referer = None;
                    current_origin = None;
                }
                let res_type = match opts.header_mode {
                    ApiHeaderMode::Navigate => ResourceType::Document,
                    ApiHeaderMode::Fetch | ApiHeaderMode::Raw => ResourceType::Fetch,
                };

                let mut hdrs = match opts.header_mode {
                    ApiHeaderMode::Fetch => {
                        let mut base = headers::nav_headers_fetch(
                            &self.profile,
                            &url_str,
                            current_origin.as_deref(),
                        );
                        if let Some(ref r) = current_referer
                            && !has_header(&caller_headers, "referer")
                        {
                            merge_headers(&mut base, &[("referer".to_string(), r.clone())]);
                        }
                        merge_headers(&mut base, &caller_headers);
                        base
                    }
                    ApiHeaderMode::Navigate => {
                        let host = current_url.host_str().unwrap_or("");
                        let upgraded = self.has_accept_ch(host).await;
                        let mut base =
                            headers::nav_headers_for_url(&self.profile, &url_str, upgraded);
                        if let Some(ref r) = current_referer
                            && !has_header(&caller_headers, "referer")
                        {
                            merge_headers(&mut base, &[("referer".to_string(), r.clone())]);
                        }
                        merge_headers(&mut base, &caller_headers);
                        base
                    }
                    ApiHeaderMode::Raw => {
                        let mut base = caller_headers.clone();
                        if let Some(ref r) = current_referer
                            && !has_header(&base, "referer")
                        {
                            base.push(("referer".to_string(), r.clone()));
                        }
                        base
                    }
                };

                if !has_header(&hdrs, "cookie") {
                    let cookies = lock(&self.cookies).cookies_for(&current_url);
                    if let Some(cookies) = cookies {
                        insert_before_priority(&mut hdrs, "cookie".to_string(), cookies);
                    }
                }

                let response = match check_policy(self, &current_method, &url_str, res_type) {
                    PolicyDecision::Block => {
                        return Err(ApiRequestError::Blocked(format!(
                            "request blocked by network policy: {url_str}"
                        )));
                    }
                    PolicyDecision::Mock(payload) => {
                        let mock_resp = response_from_mock(&url_str, payload);
                        record_mock_capture(
                            self,
                            None,
                            &current_method,
                            &url_str,
                            Some(&hdrs),
                            current_body.as_deref(),
                            &mock_resp,
                        );
                        mock_resp
                    }
                    PolicyDecision::Allow => {
                        let resp = send_method_over_transport(
                            self,
                            &current_method,
                            &current_url,
                            &hdrs,
                            current_body.as_deref(),
                        )
                        .await
                        .map_err(|e| ApiRequestError::Network(e.to_string()))?;
                        record_network_completion(
                            self,
                            HookMeta {
                                resource_type: Some(res_type),
                                tab_id: None,
                                skip_policy: true,
                                skip_capture: false,
                                skip_download_capture: true,
                            },
                            &current_method,
                            &url_str,
                            &hdrs,
                            current_body.as_deref(),
                            &resp,
                            hop_started.elapsed().as_millis() as u64,
                        );
                        resp
                    }
                };

                if matches!(response.status, 301 | 302 | 303 | 307 | 308)
                    && redirects < max_hops
                    && let Some(loc) = header_value_ci(&response.headers, "location")
                {
                    let next_str = resolve_redirect(&url_str, loc)
                        .map_err(|e| ApiRequestError::Network(e.to_string()))?;
                    let next_url = Url::parse(&next_str).map_err(|e| {
                        ApiRequestError::Network(format!("invalid redirect URL: {e}"))
                    })?;
                    if !matches!(next_url.scheme(), "http" | "https") {
                        return Err(ApiRequestError::InvalidRequest(format!(
                            "redirect to unsupported scheme '{}'",
                            next_url.scheme()
                        )));
                    }
                    sanitize_redirect_state(
                        &current_url,
                        &next_url,
                        &mut caller_headers,
                        &mut current_referer,
                        &mut current_origin,
                    );
                    if matches!(response.status, 301..=303)
                        && !matches!(current_method.as_str(), "GET" | "HEAD")
                    {
                        current_method = "GET".to_string();
                        current_body = None;
                        caller_headers.retain(|(k, _)| {
                            !k.eq_ignore_ascii_case("content-type")
                                && !k.eq_ignore_ascii_case("content-length")
                        });
                    }
                    current_url = next_url;
                    redirects = redirects.saturating_add(1);
                    continue;
                }

                if response.body.len() > MAX_API_RESPONSE_BODY_BYTES {
                    return Err(ApiRequestError::Network(format!(
                        "response body ({} bytes) exceeds {MAX_API_RESPONSE_BODY_BYTES} byte limit",
                        response.body.len()
                    )));
                }

                let content_type =
                    header_value_ci(&response.headers, "content-type").map(str::to_owned);
                let bytes_rx = response.body.len();
                let binary_hint = detect_binary(content_type.as_deref(), &response.body);
                let (body_text, body_base64) = if binary_hint {
                    (
                        None,
                        Some(base64::engine::general_purpose::STANDARD.encode(&response.body)),
                    )
                } else {
                    match String::from_utf8(response.body) {
                        Ok(s) => (Some(s), None),
                        Err(err) => (
                            None,
                            Some(
                                base64::engine::general_purpose::STANDARD.encode(err.into_bytes()),
                            ),
                        ),
                    }
                };
                let is_binary = body_text.is_none();

                return Ok(ApiResponse {
                    url: response.url,
                    status: response.status,
                    headers: response.headers,
                    body_text,
                    body_base64,
                    is_binary,
                    content_type,
                    duration_ms: started.elapsed().as_millis() as u64,
                    bytes_rx,
                    redirects,
                });
            }
        };

        tokio::time::timeout(timeout, fut).await.map_err(|_| {
            ApiRequestError::Timeout(format!(
                "API request timed out after {}ms",
                timeout.as_millis()
            ))
        })?
    }
}

#[cfg(test)]
#[path = "api_request_tests.rs"]
mod tests;
