//! Internal policy, bandwidth-meter, capture, and multi-method transport hooks
//! backing [`super::HttpClient`], [`super::api_request`], and `fetch_ext`.
//!
//! Kept compact in a dedicated submodule so `net/mod.rs` remains net Δ ≤ 0
//! and sensitive request headers/bodies are NEVER logged.

use super::capture::ExchangeInput;
use super::download::is_download_response;
use super::error::NetError;
use super::lock::lock;
use super::policy::{MockPayload, PolicyDecision, ResourceType, infer_resource_type};
use super::subresource_cache::{
    CachedSubresource, MAX_SUBRESOURCE_CACHE_ENTRY_BYTES, is_cacheable_resource_type,
};
use super::{
    HttpClient, Method, Response, TimingStats, effective_port, h1_client, h2_client, h2_retry,
    has_header, headers, host_header_value, insert_before_priority, is_plain_http, merge_headers,
    request_path, resolve_redirect, tls,
};
use std::collections::HashMap;
use std::time::Instant;
use url::Url;

/// Insert a response header into `resp_headers`, combining repeated `vary` and
/// `cache-control` headers with `", "` per RFC 9110 §5.3 so cacheability checks
/// never miss a `Vary: Cookie` or `Cache-Control: no-store` header.
pub(crate) fn insert_response_header(
    resp_headers: &mut HashMap<String, String>,
    name: &str,
    value: &str,
) {
    if name.eq_ignore_ascii_case("vary") || name.eq_ignore_ascii_case("cache-control") {
        let key = name.to_ascii_lowercase();
        resp_headers
            .entry(key)
            .and_modify(|existing| {
                existing.push_str(", ");
                existing.push_str(value);
            })
            .or_insert_with(|| value.to_string());
    } else {
        resp_headers.insert(name.to_string(), value.to_string());
    }
}

/// Optional per-request metadata supplied by `fetch_ext` or `api_request` so
/// interception never double-counts or loses `ResourceType` / `tab_id`.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct HookMeta<'a> {
    pub(crate) resource_type: Option<ResourceType>,
    pub(crate) tab_id: Option<&'a str>,
    pub(crate) skip_policy: bool,
    pub(crate) skip_capture: bool,
    pub(crate) skip_download_capture: bool,
}

/// Infer a [`ResourceType`] from `sec-fetch-dest`, `accept`, and finally URL
/// extension fallback (for raw callers without fetch metadata).
pub(crate) fn infer_type_from_headers(url: &str, headers: &[(String, String)]) -> ResourceType {
    if let Some((_, v)) = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("sec-fetch-dest"))
        && let Some(rt) = ResourceType::from_hint(v)
    {
        return rt;
    }
    if let Some((_, accept)) = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("accept"))
    {
        let lower = accept.to_ascii_lowercase();
        if lower.contains("text/html") {
            return ResourceType::Document;
        } else if lower.starts_with("text/css") {
            return ResourceType::Stylesheet;
        } else if lower.starts_with("image/") {
            return ResourceType::Image;
        }
    }
    infer_resource_type(url, None)
}

/// Evaluate policy and return `Some(Result<Response, NetError>)` when blocked
/// or mocked (`None` means proceed over live transport).
pub(crate) fn apply_policy_or_mock(
    client: &HttpClient,
    meta: HookMeta<'_>,
    method: &str,
    url: &str,
    hdrs: &[(String, String)],
    body: Option<&[u8]>,
) -> Option<Result<Response, NetError>> {
    if meta.skip_policy {
        return None;
    }
    let res_type = meta
        .resource_type
        .unwrap_or_else(|| infer_type_from_headers(url, hdrs));
    match check_policy(client, method, url, res_type) {
        PolicyDecision::Block => Some(Err(NetError::Blocked(url.to_string()))),
        PolicyDecision::Mock(payload) => {
            let resp = response_from_mock(url, payload);
            if !meta.skip_capture {
                record_mock_capture(client, meta.tab_id, method, url, Some(hdrs), body, &resp);
            }
            maybe_record_navigation_download(client, meta, res_type, &resp);
            Some(Ok(resp))
        }
        PolicyDecision::Allow => None,
    }
}

