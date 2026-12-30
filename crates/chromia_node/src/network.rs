//! Wave A network interception, direct `APIRequestContext`, C1
//! `SubresourceCache`, `BandwidthMeter`, and cookie jar operations backing
//! [`crate::browser::NativeBrowser`].

use std::sync::Arc;

use chromia::host::{
    ApiRequestOptions, CaptureQuery, NetworkRulesConfig, WaitForResponseOptions,
    WaitForWsFrameOptions, WsCaptureQuery,
};
use chromia::net::cookies::PersistedCookie;
use chromia::profile_store::PersistedState;
use napi::Result;
use serde_json::Value;
use url::Url;

use crate::convert::{
    ApiRequestOpts, CapturedQueryOptions, CookieInput, DeleteCookiesFilter, WaitForResponseOpts,
    WaitForWsFrameOpts, WsCapturedQueryOptions, parse_header_mode, parse_network_rules,
    parse_safe_u64, parse_timeout_ms, parse_url_pattern, parse_ws_direction_filter, to_json_value,
};
use crate::errors::{host_err_to_napi, invalid_arg};
use crate::runtime::BrowserSession;

/// Atomically validate and replace network capture and policy rules.
pub(crate) fn set_network_rules(session: &BrowserSession, rules: Value) -> Result<()> {
    session.ensure_open()?;
    let cfg = parse_network_rules(rules)?;
    session
        .handle
        .set_network_rules(cfg)
        .map_err(host_err_to_napi)
}

/// Reset network capture and policy rules back to empty defaults.
pub(crate) fn clear_network_rules(session: &BrowserSession) -> Result<()> {
    session.ensure_open()?;
    session
        .handle
        .set_network_rules(NetworkRulesConfig::default())
        .map_err(host_err_to_napi)
}

/// Snapshot currently installed network capture and policy rules.
pub(crate) fn network_rules(session: &BrowserSession) -> Result<Value> {
    session.ensure_open()?;
    let cfg = session.handle.network_rules();
    to_json_value(&cfg)
}

/// Query (and optionally drain) captured HTTP exchanges from the bounded ring.
pub(crate) fn captured_responses(
    session: &BrowserSession,
    options: Option<CapturedQueryOptions>,
) -> Result<Value> {
    session.ensure_open()?;
    let opts = options.unwrap_or_default();
    let query = CaptureQuery {
        rule_id: opts.rule_id,
        since_seq: parse_safe_u64(opts.since_seq, "sinceSeq")?,
        tab_id: opts.tab_id,
        drain: opts.drain.unwrap_or(false),
        limit: opts.limit.map(|v| v as usize),
    };
    let items = session.handle.get_captured_responses(&query);
    to_json_value(&items)
}

/// Clear all retained captured HTTP exchanges (preserving monotonic sequence IDs).
pub(crate) fn clear_captured_responses(session: &BrowserSession) -> Result<()> {
    session.ensure_open()?;
    session.handle.network_interceptor().clear_captured();
    Ok(())
}

/// Race-freely await the next captured HTTP response matching `options`.
pub(crate) async fn wait_for_response(
    session: Arc<BrowserSession>,
    options: Option<WaitForResponseOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "waitForResponse")?;
    let status = match opts.status {
        None => None,
        Some(s) if (100..=599).contains(&s) => Some(s as u16),
        Some(s) => return Err(invalid_arg(format!("status {s} must be in 100..=599"))),
    };
    let url_pattern = match opts.url_pattern {
        Some(v) => Some(parse_url_pattern(v)?),
        None => None,
    };
    let host_opts = WaitForResponseOptions {
        rule_id: opts.rule_id,
        url_pattern,
        methods: opts.methods.unwrap_or_default(),
        status,
        tab_id: opts.tab_id,
        since_seq: parse_safe_u64(opts.since_seq, "sinceSeq")?,
        timeout_ms: opts.timeout_ms.map(u64::from),
    };
    let exchange = session
        .handle
        .wait_for_response(host_opts)
        .await
        .map_err(host_err_to_napi)?;
    to_json_value(&exchange)
}

