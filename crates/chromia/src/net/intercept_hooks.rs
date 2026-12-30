//! Internal policy, bandwidth-meter, capture, and multi-method transport hooks
//! backing [`super::HttpClient`], [`super::api_request`], and `fetch_ext`.
//!
//! Kept compact in a dedicated submodule so `net/mod.rs` remains net Δ ≤ 0
//! and sensitive request headers/bodies are NEVER logged.

use super::capture::ExchangeInput;
use super::error::NetError;
use super::policy::{MockPayload, PolicyDecision, ResourceType, infer_resource_type};
use super::{
    HttpClient, Response, TimingStats, effective_port, h1_client, h2_client, h2_retry, has_header,
    host_header_value, insert_before_priority, is_plain_http, request_path, tls,
};
use std::collections::HashMap;
use std::time::Instant;
use url::Url;

/// Optional per-request metadata supplied by `fetch_ext` or `api_request` so
/// interception never double-counts or loses `ResourceType` / `tab_id`.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct HookMeta<'a> {
    pub(crate) resource_type: Option<ResourceType>,
    pub(crate) tab_id: Option<&'a str>,
    pub(crate) skip_policy: bool,
    pub(crate) skip_capture: bool,
}

/// Infer a [`ResourceType`] from explicit hints, `sec-fetch-dest`, `accept`,
/// and finally URL extension fallback (for raw callers without fetch metadata).
pub(crate) fn infer_type_from_headers(url: &str, headers: &[(String, String)]) -> ResourceType {
    if let Some((_, v)) = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("x-chromia-request-type"))
        && let Some(rt) = ResourceType::from_hint(v)
    {
        return rt;
    }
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

/// Execute a request through policy evaluation, cookie jar injection,
/// H2/H1 transport, `BandwidthMeter`, and `NetworkInterceptor` capture.
pub(crate) async fn dispatch_with_hooks(
    client: &HttpClient,
    method: &str,
    url: &str,
    mut hdrs: Vec<(String, String)>,
    body: Option<&[u8]>,
    meta: HookMeta<'_>,
) -> Result<Response, NetError> {
    if let Some(early) = apply_policy_or_mock(client, meta, method, url, &hdrs, body) {
        return early;
    }

    let parsed = Url::parse(url)?;
    if !has_header(&hdrs, "cookie") {
        let jar = client.cookies.lock().await;
        if let Some(cookie_str) = jar.cookies_for(&parsed) {
            insert_before_priority(&mut hdrs, "cookie".to_string(), cookie_str);
        }
    }
    if let Some(b) = body {
        maybe_dump_post_debug(url, b, &hdrs);
    }

    let started = Instant::now();
    let response = send_method_over_transport(client, method, &parsed, &hdrs, body).await?;
    record_network_completion(
        client,
        meta,
        method,
        url,
        &hdrs,
        body,
        &response,
        started.elapsed().as_millis() as u64,
    );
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