/// Evaluate policy and update `client.meter()` for `Block` / `Mock` decisions.
pub(crate) fn check_policy(
    client: &HttpClient,
    method: &str,
    url: &str,
    resource_type: ResourceType,
) -> PolicyDecision {
    let Some(interceptor) = client.interceptor() else {
        return PolicyDecision::Allow;
    };
    let decision = interceptor.decide_policy(method, url, resource_type);
    match &decision {
        PolicyDecision::Block => client.meter().record_blocked(),
        PolicyDecision::Mock(_) => client.meter().record_mocked(),
        PolicyDecision::Allow => {}
    }
    decision
}

/// Convert a synthetic [`MockPayload`] into an engine [`Response`].
pub(crate) fn response_from_mock(url: &str, mock: MockPayload) -> Response {
    let status_text = http::StatusCode::from_u16(mock.status)
        .ok()
        .and_then(|c| c.canonical_reason())
        .unwrap_or("")
        .to_string();
    Response {
        status: mock.status,
        status_text,
        headers: mock.headers,
        set_cookies: Vec::new(),
        body: mock.body,
        url: url.to_string(),
        accept_ch_upgrade: false,
        timings: TimingStats::default(),
    }
}

/// Convert a [`CachedSubresource`] hit into an engine [`Response`].
pub(crate) fn response_from_cached(url: &str, cached: CachedSubresource) -> Response {
    let status_text = http::StatusCode::from_u16(cached.status)
        .ok()
        .and_then(|c| c.canonical_reason())
        .unwrap_or("OK")
        .to_string();
    Response {
        status: cached.status,
        status_text,
        headers: cached.headers,
        set_cookies: Vec::new(),
        body: cached.body.to_vec(),
        url: url.to_string(),
        accept_ch_upgrade: false,
        timings: TimingStats::default(),
    }
}

/// Probe `client`'s per-instance [`super::SubresourceCache`] for a `GET` hit.
/// On hit: increments `BandwidthMeter::record_cache_hit()` (0 wire bytes) and
/// still records `CaptureRule` exchanges (`duration_ms: 0`).
pub(crate) fn try_subresource_cache_hit(
    client: &HttpClient,
    meta: HookMeta<'_>,
    method: &str,
    url: &str,
    hdrs: &[(String, String)],
) -> Option<CachedSubresource> {
    if !method.eq_ignore_ascii_case("GET") {
        return None;
    }
    let cache = client.subresource_cache()?;
    let res_type = meta
        .resource_type
        .unwrap_or_else(|| infer_type_from_headers(url, hdrs));
    let cached = cache.get(url, res_type, hdrs)?;
    client.meter().record_cache_hit();
    if !meta.skip_capture
        && let Some(ic) = client.interceptor()
        && ic.has_capture_interest()
    {
        ic.record_exchange(ExchangeInput {
            tab_id: meta.tab_id,
            method,
            url,
            status: cached.status,
            response_headers: &cached.headers,
            response_body: &cached.body,
            request_headers: Some(hdrs),
            request_body: None,
            duration_ms: 0,
        });
    }
    Some(cached)
}

/// Populate `client`'s per-instance [`super::SubresourceCache`] from a live
/// `200 OK` subresource response when all cacheability rules hold (never
/// caching responses with `Set-Cookie` headers).
pub(crate) fn maybe_cache_subresource_response(
    client: &HttpClient,
    res_type: ResourceType,
    method: &str,
    url: &str,
    req_headers: &[(String, String)],
    resp: &Response,
) {
    let Some(cache) = client.subresource_cache() else {
        return;
    };
    if !resp.set_cookies.is_empty()
        || !is_cacheable_resource_type(res_type)
        || !method.eq_ignore_ascii_case("GET")
        || resp.status != 200
        || resp.body.is_empty()
        || resp.body.len() > MAX_SUBRESOURCE_CACHE_ENTRY_BYTES
    {
        return;
    }
    let _ = cache.maybe_insert(
        method,
        url,
        res_type,
        req_headers,
        resp.status,
        &resp.headers,
        bytes::Bytes::copy_from_slice(&resp.body),
    );
}

/// Record a mocked response into `client`'s capture ring (if matching).
pub(crate) fn record_mock_capture(
    client: &HttpClient,
    tab_id: Option<&str>,
    method: &str,
    url: &str,
    req_headers: Option<&[(String, String)]>,
    req_body: Option<&[u8]>,
    resp: &Response,
) {
    if let Some(ic) = client.interceptor()
        && ic.has_capture_interest()
    {
        ic.record_exchange(ExchangeInput {
            tab_id,
            method,
            url,
            status: resp.status,
            response_headers: &resp.headers,
            response_body: &resp.body,
            request_headers: req_headers,
            request_body: req_body,
            duration_ms: 0,
        });
    }
}

