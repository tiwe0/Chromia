//! What the caller of a navigation is told when it failed.

use crate::host::{HostError, PageSnapshot};
use std::time::Duration;

pub(super) fn classify_nav_error(
    safe_url: &str,
    timeout: Option<Duration>,
    elapsed: Duration,
    err_msg: String,
) -> Result<PageSnapshot, HostError> {
    if let Some(limit) = timeout {
        if elapsed >= limit || is_budget_timeout_error(&err_msg) {
            return Err(HostError::Timeout(format_nav_timeout_message(
                safe_url,
                Some(limit),
                &err_msg,
            )));
        }
        return Err(HostError::Engine(err_msg));
    }
    if is_budget_timeout_error(&err_msg) {
        Err(HostError::Timeout(format_nav_timeout_message(
            safe_url, None, &err_msg,
        )))
    } else {
        Err(HostError::Engine(err_msg))
    }
}

/// Format a single-layer, non-nested navigation timeout message so `"timed out"`
/// never repeats (e.g. `navigation to <url> timed out after 15000ms: <reason>`).
fn format_nav_timeout_message(safe_url: &str, limit: Option<Duration>, err_msg: &str) -> String {
    let prefix = match limit {
        Some(d) => format!(
            "navigation to {safe_url} timed out after {}ms",
            d.as_millis()
        ),
        None => format!("navigation to {safe_url} timed out"),
    };
    match extract_timeout_detail(err_msg) {
        Some(detail) => format!("{prefix}: {detail}"),
        None => prefix,
    }
}

/// Strip redundant inner `"navigation timed out after <N>ms"` /
/// `"navigation budget exhausted (<N>ms)"` wrappers from an engine error message,
/// returning only the concise underlying reason when present.
fn extract_timeout_detail(err_msg: &str) -> Option<&str> {
    let trimmed = err_msg.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if lower.starts_with("navigation timed out after ") {
        let after = &trimmed["navigation timed out after ".len()..];
        after.find("ms").map(|idx| &after[idx + 2..]).unwrap_or("")
    } else if lower.starts_with("navigation budget exhausted") {
        let after = &trimmed["navigation budget exhausted".len()..];
        if let Some(s) = after.trim_start().strip_prefix('(') {
            s.find(')').map(|idx| &s[idx + 1..]).unwrap_or("")
        } else {
            after
        }
    } else if lower.contains("timed out") {
        return None;
    } else {
        return Some(trimmed);
    };

    let detail = rest.trim().trim_start_matches(':').trim();
    let detail = detail
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(detail)
        .trim();
    if detail.is_empty() || detail.to_ascii_lowercase().contains("timed out") {
        None
    } else {
        Some(detail)
    }
}

/// Returns `true` when an inner navigation error originated from an explicit
/// navigation budget timeout (even if Tokio's 1 ms timer wheel fired slightly
/// before `started_at.elapsed() >= limit`).
fn is_budget_timeout_error(err_msg: &str) -> bool {
    let lower = err_msg.to_ascii_lowercase();
    lower.contains("navigation timed out") || lower.contains("navigation budget exhausted")
}

#[cfg(test)]
#[path = "nav_error_tests.rs"]
mod tests;