/// Query (and optionally drain) captured WebSocket frames from the bounded ring.
pub(crate) fn captured_ws_frames(
    session: &BrowserSession,
    options: Option<WsCapturedQueryOptions>,
) -> Result<Value> {
    session.ensure_open()?;
    let opts = options.unwrap_or_default();
    let direction = match opts.direction.as_deref() {
        Some(d) => Some(parse_ws_direction_filter(d)?),
        None => None,
    };
    let query = WsCaptureQuery {
        rule_id: opts.rule_id,
        since_seq: parse_safe_u64(opts.since_seq, "sinceSeq")?,
        tab_id: opts.tab_id,
        ws_id: parse_safe_u64(opts.ws_id, "wsId")?,
        direction,
        drain: opts.drain.unwrap_or(false),
        limit: opts.limit.map(|v| v as usize),
    };
    let frames = session.handle.get_captured_ws_frames(&query);
    to_json_value(&frames)
}

/// Clear all retained captured WebSocket frames (preserving monotonic sequence IDs).
pub(crate) fn clear_captured_ws_frames(session: &BrowserSession) -> Result<()> {
    session.ensure_open()?;
    session
        .handle
        .network_interceptor()
        .clear_captured_ws_frames();
    Ok(())
}

/// Race-freely await the next captured WebSocket frame matching `options`.
pub(crate) async fn wait_for_ws_frame(
    session: Arc<BrowserSession>,
    options: Option<WaitForWsFrameOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "waitForWsFrame")?;
    let url_pattern = match opts.url_pattern {
        Some(v) => Some(parse_url_pattern(v)?),
        None => None,
    };
    let direction = match opts.direction.as_deref() {
        Some(d) => Some(parse_ws_direction_filter(d)?),
        None => None,
    };
    let payload_pattern = match opts.payload_pattern {
        Some(v) => Some(parse_url_pattern(v)?),
        None => None,
    };
    let host_opts = WaitForWsFrameOptions {
        rule_id: opts.rule_id,
        url_pattern,
        direction,
        payload_pattern,
        tab_id: opts.tab_id,
        since_seq: parse_safe_u64(opts.since_seq, "sinceSeq")?,
        timeout_ms: opts.timeout_ms.map(u64::from),
    };
    let frame = session
        .handle
        .wait_for_ws_frame(host_opts)
        .await
        .map_err(host_err_to_napi)?;
    to_json_value(&frame)
}

/// Execute a direct V8-free HTTP(S) request sharing this browser's TLS/H2 stack,
/// proxy, `CookieJar`, `BandwidthMeter`, and `NetworkInterceptor`.
pub(crate) async fn api_request(
    session: Arc<BrowserSession>,
    url: String,
    options: Option<ApiRequestOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "request")?;
    let mode = parse_header_mode(opts.header_mode.as_deref())?;
    let host_opts = ApiRequestOptions {
        method: opts.method.unwrap_or_else(|| "GET".to_string()),
        url,
        headers: opts.headers.unwrap_or_default(),
        body: opts.body,
        body_base64: opts.body_base64,
        header_mode: mode,
        referer: opts.referer,
        follow_redirects: opts.follow_redirects.unwrap_or(true),
        timeout_ms: opts.timeout_ms.map(u64::from),
    };
    let resp = session
        .handle
        .api_request(host_opts)
        .await
        .map_err(host_err_to_napi)?;
    to_json_value(&resp)
}

/// Snapshot cumulative bandwidth and request counters.
pub(crate) fn bandwidth_stats(session: &BrowserSession) -> Result<Value> {
    session.ensure_open()?;
    let snap = session.handle.bandwidth_stats();
    to_json_value(&snap)
}

/// Reset cumulative bandwidth and request counters to zero.
pub(crate) fn reset_bandwidth_stats(session: &BrowserSession) -> Result<()> {
    session.ensure_open()?;
    session.handle.bandwidth_meter().reset();
    Ok(())
}

/// Snapshot per-instance static subresource cache metrics, or `None` if disabled.
pub(crate) fn cache_stats(session: &BrowserSession) -> Result<Option<Value>> {
    session.ensure_open()?;
    match session.handle.subresource_cache_stats() {
        Some(stats) => Ok(Some(to_json_value(&stats)?)),
        None => Ok(None),
    }
}

/// Purge all cached static subresources for this browser instance.
pub(crate) fn clear_cache(session: &BrowserSession) -> Result<()> {
    session.ensure_open()?;
    session.handle.clear_subresource_cache();
    Ok(())
}