/// Count a live network exchange, as far as it has come, in `client`'s meter.
pub(crate) fn count_exchange(
    client: &HttpClient,
    method: &str,
    url: &str,
    req_headers: &[(String, String)],
    req_body: Option<&[u8]>,
    resp: &Response,
) {
    let tx_hdr: usize = req_headers.iter().map(|(k, v)| k.len() + v.len() + 4).sum();
    let rx_hdr: usize = resp
        .headers
        .iter()
        .map(|(k, v)| k.len() + v.len() + 4)
        .sum();
    let rx_ck: usize = resp.set_cookies.iter().map(|c| c.len() + 14).sum();
    let meter = client.meter();
    meter.record_request();
    meter.record_tx(
        (method.len() + url.len() + 16 + tx_hdr + req_body.map_or(0, <[u8]>::len)) as u64,
    );
    meter.record_rx((32 + rx_hdr + rx_ck + resp.body.len()) as u64);
}

/// Record bandwidth metrics and capture-ring exchange (if matching) for a
/// completed live network exchange.
pub(crate) fn record_network_completion(
    client: &HttpClient,
    meta: HookMeta<'_>,
    method: &str,
    url: &str,
    req_headers: &[(String, String)],
    req_body: Option<&[u8]>,
    resp: &Response,
    duration_ms: u64,
) {
    count_exchange(client, method, url, req_headers, req_body, resp);
    if !meta.skip_capture
        && let Some(interceptor) = client.interceptor()
        && interceptor.has_capture_interest()
    {
        interceptor.record_exchange(ExchangeInput {
            tab_id: meta.tab_id,
            method,
            url,
            status: resp.status,
            response_headers: &resp.headers,
            response_body: &resp.body,
            request_headers: Some(req_headers),
            request_body: req_body,
            duration_ms,
        });
    }
    let res_type = meta
        .resource_type
        .unwrap_or_else(|| infer_type_from_headers(url, req_headers));
    maybe_record_navigation_download(client, meta, res_type, resp);
}

/// Record a top-level document navigation response into `client`'s attached
/// [`super::DownloadInterceptor`] when its headers indicate a file download
/// (`Content-Disposition: attachment` or binary downloadable MIME type).
pub(crate) fn maybe_record_navigation_download(
    client: &HttpClient,
    meta: HookMeta<'_>,
    res_type: ResourceType,
    resp: &Response,
) {
    if meta.skip_download_capture || res_type != ResourceType::Document {
        return;
    }
    let Some(downloads) = client.download_interceptor() else {
        return;
    };
    if !is_download_response(resp.status, &resp.headers) {
        return;
    }
    let tab_id = meta.tab_id.or_else(|| client.tab_id()).unwrap_or("tab-1");
    downloads.record_http_response(
        tab_id,
        &resp.url,
        resp.status,
        &resp.headers,
        &resp.body,
        None,
    );
}

/// Follow an HTTP(S) `<a download>` request using `client`'s cookie jar, proxy,
/// meter, and policy rules while suppressing automatic navigation download
/// capture so the caller records the final response once with the anchor's
/// `download` attribute override.
pub(crate) async fn get_follow_for_download(
    client: &HttpClient,
    url: &str,
    referer: Option<&str>,
    tab_id: Option<&str>,
    max_redirects: u8,
) -> Result<Response, NetError> {
    let mut extra_headers = Vec::new();
    if let Some(r) = referer.filter(|s| !s.is_empty()) {
        extra_headers.push(("referer".to_string(), r.to_string()));
    }
    let meta = HookMeta {
        resource_type: Some(ResourceType::Document),
        tab_id,
        skip_policy: false,
        skip_capture: false,
        skip_download_capture: true,
    };
    let initial = Url::parse(url)?;
    if !matches!(initial.scheme(), "http" | "https") {
        return Err(NetError::Http(format!(
            "download URL has unsupported scheme '{}'",
            initial.scheme()
        )));
    }
    let mut current_url = url.to_string();
    for _ in 0..max_redirects {
        let resp = get_with_headers_meta(client, &current_url, &extra_headers, meta).await?;
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308)
            && let Some(loc) = super::capture_types::header_value_ci(&resp.headers, "location")
        {
            let next_url = resolve_redirect(&current_url, loc)?;
            let parsed = Url::parse(&next_url)?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(NetError::Http(format!(
                    "download redirect to unsupported scheme '{}'",
                    parsed.scheme()
                )));
            }
            if parsed.scheme() == "http" {
                extra_headers.retain(|(k, v)| {
                    !(k.eq_ignore_ascii_case("referer") && v.starts_with("https://"))
                });
            }
            current_url = next_url;
            continue;
        }
        return Ok(resp);
    }
    get_with_headers_meta(client, &current_url, &extra_headers, meta).await
}

