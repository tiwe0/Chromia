//! Cross-origin isolation — COOP / COEP response-header parsing.
//!
//! Fingerprinting scripts probe `self.crossOriginIsolated` and
//! `typeof SharedArrayBuffer`. The browser sets `crossOriginIsolated = true`
//! only when both Cross-Origin-Opener-Policy and Cross-Origin-Embedder-Policy
//! response headers are present with restrictive values:
//!   COOP: same-origin
//!   COEP: require-corp | credentialless
//!
//! See web.dev/articles/coop-coep.

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoopValue {
    UnsafeNone,
    SameOriginAllowPopups,
    SameOrigin,
    NoopenerAllowPopups,
    RestrictProperties,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoepValue {
    UnsafeNone,
    RequireCorp,
    Credentialless,
}

/// Parsed COOP+COEP for a document response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentPolicy {
    pub coop: CoopValue,
    pub coep: CoepValue,
}

impl Default for DocumentPolicy {
    fn default() -> Self {
        Self {
            coop: CoopValue::UnsafeNone,
            coep: CoepValue::UnsafeNone,
        }
    }
}

/// Case-insensitive lookup of a single header value in a HashMap.
fn lookup_header<'a>(headers: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    let lower = name.to_ascii_lowercase();
    headers
        .iter()
        .find(|(k, _)| k.to_ascii_lowercase() == lower)
        .map(|(_, v)| v.as_str())
}

/// Extract the bare value token from a header value, stripping any
/// `;directive=value` suffixes (e.g. `report-to=`) and surrounding quotes.
fn bare_value(raw: &str) -> &str {
    let head = raw.split(';').next().unwrap_or(raw).trim();
    head.trim_matches('"')
}

fn parse_coop(raw: &str) -> CoopValue {
    match bare_value(raw).to_ascii_lowercase().as_str() {
        "same-origin" => CoopValue::SameOrigin,
        "same-origin-allow-popups" => CoopValue::SameOriginAllowPopups,
        "noopener-allow-popups" => CoopValue::NoopenerAllowPopups,
        "restrict-properties" => CoopValue::RestrictProperties,
        _ => CoopValue::UnsafeNone,
    }
}

fn parse_coep(raw: &str) -> CoepValue {
    match bare_value(raw).to_ascii_lowercase().as_str() {
        "require-corp" => CoepValue::RequireCorp,
        "credentialless" => CoepValue::Credentialless,
        _ => CoepValue::UnsafeNone,
    }
}

/// Parse Cross-Origin-Opener-Policy and Cross-Origin-Embedder-Policy from a
/// response's headers. Missing headers default to `unsafe-none`.
pub fn parse_document_policy(headers: &HashMap<String, String>) -> DocumentPolicy {
    DocumentPolicy {
        coop: lookup_header(headers, "cross-origin-opener-policy")
            .map(parse_coop)
            .unwrap_or(CoopValue::UnsafeNone),
        coep: lookup_header(headers, "cross-origin-embedder-policy")
            .map(parse_coep)
            .unwrap_or(CoepValue::UnsafeNone),
    }
}

/// True iff the document satisfies cross-origin isolation requirements.
/// Per [web.dev/articles/coop-coep], COI requires:
///   COOP = same-origin
///   COEP = require-corp OR credentialless
pub fn is_cross_origin_isolated(policy: &DocumentPolicy) -> bool {
    matches!(policy.coop, CoopValue::SameOrigin)
        && matches!(
            policy.coep,
            CoepValue::RequireCorp | CoepValue::Credentialless
        )
}