/// List non-expired cookies in this browser's `CookieJar`, optionally filtered
/// by URL (`http://`/`https://`) matching host, path, and `secure` flag.
pub(crate) async fn list_cookies(
    session: Arc<BrowserSession>,
    url: Option<String>,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed_filter = match url {
        Some(raw) => {
            let parsed = Url::parse(raw.trim())
                .map_err(|e| invalid_arg(format!("invalid cookie filter url: {e}")))?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(invalid_arg(
                    "cookie filter url must use http:// or https://",
                ));
            }
            Some(parsed)
        }
        None => None,
    };

    let state = session
        .handle
        .export_state()
        .await
        .map_err(host_err_to_napi)?;
    let cookies: Vec<PersistedCookie> = match parsed_filter {
        Some(u) => {
            let host = u.host_str().unwrap_or("").to_ascii_lowercase();
            let path = u.path();
            let is_https = u.scheme() == "https";
            state
                .cookies
                .into_iter()
                .filter(|c| cookie_matches_url(c, &host, path, is_https))
                .collect()
        }
        None => state.cookies,
    };
    to_json_value(&cookies)
}

/// Insert or update a single cookie in this browser's `CookieJar` and sync
/// non-HttpOnly cookies into all open tabs' `document.cookie` mirrors.
pub(crate) async fn set_cookie(session: Arc<BrowserSession>, input: CookieInput) -> Result<()> {
    session.ensure_open()?;
    let name = input.name.trim();
    if name.is_empty() {
        return Err(invalid_arg("cookie name cannot be empty"));
    }
    let parsed_url = match input.url.as_deref() {
        Some(raw) => {
            let u = Url::parse(raw.trim())
                .map_err(|e| invalid_arg(format!("invalid cookie url: {e}")))?;
            if !matches!(u.scheme(), "http" | "https") {
                return Err(invalid_arg("cookie url must use http:// or https://"));
            }
            Some(u)
        }
        None => None,
    };

    let domain = match input.domain.as_deref() {
        Some(d) => {
            let clean = d.trim().trim_start_matches('.').to_ascii_lowercase();
            if clean.is_empty() {
                return Err(invalid_arg("cookie domain cannot be empty"));
            }
            clean
        }
        None => parsed_url
            .as_ref()
            .and_then(|u| u.host_str())
            .map(str::to_ascii_lowercase)
            .ok_or_else(|| invalid_arg("cookie requires either domain or url"))?,
    };

    let path = input
        .path
        .filter(|p| !p.is_empty())
        .or_else(|| parsed_url.as_ref().map(|u| rfc6265_default_path(u.path())))
        .unwrap_or_else(|| "/".to_string());

    let expires = parse_safe_u64(input.expires, "expires")?;
    let host_only = input
        .host_only
        .unwrap_or_else(|| input.domain.is_none() && parsed_url.is_some());
    let secure = input
        .secure
        .unwrap_or_else(|| parsed_url.as_ref().is_some_and(|u| u.scheme() == "https"));

    let pc = PersistedCookie {
        name: name.to_string(),
        value: input.value,
        domain,
        path,
        expires,
        secure,
        http_only: input.http_only.unwrap_or(false),
        same_site: input.same_site,
        host_only,
    };

    let state = PersistedState {
        cookies: vec![pc],
        ..Default::default()
    };
    session
        .handle
        .import_state(state)
        .await
        .map_err(host_err_to_napi)
}

/// Delete cookies matching optional `{ name, domain, path }` criteria (or ALL
/// cookies when omitted), syncing the removal to open tabs and returning the
/// count of deleted cookies.
pub(crate) async fn delete_cookies(
    session: Arc<BrowserSession>,
    filter: Option<DeleteCookiesFilter>,
) -> Result<u32> {
    session.ensure_open()?;
    let filter = filter.unwrap_or_default();
    let want_domain = parse_filter_domain(filter.domain.as_deref())?;

    let current = session
        .handle
        .export_state()
        .await
        .map_err(host_err_to_napi)?;
    let mut tombstones = Vec::new();
    for mut c in current.cookies {
        if cookie_matches_delete_filter(
            &c,
            filter.name.as_deref(),
            want_domain.as_deref(),
            filter.path.as_deref(),
        ) {
            // RFC 6265 deletion via expired tombstone (handled by CookieJar::import_cookies).
            c.value.clear();
            c.expires = Some(1);
            tombstones.push(c);
        }
    }

    let removed = tombstones.len() as u32;
    if !tombstones.is_empty() {
        let patch = PersistedState {
            cookies: tombstones,
            ..Default::default()
        };
        session
            .handle
            .import_state(patch)
            .await
            .map_err(host_err_to_napi)?;
    }
    Ok(removed)
}

/// Compute the RFC 6265 §5.1.4 default-path from a request URI path.
fn rfc6265_default_path(uri_path: &str) -> String {
    if uri_path.is_empty() || !uri_path.starts_with('/') {
        return "/".to_string();
    }
    match uri_path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(idx) => uri_path[..idx].to_string(),
    }
}