/// Direct HTTP/1.1 POST preserving caller-provided headers plus CookieJar.
pub(crate) async fn post_bytes_with_exact_headers_direct(
    client: &HttpClient,
    url: &str,
    body: &[u8],
    headers: &[(String, String)],
) -> Result<Response, NetError> {
    let parsed = Url::parse(url)?;
    let host = parsed
        .host_str()
        .ok_or_else(|| NetError::Http(format!("no host in URL: {url}")))?;
    let plain_http = is_plain_http(&parsed);
    let port = effective_port(&parsed);
    let host_hdr = host_header_value(&parsed, host);
    let path = request_path(&parsed);

    let mut hdrs: Vec<(String, String)> = headers
        .iter()
        .filter(|(k, _)| {
            let lower = k.to_ascii_lowercase();
            !lower.starts_with(':') && lower != "host" && lower != "connection"
        })
        .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
        .collect();

    if let Some(early) =
        apply_policy_or_mock(client, HookMeta::default(), "POST", url, &hdrs, Some(body))
    {
        return early;
    }

    let cookies = lock(&client.cookies).cookies_for(&parsed);
    if let Some(cookies) = cookies
        && !has_header(&hdrs, "cookie")
    {
        hdrs.push(("cookie".to_string(), cookies));
    }

    let started = Instant::now();
    let mut tcp_stream = client.connect_tcp(host, port).await?;
    let raw = if plain_http {
        h1_client::send_post(&mut tcp_stream, &host_hdr, &path, &hdrs, body).await?
    } else {
        let connector = tls::chrome_connector(&client.profile)?;
        let mut tls_stream =
            tls::connect_tls(&connector, &client.profile, host, tcp_stream).await?;
        h1_client::send_post(&mut tls_stream, &host_hdr, &path, &hdrs, body).await?
    };
    let resp = client.build_response_from_raw(raw, url).await?;
    record_network_completion(
        client,
        HookMeta::default(),
        "POST",
        url,
        &hdrs,
        Some(body),
        &resp,
        started.elapsed().as_millis() as u64,
    );
    Ok(resp)
}

/// Execute a single arbitrary-method HTTP/2 or HTTP/1.1 request over `client`'s
/// existing BoringSSL/H2 pool, proxy, and cookie jar.
pub(crate) async fn send_method_over_transport(
    client: &HttpClient,
    method: &str,
    parsed: &Url,
    hdrs: &[(String, String)],
    body: Option<&[u8]>,
) -> Result<Response, NetError> {
    let url = parsed.as_str();
    let host = parsed
        .host_str()
        .ok_or_else(|| NetError::Http(format!("no host in URL: {url}")))?;
    let plain_http = is_plain_http(parsed);
    let port = effective_port(parsed);
    let host_hdr = host_header_value(parsed, host);
    let path = request_path(parsed);
    let http_method = http::Method::from_bytes(method.as_bytes())
        .map_err(|e| NetError::Request(format!("invalid HTTP method '{method}': {e}")))?;

    let response = if plain_http {
        let mut tcp_stream = client.connect_tcp(host, port).await?;
        let raw =
            h1_client::send_method(&mut tcp_stream, method, &host_hdr, &path, hdrs, body).await?;
        client.build_response_from_raw(raw, url).await?
    } else {
        if let Some((parts, resp_body)) = h2_retry::send_h2_with_pool_retry(
            &client.pool,
            host,
            port,
            url,
            body.is_some(),
            || client.get_sender(host, port),
            |mut sender| {
                let m = http_method.clone();
                async move { h2_client::send_method(&mut sender, m, url, host, hdrs, body).await }
            },
        )
        .await?
        {
            client.build_response(parts, resp_body, url).await?
        } else {
            let tcp_stream = client.connect_tcp(host, port).await?;
            let mut tls_stream =
                tls::connect_tls(&client.tls_connector, &client.profile, host, tcp_stream).await?;
            let raw = h1_client::send_method(&mut tls_stream, method, &host_hdr, &path, hdrs, body)
                .await?;
            client.build_response_from_raw(raw, url).await?
        }
    };

    client.learn_alt_svc(url, &response.headers).await;
    let mut final_response = response;
    final_response.accept_ch_upgrade = client.learn_accept_ch(host, &final_response.headers).await;
    client
        .store_set_cookies(parsed, &final_response.set_cookies)
        .await;
    Ok(final_response)
}

