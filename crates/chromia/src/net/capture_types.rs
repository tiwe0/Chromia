//! Serializable capture rule, exchange, query, and wait types for
//! [`super::capture`].

use super::policy::{NetworkPolicy, PolicyError, UrlPattern};
use super::ws_capture::WsCaptureRule;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Default maximum response body captured per matching exchange (`2 MiB`).
pub const DEFAULT_CAPTURE_MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
/// Hard ceiling on per-exchange captured response body bytes (`16 MiB`).
pub const HARD_MAX_CAPTURE_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of retained exchanges in an instance's capture ring.
pub const MAX_CAPTURE_ENTRIES: usize = 128;
/// Maximum total memory footprint retained in an instance's capture ring (`32 MiB`).
pub const MAX_CAPTURE_TOTAL_BYTES: usize = 32 * 1024 * 1024;
/// Maximum number of persistent capture rules per instance.
pub const MAX_CAPTURE_RULES: usize = 64;
/// Default `wait_for_response` timeout (`15s`).
pub const DEFAULT_WAIT_FOR_RESPONSE_TIMEOUT_MS: u64 = 15_000;
/// Maximum `wait_for_response` timeout (`120s`).
pub const MAX_WAIT_FOR_RESPONSE_TIMEOUT_MS: u64 = 120_000;

fn default_capture_max_body_bytes() -> usize {
    DEFAULT_CAPTURE_MAX_BODY_BYTES
}

/// Errors returned by [`super::capture::NetworkInterceptor`] operations.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum CaptureError {
    #[error("{0}")]
    InvalidConfig(String),
    #[error("{0}")]
    WaitTimeout(String),
}

impl From<PolicyError> for CaptureError {
    fn from(err: PolicyError) -> Self {
        Self::InvalidConfig(err.to_string())
    }
}

/// Rule selecting which HTTP responses to record into the bounded capture ring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureRule {
    pub id: String,
    pub url_pattern: UrlPattern,
    #[serde(default)]
    pub methods: Vec<String>,
    #[serde(default)]
    pub content_types: Vec<String>,
    #[serde(default = "default_capture_max_body_bytes")]
    pub max_body_bytes: usize,
    #[serde(default)]
    pub capture_request_headers: bool,
    #[serde(default)]
    pub capture_request_body: bool,
}

/// Combined network ruleset installed on a browser instance.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkRulesConfig {
    #[serde(default)]
    pub capture_rules: Vec<CaptureRule>,
    #[serde(default)]
    pub ws_capture_rules: Vec<WsCaptureRule>,
    #[serde(default)]
    pub policy: NetworkPolicy,
}

/// One captured HTTP request/response exchange stored in
/// [`super::capture::NetworkInterceptor`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedExchange {
    pub seq: u64,
    pub rule_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    pub method: String,
    pub url: String,
    pub status: u16,
    pub response_headers: HashMap<String, String>,
    /// Raw captured response bytes (truncated to `rule.max_body_bytes`).
    /// Skipped in JSON serialization in favor of `body_text` / `body_base64`.
    #[serde(skip)]
    pub body: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_base64: Option<String>,
    pub is_binary: bool,
    pub body_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_headers: Option<HashMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body: Option<String>,
    pub duration_ms: u64,
    pub captured_at_ms: u64,
}

impl CapturedExchange {
    pub(crate) fn estimated_bytes(&self) -> usize {
        let hdr_bytes: usize = self
            .response_headers
            .iter()
            .map(|(k, v)| k.len() + v.len())
            .sum();
        let req_hdr_bytes: usize = self
            .request_headers
            .as_ref()
            .map_or(0, |m| m.iter().map(|(k, v)| k.len() + v.len()).sum());
        self.url.len()
            + self.body.len()
            + self.body_text.as_ref().map_or(0, String::len)
            + self.body_base64.as_ref().map_or(0, String::len)
            + self.request_body.as_ref().map_or(0, String::len)
            + hdr_bytes
            + req_hdr_bytes
            + 128
    }
}

/// Filter parameters for [`super::capture::NetworkInterceptor::query`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureQuery {
    #[serde(default)]
    pub rule_id: Option<String>,
    #[serde(default)]
    pub since_seq: Option<u64>,
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub drain: bool,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Parameters for [`super::capture::NetworkInterceptor::wait_for_response`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitForResponseOptions {
    #[serde(default)]
    pub rule_id: Option<String>,
    #[serde(default)]
    pub url_pattern: Option<UrlPattern>,
    #[serde(default)]
    pub methods: Vec<String>,
    #[serde(default)]
    pub status: Option<u16>,
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub since_seq: Option<u64>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// Raw exchange metadata supplied by `HttpClient` / `fetch_ext` when an HTTP
/// request completes.
pub struct ExchangeInput<'a> {
    pub tab_id: Option<&'a str>,
    pub method: &'a str,
    pub url: &'a str,
    pub status: u16,
    pub response_headers: &'a HashMap<String, String>,
    pub response_body: &'a [u8],
    pub request_headers: Option<&'a [(String, String)]>,
    pub request_body: Option<&'a [u8]>,
    pub duration_ms: u64,
}

pub(crate) fn header_value_ci<'a>(
    headers: &'a HashMap<String, String>,
    key: &str,
) -> Option<&'a str> {
    headers
        .get(key)
        .or_else(|| {
            headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v)
        })
        .map(String::as_str)
}

pub(crate) fn detect_binary(content_type: Option<&str>, body: &[u8]) -> bool {
    if let Some(ct) = content_type {
        let lower = ct.to_ascii_lowercase();
        let media = lower.split(';').next().unwrap_or("").trim();
        if media.starts_with("text/")
            || media.contains("json")
            || media.contains("xml")
            || media.contains("javascript")
            || media.contains("ecmascript")
            || media.contains("x-www-form-urlencoded")
            || media.contains("graphql")
        {
            return false;
        }
        if media.starts_with("image/")
            || media.starts_with("audio/")
            || media.starts_with("video/")
            || media.starts_with("font/")
            || matches!(
                media,
                "application/octet-stream"
                    | "application/pdf"
                    | "application/wasm"
                    | "application/zip"
                    | "application/gzip"
            )
        {
            return true;
        }
    }
    std::str::from_utf8(body).is_err()
}