/// Validate and normalize an optional `deleteCookies({ domain })` filter.
fn parse_filter_domain(raw: Option<&str>) -> Result<Option<String>> {
    let Some(d) = raw else {
        return Ok(None);
    };
    let clean = d.trim().trim_start_matches('.').to_ascii_lowercase();
    if clean.is_empty() {
        return Err(invalid_arg("cookie filter domain cannot be empty"));
    }
    Ok(Some(clean))
}

/// Determine whether a stored cookie matches optional `deleteCookies` filters.
///
/// A parent `host_only` cookie (e.g. `example.com` with `host_only: true`) is
/// NEVER deleted by a subdomain filter (e.g. `sub.example.com`).
fn cookie_matches_delete_filter(
    cookie: &PersistedCookie,
    name: Option<&str>,
    domain: Option<&str>,
    path: Option<&str>,
) -> bool {
    let name_ok = name.is_none_or(|n| cookie.name == n);
    let domain_ok = domain.is_none_or(|d| {
        domain_suffix_matches(&cookie.domain, d)
            || (!cookie.host_only && domain_suffix_matches(d, &cookie.domain))
    });
    let path_ok = path.is_none_or(|p| cookie.path == p);
    name_ok && domain_ok && path_ok
}

fn domain_suffix_matches(host: &str, domain: &str) -> bool {
    let h = host.trim_start_matches('.').to_ascii_lowercase();
    let d = domain.trim_start_matches('.').to_ascii_lowercase();
    h == d || (h.len() > d.len() && h.ends_with(&d) && h.as_bytes()[h.len() - d.len() - 1] == b'.')
}

fn cookie_matches_url(c: &PersistedCookie, host: &str, path: &str, is_https: bool) -> bool {
    if c.secure && !is_https {
        return false;
    }
    let domain_ok = if c.host_only {
        host.eq_ignore_ascii_case(&c.domain)
    } else {
        domain_suffix_matches(host, &c.domain)
    };
    if !domain_ok {
        return false;
    }
    let cpath = if c.path.is_empty() { "/" } else { &c.path };
    path == cpath
        || (path.starts_with(cpath)
            && (cpath.ends_with('/') || path.as_bytes().get(cpath.len()) == Some(&b'/')))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_cookie(name: &str, domain: &str, host_only: bool) -> PersistedCookie {
        PersistedCookie {
            name: name.to_string(),
            value: "v".to_string(),
            domain: domain.to_string(),
            path: "/".to_string(),
            expires: None,
            secure: false,
            http_only: false,
            same_site: None,
            host_only,
        }
    }

    #[test]
    fn rfc6265_default_path_strips_leaf_segment() {
        assert_eq!(rfc6265_default_path(""), "/");
        assert_eq!(rfc6265_default_path("/"), "/");
        assert_eq!(rfc6265_default_path("/login"), "/");
        assert_eq!(rfc6265_default_path("/auth/login"), "/auth");
        assert_eq!(rfc6265_default_path("/auth/v1/login"), "/auth/v1");
        assert_eq!(rfc6265_default_path("/auth/"), "/auth");
    }

    #[test]
    fn delete_filter_preserves_parent_host_only_cookie_on_subdomain_filter() {
        let host_only_parent = mk_cookie("sid", "example.com", true);
        let domain_parent = mk_cookie("shared", "example.com", false);
        let sub_cookie = mk_cookie("sub", "sub.example.com", true);

        assert!(!cookie_matches_delete_filter(
            &host_only_parent,
            None,
            Some("sub.example.com"),
            None,
        ));
        assert!(cookie_matches_delete_filter(
            &domain_parent,
            None,
            Some("sub.example.com"),
            None,
        ));
        assert!(cookie_matches_delete_filter(
            &sub_cookie,
            None,
            Some("sub.example.com"),
            None,
        ));
        assert!(cookie_matches_delete_filter(
            &host_only_parent,
            None,
            Some("example.com"),
            None,
        ));
    }

    #[test]
    fn parse_filter_domain_rejects_blank_or_dot_only() {
        assert_eq!(parse_filter_domain(None).unwrap(), None);
        assert_eq!(
            parse_filter_domain(Some(".Example.COM"))
                .unwrap()
                .as_deref(),
            Some("example.com")
        );
        assert!(parse_filter_domain(Some("")).is_err());
        assert!(parse_filter_domain(Some("   ")).is_err());
        assert!(parse_filter_domain(Some("...")).is_err());
    }
}