/// Execute a request through policy evaluation, subresource cache lookup,
/// cookie jar injection, H2/H1 transport, `BandwidthMeter`, `NetworkInterceptor`
/// capture, and subresource cache population.
pub(crate) async fn dispatch_with_hooks(
    client: &HttpClient,
    method: &str,
    url: &str,
    hdrs: Vec<(String, String)>,
    body: Option<&[u8]>,
    meta: HookMeta<'_>,
) -> Result<Response, NetError> {
    if let Some(early) = apply_policy_or_mock(client, meta, method, url, &hdrs, body) {
        return early;
    }
    if let Some(cached) = try_subresource_cache_hit(client, meta, method, url, &hdrs) {
        return Ok(response_from_cached(url, cached));
    }
    dispatch_network_with_hooks(client, method, url, hdrs, body, meta, false).await
}

/// Execute the live network portion of a request (after policy and cache-read
/// checks have already run), recording bandwidth/capture and populating the
/// subresource cache when eligible.
pub(crate) async fn dispatch_network_with_hooks(
    client: &HttpClient,
    method: &str,
    url: &str,
    mut hdrs: Vec<(String, String)>,
    body: Option<&[u8]>,
    meta: HookMeta<'_>,
    defer_critical_ch: bool,
) -> Result<Response, NetError> {
    let res_type = meta
        .resource_type
        .unwrap_or_else(|| infer_type_from_headers(url, &hdrs));
    let parsed = Url::parse(url)?;
    if !has_header(&hdrs, "cookie") {
        let cookies = lock(&client.cookies).cookies_for(&parsed);
        if let Some(cookies) = cookies {
            insert_before_priority(&mut hdrs, "cookie".to_string(), cookies);
        }
    }
    if let Some(b) = body {
        maybe_dump_post_debug(url, b, &hdrs);
    }

    let started = Instant::now();
    let response = send_method_over_transport(client, method, &parsed, &hdrs, body).await?;
    let will_retry_ch = defer_critical_ch && HttpClient::needs_critical_ch_retry(&response.headers);
    record_network_completion(
        client,
        HookMeta {
            skip_download_capture: meta.skip_download_capture || will_retry_ch,
            ..meta
        },
        method,
        url,
        &hdrs,
        body,
        &response,
        started.elapsed().as_millis() as u64,
    );
    if !will_retry_ch {
        maybe_cache_subresource_response(client, res_type, method, url, &hdrs, &response);
    }
    Ok(response)
}

/// Execute `HttpClient::get_with_headers_meta` with strict precedence:
/// 1. `NetworkPolicy` (block/mock always wins over cache)
/// 2. `SubresourceCache::get` (0 wire I/O, records cache hit + capture rule)
/// 3. Live H3/H2/H1 transport + `SubresourceCache::maybe_insert` on `200 OK`.
pub(crate) async fn get_with_headers_meta(
    client: &HttpClient,
    url: &str,
    extra_headers: &[(String, String)],
    meta: HookMeta<'_>,
) -> Result<Response, NetError> {
    let parsed = Url::parse(url)?;
    let host = parsed
        .host_str()
        .ok_or_else(|| NetError::Http(format!("no host in URL: {url}")))?;
    let accept_ch_upgraded = client.has_accept_ch(host).await;
    let mut hdrs = headers::nav_headers_for_url(&client.profile, url, accept_ch_upgraded);
    merge_headers(&mut hdrs, extra_headers);

    if let Some(early) = apply_policy_or_mock(client, meta, "GET", url, &hdrs, None) {
        return early;
    }
    if let Some(cached) = try_subresource_cache_hit(client, meta, "GET", url, &hdrs) {
        return Ok(response_from_cached(url, cached));
    }

    let res_type = meta
        .resource_type
        .unwrap_or_else(|| infer_type_from_headers(url, &hdrs));
    let h3_started = Instant::now();
    if let Ok(resp) = client.try_h3_request(url, Method::Get, extra_headers).await {
        record_network_completion(
            client,
            meta,
            "GET",
            url,
            &hdrs,
            None,
            &resp,
            h3_started.elapsed().as_millis() as u64,
        );
        maybe_cache_subresource_response(client, res_type, "GET", url, &hdrs, &resp);
        return Ok(resp);
    }

    let response = dispatch_network_with_hooks(
        client,
        "GET",
        url,
        hdrs,
        None,
        HookMeta {
            skip_policy: true,
            ..meta
        },
        !accept_ch_upgraded,
    )
    .await?;

    if !accept_ch_upgraded && HttpClient::needs_critical_ch_retry(&response.headers) {
        return Box::pin(get_with_headers_meta(client, url, extra_headers, meta)).await;
    }
    Ok(response)
}

/// Optional env-gated debug POST body dump (`CHROMIA_DUMP_POST_DIR`).
pub(crate) fn maybe_dump_post_debug(url: &str, body: &[u8], hdrs: &[(String, String)]) {
    let Ok(dir) = std::env::var("CHROMIA_DUMP_POST_DIR") else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    let cp = format!("{dir}/.counter");
    let n = std::fs::read_to_string(&cp)
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0)
        + 1;
    let _ = std::fs::write(&cp, n.to_string());
    let stem = format!("{dir}/{n:03}");
    let _ = std::fs::write(format!("{stem}.body"), body);
    let map: HashMap<&str, &str> = hdrs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    if let Ok(m) = serde_json::to_string_pretty(
        &serde_json::json!({"url": url, "body_len": body.len(), "headers": map}),
    ) {
        let _ = std::fs::write(format!("{stem}.meta.json"), m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{MockResponseRule, NetworkPolicy, NetworkRulesConfig, UrlPattern};
    use crate::stealth::presets;

    #[tokio::test]
    async fn download_redirect_handles_mixed_case_location_and_rejects_non_http_schemes() {
        let interceptor = std::sync::Arc::new(crate::net::NetworkInterceptor::new());
        let mut ok_headers = HashMap::new();
        ok_headers.insert(
            "Location".to_string(),
            "https://dl.test/final.bin".to_string(),
        );
        let mut bad_headers = HashMap::new();
        bad_headers.insert("Location".to_string(), "file:///etc/passwd".to_string());
        interceptor
            .set_rules(NetworkRulesConfig {
                capture_rules: Vec::new(),
                ws_capture_rules: Vec::new(),
                policy: NetworkPolicy {
                    mock_responses: vec![
                        MockResponseRule {
                            id: "redir-ok".to_string(),
                            url_pattern: UrlPattern::Substring("/redir-ok".to_string()),
                            methods: vec!["GET".to_string()],
                            status: 302,
                            content_type: None,
                            headers: ok_headers,
                            body: None,
                            body_base64: None,
                        },
                        MockResponseRule {
                            id: "final-bin".to_string(),
                            url_pattern: UrlPattern::Substring("/final.bin".to_string()),
                            methods: vec!["GET".to_string()],
                            status: 200,
                            content_type: Some("application/octet-stream".to_string()),
                            headers: HashMap::new(),
                            body: Some("OK-BIN".to_string()),
                            body_base64: None,
                        },
                        MockResponseRule {
                            id: "redir-bad".to_string(),
                            url_pattern: UrlPattern::Substring("/redir-bad".to_string()),
                            methods: vec!["GET".to_string()],
                            status: 302,
                            content_type: None,
                            headers: bad_headers,
                            body: None,
                            body_base64: None,
                        },
                    ],
                    ..Default::default()
                },
            })
            .expect("rules");
        let client = HttpClient::new_isolated(&presets::chrome_160_windows(), None)
            .expect("client")
            .with_interceptor(interceptor);

        let ok = get_follow_for_download(&client, "https://dl.test/redir-ok", None, None, 5)
            .await
            .expect("mixed-case Location redirect succeeds");
        assert_eq!(ok.status, 200);
        assert_eq!(ok.body, b"OK-BIN");

        let bad = get_follow_for_download(&client, "https://dl.test/redir-bad", None, None, 5)
            .await
            .err()
            .expect("file:// redirect must be rejected");
        assert!(bad.to_string().contains("unsupported scheme"));

        let bad_init = get_follow_for_download(&client, "file:///etc/passwd", None, None, 5)
            .await
            .err()
            .expect("initial file:// URL must be rejected");
        assert!(bad_init.to_string().contains("unsupported scheme"));
    }
}
